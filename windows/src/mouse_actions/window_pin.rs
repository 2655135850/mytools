//! 菜单打开前锁定指针下的程序窗口，执行时不再按焦点或鼠标位置重新查找。
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, GetLastError, HWND, POINT, SetLastError,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetDesktopWindow, GetShellWindow,
    GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST,
    IsIconic, IsWindowVisible, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOPMOST, WindowFromPoint,
};

#[derive(Debug, Clone)]
pub(super) struct WindowPin {
    hwnd: usize,
    owner: (u32, u32),
    topmost: bool,
    title: String,
}

impl WindowPin {
    pub(super) fn at_point(point: POINT) -> Option<Self> {
        // GA_ROOT 只沿父子关系上溯，点击独立对话框时不跳到它的所有者。
        let hwnd = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
        let owner = app_window(hwnd)?;
        let style = ex_style(hwnd)?;
        if style & WS_EX_NOACTIVATE != 0 {
            return None;
        }
        // 只读外部顶层窗口的标题，限制长度，不向目标控件请求正文。
        let mut text = [0u16; 96];
        let n = unsafe { GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32) };
        let title = String::from_utf16_lossy(&text[..n as usize]);
        Some(Self {
            hwnd: hwnd as usize,
            owner,
            topmost: style & WS_EX_TOPMOST != 0,
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
        })
    }

    pub(super) fn is_topmost(&self) -> bool {
        self.topmost
    }

    pub(super) fn label(&self) -> String {
        if self.title.is_empty() {
            format!("无标题窗口 · PID {}", self.owner.0)
        } else {
            self.title.clone()
        }
    }

    pub(super) fn apply(&self) -> Result<(), String> {
        let hwnd = self.hwnd as HWND;
        if app_window(hwnd) != Some(self.owner) {
            return Err("原窗口已关闭或不可用，请重新选择窗口".into());
        }
        // 按菜单展示的动作执行。期间若其他工具已切到目标状态，不再反向切换。
        set_topmost(hwnd, !self.topmost)
    }

    #[cfg(test)]
    pub(super) fn sample(topmost: bool) -> Self {
        Self {
            hwnd: 0,
            owner: (0, 0),
            topmost,
            title: "测试窗口".into(),
        }
    }
}

fn app_window(hwnd: HWND) -> Option<(u32, u32)> {
    unsafe {
        let mut pid = 0;
        let tid = GetWindowThreadProcessId(hwnd, &mut pid);
        if tid == 0
            || pid == 0
            || pid == std::process::id()
            || GetAncestor(hwnd, GA_ROOT) != hwnd
            || IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || hwnd == GetDesktopWindow()
            || hwnd == GetShellWindow()
        {
            return None;
        }
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let class = String::from_utf16_lossy(&buf[..n as usize]);
        match class.as_str() {
            ""
            | "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "#32768"
            | "ComboLBox"
            | "tooltips_class32" => None,
            _ => Some((pid, tid)),
        }
    }
}

fn ex_style(hwnd: HWND) -> Option<u32> {
    // 扩展样式为 0 也是合法结果。
    unsafe {
        SetLastError(0);
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        (style != 0 || GetLastError() == 0).then_some(style)
    }
}

fn set_topmost(hwnd: HWND, enabled: bool) -> Result<(), String> {
    let style = ex_style(hwnd).ok_or("无法读取原窗口的置顶状态")?;
    if (style & WS_EX_TOPMOST != 0) == enabled {
        return Ok(());
    }
    let order = if enabled {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    // 对独立输入队列使用异步请求，防止其他程序卡住托盘线程。
    let flags = SWP_ASYNCWINDOWPOS | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    unsafe {
        if SetWindowPos(hwnd, order, 0, 0, 0, 0, flags) == 0 {
            return Err(match GetLastError() {
                ERROR_ACCESS_DENIED => "权限不足，无法修改该窗口的置顶状态".into(),
                code => format!("无法修改该窗口的置顶状态（系统错误 {code}）"),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetWindowRect, WS_POPUP,
    };
    use windows_sys::core::w;

    #[test]
    fn pin_is_idempotent_and_keeps_the_window_hidden_and_in_place() {
        // 只使用当前测试线程创建的隐藏窗口，直接检验 Win32 层级和几何信息。
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                w!("STATIC"),
                w!("测试窗口"),
                WS_POPUP,
                30,
                40,
                80,
                60,
                ptr::null_mut(),
                ptr::null_mut(),
                crate::app::ui::module_handle(),
                ptr::null(),
            );
            assert!(!hwnd.is_null());
            assert!(app_window(hwnd).is_none());
            let bounds = || {
                let mut rect: RECT = std::mem::zeroed();
                assert_ne!(GetWindowRect(hwnd, &mut rect), 0);
                (rect.left, rect.top, rect.right, rect.bottom)
            };
            let before = bounds();
            for enabled in [true, true, false, false] {
                set_topmost(hwnd, enabled).unwrap();
                assert_eq!(ex_style(hwnd).unwrap() & WS_EX_TOPMOST != 0, enabled);
                assert_eq!(bounds(), before);
                assert_eq!(IsWindowVisible(hwnd), 0);
            }
            DestroyWindow(hwnd);
            assert!(WindowPin::sample(false).apply().is_err());
        }
    }
}
