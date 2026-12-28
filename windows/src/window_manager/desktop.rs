//! 仅接管主屏普通顶层窗口。系统窗口、浮层和其他虚拟桌面上的 cloaked 窗口保持原状。
use super::Options;
use std::{mem::zeroed, ptr};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Security::*,
        System::Threading::*,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Id {
    pub hwnd: HWND,
    pub pid: u32,
    tid: u32,
}
impl Id {
    pub fn get(hwnd: HWND) -> Self {
        let mut pid = 0;
        let tid = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        Self { hwnd, pid, tid }
    }
    pub fn alive(self) -> bool {
        self.pid != 0 && Self::get(self.hwnd) == self
    }
}
pub(super) fn windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, l: LPARAM) -> BOOL {
        unsafe { (*(l as *mut Vec<HWND>)).push(hwnd) };
        1
    }
    let mut result = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut result as *mut _ as isize) };
    result
}

pub(super) fn primary() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}
pub(super) fn monitor_info() -> MONITORINFO {
    unsafe {
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(primary(), &mut info);
        info
    }
}
pub(super) fn title(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..len as usize])
}
pub(super) fn class(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..len as usize])
}
pub(super) fn rect(h: HWND) -> RECT {
    unsafe {
        let mut r = zeroed();
        GetWindowRect(h, &mut r);
        r
    }
}
pub(super) fn frame(h: HWND) -> RECT {
    unsafe {
        let mut r: RECT = zeroed();
        if DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS as _,
            (&mut r as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        ) >= 0
        {
            r
        } else {
            rect(h)
        }
    }
}
pub(super) fn shell(h: HWND) -> bool {
    matches!(
        class(h).as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
    )
}
pub(super) fn fullscreen(h: HWND, screen: RECT) -> bool {
    unsafe {
        if h.is_null()
            || IsIconic(h) != 0
            || Id::get(h).pid == std::process::id()
            || shell(h)
            || (IsZoomed(h) != 0 && GetWindowLongW(h, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION)
        {
            return false;
        }
        let r = frame(h);
        r.left <= screen.left
            && r.top <= screen.top
            && r.right >= screen.right
            && r.bottom >= screen.bottom
    }
}

pub(super) fn candidate(h: HWND) -> Option<Id> {
    unsafe {
        if IsWindowVisible(h) == 0 || MonitorFromWindow(h, MONITOR_DEFAULTTONULL) != primary() {
            return None;
        }
        let id = Id::get(h);
        if id.pid == 0 || id.pid == std::process::id() || !GetWindow(h, GW_OWNER).is_null() {
            return None;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        if ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT) != 0
            || style & WS_CHILD != 0
            || (style & (WS_CAPTION | WS_THICKFRAME | WS_SYSMENU) == 0 && ex & WS_EX_APPWINDOW == 0)
        {
            return None;
        }
        let mut cloak = 0u32;
        DwmGetWindowAttribute(h, DWMWA_CLOAKED as _, (&mut cloak as *mut u32).cast(), 4);
        if cloak != 0
            || matches!(
                class(h).as_str(),
                "" | "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "#32768"
                    | "#32770"
                    | "IME"
                    | "MSCTFIME UI"
                    | "tooltips_class32"
                    | "ApplicationManager_DesktopShellWindow"
                    | "Windows.UI.Core.CoreWindow"
            )
        {
            return None;
        }
        Some(id)
    }
}

pub(super) fn allowed(id: Id, options: &Options) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id.pid);
        if process.is_null() {
            return false;
        }
        let mut path = [0u16; 1024];
        let mut n = path.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut n) != 0;
        let mut normal = options.elevated;
        let mut token = ptr::null_mut();
        if !normal && OpenProcessToken(process, TOKEN_QUERY, &mut token) != 0 {
            let mut data: TOKEN_ELEVATION = zeroed();
            let mut used = 0;
            normal = GetTokenInformation(
                token,
                TokenElevation,
                (&mut data as *mut TOKEN_ELEVATION).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut used,
            ) != 0
                && data.TokenIsElevated == 0;
            CloseHandle(token);
        }
        CloseHandle(process);
        if !normal || !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&path[..n as usize]);
        let exe = path.rsplit('\\').next().unwrap_or("");
        !exe.is_empty()
            && !matches!(
                exe.to_ascii_lowercase().as_str(),
                "shellexperiencehost.exe"
                    | "startmenuexperiencehost.exe"
                    | "searchhost.exe"
                    | "textinputhost.exe"
                    | "snippingtool.exe"
                    | "screenclippinghost.exe"
                    | "widgets.exe"
                    | "lockapp.exe"
            )
            && options.accepts(exe)
    }
}

// 属性随 HWND 销毁，进程崩溃后仍可由下一个实例读取。最后写入状态作为完整记录标记。
// 每个坐标存成非零的 64 位整数，不在跨进程属性里存指针或标题。
const PROPS: [*const u16; 5] = [
    w!("PanTools.WM1.Left"),
    w!("PanTools.WM1.Top"),
    w!("PanTools.WM1.Right"),
    w!("PanTools.WM1.Bottom"),
    w!("PanTools.WM1.State"),
];
pub(super) fn placement(h: HWND) -> Option<WINDOWPLACEMENT> {
    unsafe {
        let mut p: WINDOWPLACEMENT = zeroed();
        p.length = size_of::<WINDOWPLACEMENT>() as u32;
        (GetWindowPlacement(h, &mut p) != 0).then_some(p)
    }
}
fn clear(h: HWND) {
    for key in PROPS.into_iter().rev() {
        unsafe {
            RemovePropW(h, key);
        }
    }
}
pub(super) fn remember(h: HWND, reserved: i32) -> bool {
    unsafe {
        if !GetPropW(h, PROPS[4]).is_null() {
            return true;
        }
        let Some(p) = placement(h) else { return false };
        let r = p.rcNormalPosition;
        let state = p.showCmd | ((p.flags & WPF_RESTORETOMAXIMIZED) << 8);
        for (key, v) in PROPS.into_iter().zip([
            r.left.saturating_add(reserved),
            r.top,
            r.right.saturating_add(reserved),
            r.bottom,
            state as i32,
        ]) {
            if SetPropW(h, key, (v as u32 as usize + 1) as HANDLE) == 0 {
                clear(h);
                return false;
            }
        }
        true
    }
}
pub(super) fn restore(h: HWND) {
    unsafe {
        if GetPropW(h, PROPS[4]).is_null() {
            return;
        }
        let Some(mut p) = placement(h) else { return };
        let values = PROPS.map(|k| GetPropW(h, k) as usize);
        if values.contains(&0) {
            return;
        }
        let [left, top, right, bottom, state] = values.map(|v| (v - 1) as i32);
        let show = state & 255;
        if !matches!(show, SW_SHOWNORMAL | SW_SHOWMAXIMIZED | SW_SHOWMINIMIZED)
            || left >= right
            || top >= bottom
        {
            return;
        }
        p.rcNormalPosition = RECT {
            left,
            top,
            right,
            bottom,
        };
        p.flags = WPF_ASYNCWINDOWPLACEMENT | ((state as u32 >> 8) & WPF_RESTORETOMAXIMIZED);
        p.showCmd = if IsWindowVisible(h) == 0 {
            SW_HIDE
        } else {
            match show {
                SW_SHOWNORMAL => SW_SHOWNOACTIVATE,
                SW_SHOWMINIMIZED => SW_SHOWMINNOACTIVE,
                _ => show,
            }
        } as u32;
        if SetWindowPlacement(h, &p) != 0 {
            clear(h)
        }
    }
}
pub(super) fn recover_all() {
    for h in windows() {
        restore(h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ui::module_handle;
    use crate::window_manager::layout::same;
    use std::{os::windows::process::CommandExt, process::Command};

    // 父进程持有隐藏窗口，子进程写入恢复标记后立即退出，模拟管理器异常结束。
    #[test]
    fn recovery_survives_process_exit_without_showing_hidden_windows() {
        const OWNER: &str = "PANTOOLS_RECOVERY_FIXTURE";
        let class_name = w!("PanTools.Recovery.Fixture");
        unsafe {
            if let Ok(value) = std::env::var(OWNER) {
                let h = value.parse::<usize>().unwrap() as HWND;
                assert_eq!(class(h), "PanTools.Recovery.Fixture");
                assert_ne!(Id::get(h).pid, std::process::id());
                assert_eq!(IsWindowVisible(h), 0);
                assert!(remember(h, 0));
                std::process::exit(0);
            }
            let wc = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: module_handle(),
                lpszClassName: class_name,
                ..zeroed()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            let h = CreateWindowExW(
                0,
                class_name,
                ptr::null(),
                WS_OVERLAPPEDWINDOW,
                100,
                90,
                450,
                310,
                ptr::null_mut(),
                ptr::null_mut(),
                module_handle(),
                ptr::null(),
            );
            assert!(!h.is_null());
            let before = placement(h).unwrap().rcNormalPosition;
            let result=Command::new(std::env::current_exe().unwrap())
                .args(["--exact","window_manager::desktop::tests::recovery_survives_process_exit_without_showing_hidden_windows"])
                .env(OWNER,(h as usize).to_string())
                .creation_flags(0x08000000).status().unwrap();
            assert!(result.success());
            assert!(!GetPropW(h, PROPS[4]).is_null());
            assert_ne!(
                SetWindowPos(
                    h,
                    ptr::null_mut(),
                    200,
                    75,
                    300,
                    220,
                    SWP_NOACTIVATE | SWP_NOZORDER
                ),
                0
            );
            assert!(!same(before, placement(h).unwrap().rcNormalPosition));
            assert!(remember(h, 0));
            restore(h);
            assert!(same(before, placement(h).unwrap().rcNormalPosition));
            assert!(GetPropW(h, PROPS[4]).is_null());
            assert_eq!(IsWindowVisible(h), 0);
            DestroyWindow(h);
            UnregisterClassW(class_name, module_handle());
        }
    }
}
