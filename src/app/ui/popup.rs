//! 浮窗失焦时通常会收到 WM_ACTIVATE。点击不激活的窗口或桌面时还需检查落点。
use std::{cell::Cell, ptr};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GetAncestor, HHOOK, MSLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_MOUSE_LL, WM_CLOSE, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN,
    WM_XBUTTONDOWN, WindowFromPoint,
};

use super::module_handle;

thread_local! {
    static WATCH: Cell<(HWND, HHOOK)> = const { Cell::new((ptr::null_mut(), ptr::null_mut())) };
}

pub fn watch(hwnd: HWND) {
    let (previous, mut hook) = WATCH.get();
    unsafe {
        if !previous.is_null() && previous != hwnd {
            PostMessageW(previous, WM_CLOSE, 0, 0);
        }
        if hook.is_null() {
            hook = SetWindowsHookExW(WH_MOUSE_LL, Some(on_click), module_handle(), 0);
        }
    }
    WATCH.set((hwnd, hook));
}

pub fn unwatch(hwnd: HWND) {
    let (current, hook) = WATCH.get();
    if current == hwnd {
        WATCH.set((ptr::null_mut(), ptr::null_mut()));
        if !hook.is_null() {
            unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

unsafe extern "system" fn on_click(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 已由全局触发器消费的侧键交给原有的显示/隐藏逻辑，避免关闭后又重新打开。
    let result = unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    if code >= 0
        && result == 0
        && matches!(
            wp as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        )
    {
        let (hwnd, _) = WATCH.get();
        // 搜索框是子窗口。只异步请求收起，原点击仍由目标应用处理。
        unsafe {
            let pt = (*(lp as *const MSLLHOOKSTRUCT)).pt;
            if !hwnd.is_null() && GetAncestor(WindowFromPoint(pt), GA_ROOT) != hwnd {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
    }
    result
}
