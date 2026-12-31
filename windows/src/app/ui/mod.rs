mod choices;
pub mod config_window;
pub mod main_window;
pub mod popup;
pub mod quick_launch;
pub(crate) mod select;
pub(crate) mod workbench_style;

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::EM_SETCUEBANNER;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, GWLP_USERDATA, GWLP_WNDPROC, GetCursorPos, GetParent, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, MB_ICONINFORMATION, MB_OK, MessageBoxW, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, WM_APP, WM_CHAR, WM_KEYDOWN, WNDPROC,
};

/// 嵌入单行搜索框收到上下/回车/Esc 时转发给父窗口的自定义消息。
pub const WM_SEARCH_KEY: u32 = WM_APP + 20;

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn module_handle() -> *mut c_void {
    // SAFETY: 传空指针获取当前可执行文件模块句柄。
    unsafe { GetModuleHandleW(ptr::null()) }
}

pub fn window_dpi(hwnd: HWND) -> u32 {
    if hwnd.is_null() {
        return 96;
    }
    // SAFETY: GetDpiForWindow 在 Windows 10 1607+ 可用，异常返回 0 时回退 96。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

pub fn get_window_text(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    // SAFETY: 读取有效 EDIT/窗口控件的 UTF-16 文本并安全转换。
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..copied.max(0) as usize])
    }
}

pub fn set_window_text(hwnd: HWND, text: &str) {
    if hwnd.is_null() {
        return;
    }
    let wide = to_wide(text);
    // SAFETY: 以 NUL 结尾的 UTF-16 文本设置到有效窗口句柄。
    unsafe {
        SetWindowTextW(hwnd, wide.as_ptr());
    }
}

pub fn set_edit_placeholder(edit_hwnd: HWND, placeholder: &str) {
    if edit_hwnd.is_null() {
        return;
    }
    let wide = to_wide(placeholder);
    // SAFETY: EM_SETCUEBANNER 的 wParam=1 表示聚焦时仍可显示占位符直至有输入。
    unsafe {
        SendMessageW(edit_hwnd, EM_SETCUEBANNER, 1, wide.as_ptr() as LPARAM);
    }
}

/// 在 Windows 11 上启用原生圆角窗口装饰，旧版本自动静默忽略。
pub fn apply_dwm_rounded_corners(hwnd: HWND) {
    let pref: u32 = DWMWCP_ROUND as u32;
    // SAFETY: DwmSetWindowAttribute 不支持该属性时安全返回错误码。
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn cursor_work_area() -> Option<windows_sys::Win32::Foundation::RECT> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        (GetMonitorInfoW(monitor, &mut info) != 0).then_some(info.rcWork)
    }
}

/// 将指定宽高窗口定位到当前鼠标所在显示器的工作区中（自动避开任务栏且不超出屏幕边界）。
pub fn position_on_cursor_monitor(hwnd: HWND, width: i32, height: i32, y_ratio: f32) {
    // SAFETY: 查询光标所在显示器工作区并安全定位窗口。
    unsafe {
        if let Some(work) = cursor_work_area() {
            let work_w = work.right - work.left;
            let work_h = work.bottom - work.top;
            let x = work.left + ((work_w - width) / 2).max(0);
            let desired_y = work.top + ((work_h as f32) * y_ratio) as i32;
            let max_y = (work.bottom - height).max(work.top);
            let y = desired_y.clamp(work.top, max_y);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE,
            );
        }
    }
}

/// 只导航到目录，不对普通文件执行默认打开操作。
pub fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("目录不存在或已不可用".into());
    }
    let op = to_wide("explore");
    let path_w: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: 传入标准 NUL 结尾 UTF-16 操作名与路径。
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            op.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        ) as isize
    };
    if result <= 32 {
        return Err("资源管理器无法打开该目录".into());
    }
    Ok(())
}

/// 轻量系统提示框（用于启动失败或模块执行异常兜底反馈）。
pub fn show_info_message(owner: HWND, title: &str, msg: &str) {
    let title_w = to_wide(title);
    let msg_w = to_wide(msg);
    // SAFETY: 传入有效 NUL 结尾 UTF-16 字符串。
    unsafe {
        MessageBoxW(
            owner,
            msg_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// 为嵌入单行搜索框挂载子类化过程：拦截 Up/Down/Enter/Esc 转发给父窗口并消除提示音。
pub fn install_search_edit_subclass(edit_hwnd: HWND) {
    if edit_hwnd.is_null() {
        return;
    }
    // SAFETY: 保存原始窗口过程指针到 GWLP_USERDATA 后替换 WNDPROC。
    unsafe {
        let orig = SetWindowLongPtrW(edit_hwnd, GWLP_WNDPROC, search_edit_wndproc as *const () as isize);
        SetWindowLongPtrW(edit_hwnd, GWLP_USERDATA, orig);
    }
}

unsafe extern "system" fn search_edit_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 仅转发特定导航按键给父窗口，其余消息原样交给原始 EDIT 过程处理。
    unsafe {
        match msg {
            WM_KEYDOWN => {
                let vk = wparam as u16;
                if matches!(vk, VK_UP | VK_DOWN | VK_RETURN | VK_ESCAPE) {
                    let parent = GetParent(hwnd);
                    if !parent.is_null() {
                        SendMessageW(parent, WM_SEARCH_KEY, wparam, 0);
                    }
                    return 0;
                }
            }
            WM_CHAR => {
                // 阻止单行 EDIT 在 Enter/Esc 时发出系统提示音。
                let ch = wparam as u32;
                if ch == VK_RETURN as u32 || ch == VK_ESCAPE as u32 {
                    return 0;
                }
            }
            _ => {}
        }

        let orig = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if orig != 0 {
            let proc_fn = std::mem::transmute::<isize, WNDPROC>(orig);
            CallWindowProcW(proc_fn, hwnd, msg, wparam, lparam)
        } else {
            0
        }
    }
}
