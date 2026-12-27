//! 窗口失活和外部点击共用同一套判断。仅在浮窗或设置窗口打开时安装钩子。
use std::{cell::Cell, ptr};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GA_ROOTOWNER, GetAncestor, GetClassNameW, GetWindowThreadProcessId,
    HHOOK, MSLLHOOKSTRUCT, PostMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL,
    WM_CLOSE, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_XBUTTONDOWN, WindowFromPoint,
};

use super::module_handle;

#[derive(Clone, Copy, Default)]
struct Windows {
    front: HWND,
    dismiss: u32,
    // 配置窗和待办编辑窗可以单独打开，也可以覆盖在各自的主窗上。
    main: HWND,
}

thread_local! {
    static WINDOWS: Cell<Windows> = Cell::new(Windows::default());
    // 在后台完成发送的浮窗只等待下一次外部点击，不抢占当前菜单的监听。
    static BACKGROUND: Cell<Windows> = Cell::new(Windows::default());
    static HOOK: Cell<HHOOK> = const { Cell::new(ptr::null_mut()) };
}

pub fn watch(hwnd: HWND) {
    watch_with_main(hwnd, ptr::null_mut());
}

/// 鼠标菜单可能正从文件搜索框或 AI 结果窗取选区。读取完成前让原窗口继续处理外部点击。
pub fn watch_pending(hwnd: HWND) {
    if WINDOWS.get().front.is_null() {
        watch(hwnd);
    }
}

pub(super) fn watch_with_main(hwnd: HWND, main: HWND) {
    watch_with_dismiss(hwnd, main, WM_CLOSE);
}

/// 编辑器可在外部点击时收起草稿，显式关闭按钮仍走 WM_CLOSE。
pub(crate) fn watch_with_dismiss(hwnd: HWND, main: HWND, dismiss: u32) {
    if BACKGROUND.get().front == hwnd {
        BACKGROUND.take();
    }
    let previous = WINDOWS.replace(Windows {
        front: hwnd,
        main,
        dismiss,
    });
    for old in [previous.front, previous.main] {
        if !old.is_null() && old != hwnd && old != main {
            previous.request_close(old);
        }
    }
    ensure_hook();
}

pub(crate) fn watch_background(hwnd: HWND, dismiss: u32) {
    BACKGROUND.set(Windows {
        front: hwnd,
        dismiss,
        main: ptr::null_mut(),
    });
    ensure_hook();
}

fn ensure_hook() {
    if HOOK.get().is_null() {
        HOOK.set(unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(on_click), module_handle(), 0) });
    }
}

pub fn unwatch(hwnd: HWND) {
    let background = BACKGROUND.get().front == hwnd;
    if background {
        BACKGROUND.take();
    }
    let mut windows = WINDOWS.get();
    if windows.front == hwnd {
        windows.front = std::mem::take(&mut windows.main);
        windows.dismiss = WM_CLOSE;
    } else if windows.main == hwnd {
        windows.main = ptr::null_mut();
    } else if !background {
        return;
    }
    WINDOWS.set(windows);
    if windows.front.is_null() && BACKGROUND.get().front.is_null() {
        let hook = HOOK.take();
        if !hook.is_null() {
            unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

fn belongs_to(hwnd: HWND, target: HWND) -> bool {
    if target.is_null() {
        return false;
    }
    unsafe {
        if GetAncestor(target, GA_ROOT) == hwnd || GetAncestor(target, GA_ROOTOWNER) == hwnd {
            return true;
        }
        // 系统弹出菜单、组合框列表和日期控件的日历可能是独立顶层窗口，只放行本线程的。
        if GetWindowThreadProcessId(target, ptr::null_mut())
            != GetWindowThreadProcessId(hwnd, ptr::null_mut())
        {
            return false;
        }
        let mut class = [0u16; 32];
        let len = GetClassNameW(target, class.as_mut_ptr(), class.len() as i32) as usize;
        let name = &class[..len];
        name.iter().copied().eq("#32768".encode_utf16())
            || name.iter().copied().eq("ComboLBox".encode_utf16())
            || name.iter().copied().eq("SysMonthCal32".encode_utf16())
    }
}

impl Windows {
    fn request_close(self, hwnd: HWND) {
        // 避免在鼠标钩子、激活切换或原生控件回调中同步销毁窗口。
        let msg = if self.front == hwnd {
            self.dismiss
        } else {
            WM_CLOSE
        };
        unsafe { PostMessageW(hwnd, msg, 0, 0) };
    }

    fn dismiss_outside(self, target: HWND) {
        if self.front.is_null()
            || unsafe { IsWindowEnabled(self.front) == 0 }
            || belongs_to(self.front, target)
        {
            return;
        }
        self.request_close(self.front);
        if !self.main.is_null() && !belongs_to(self.main, target) {
            self.request_close(self.main);
        }
    }
}

/// 在 WM_ACTIVATE 的 WA_INACTIVE 分支调用。切换到内部控件或所属弹窗时继续交互。
pub fn deactivated(hwnd: HWND, next: LPARAM) {
    let windows = WINDOWS.get();
    if windows.front == hwnd {
        windows.dismiss_outside(next as HWND);
    }
}

pub fn is_mouse_down(wp: WPARAM) -> bool {
    matches!(
        wp as u32,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
    )
}

unsafe extern "system" fn on_click(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // 已被全局触发器消费的侧键交给原有的显示/隐藏逻辑，原始外部点击照常透传。
    let result = unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) };
    if code >= 0 && result == 0 && lp != 0 && is_mouse_down(wp) {
        let target = unsafe { WindowFromPoint((*(lp as *const MSLLHOOKSTRUCT)).pt) };
        WINDOWS.get().dismiss_outside(target);
        BACKGROUND.get().dismiss_outside(target);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Controls::{
        COMBOBOXINFO, GetComboBoxInfo, ICC_DATE_CLASSES, INITCOMMONCONTROLSEX,
        InitCommonControlsEx, MONTHCAL_CLASSW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CBS_DROPDOWN, CreateWindowExW, DestroyWindow, MSG, PM_REMOVE, PeekMessageW, WM_MOUSEMOVE,
        WM_MOUSEWHEEL, WS_CHILD, WS_POPUP,
    };
    use windows_sys::core::{PCWSTR, w};

    fn window(class: PCWSTR, style: u32, parent: HWND) -> HWND {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class,
                ptr::null(),
                style,
                0,
                0,
                140,
                100,
                parent,
                ptr::null_mut(),
                module_handle(),
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        hwnd
    }

    fn close_requested(hwnd: HWND) -> bool {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        unsafe { PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE) != 0 }
    }

    #[test]
    fn dismiss_only_windows_outside_the_click_and_keep_native_controls() {
        // 不挂真实全局钩子，向隐藏的测试窗口模拟点击落点与激活消息。
        let main = window(w!("STATIC"), WS_POPUP, ptr::null_mut());
        let front = window(w!("STATIC"), WS_POPUP, ptr::null_mut());
        let edit = window(w!("EDIT"), WS_CHILD, front);
        let dialog = window(w!("STATIC"), WS_POPUP, front);
        let classes = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_DATE_CLASSES,
        };
        assert_ne!(unsafe { InitCommonControlsEx(&classes) }, 0);
        let calendar = window(MONTHCAL_CLASSW, WS_POPUP, ptr::null_mut());
        let combo = window(w!("COMBOBOX"), WS_CHILD | CBS_DROPDOWN as u32, front);
        let mut info: COMBOBOXINFO = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<COMBOBOXINFO>() as u32;
        assert_ne!(unsafe { GetComboBoxInfo(combo, &mut info) }, 0);
        assert!(!info.hwndList.is_null());
        let windows = Windows {
            front,
            main,
            dismiss: WM_CLOSE,
        };
        WINDOWS.set(windows);
        watch_pending(dialog);
        assert_eq!(WINDOWS.get().front, front);
        deactivated(main, front as LPARAM);
        for target in [front, edit, dialog, calendar, info.hwndList, info.hwndItem] {
            windows.dismiss_outside(target);
        }
        assert!(!close_requested(front) && !close_requested(main));
        windows.dismiss_outside(main);
        assert!(close_requested(front) && !close_requested(main));
        deactivated(front, 0);
        assert!(close_requested(front) && close_requested(main));
        let hide = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 1;
        WINDOWS.set(Windows {
            dismiss: hide,
            ..windows
        });
        deactivated(front, 0);
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        assert_ne!(
            unsafe { PeekMessageW(&mut msg, front, hide, hide, PM_REMOVE) },
            0
        );
        assert!(!close_requested(front) && close_requested(main));
        unwatch(front);
        assert_eq!(WINDOWS.get().front, main);
        deactivated(main, 0);
        assert!(close_requested(main));
        unwatch(main);
        assert!(WINDOWS.get().front.is_null());
        unsafe {
            DestroyWindow(calendar);
            DestroyWindow(front);
            DestroyWindow(main);
        }
    }

    #[test]
    fn background_sender_does_not_displace_the_active_popup() {
        let sender = window(w!("STATIC"), WS_POPUP, ptr::null_mut());
        let menu = window(w!("STATIC"), WS_POPUP, ptr::null_mut());
        watch(menu);
        watch_background(sender, WM_CLOSE);
        assert!(!close_requested(menu) && !close_requested(sender));
        assert_eq!(WINDOWS.get().front, menu);
        BACKGROUND.get().dismiss_outside(menu);
        assert!(close_requested(sender));
        unwatch(menu);
        assert_eq!(BACKGROUND.get().front, sender);
        unwatch(sender);
        assert!(BACKGROUND.get().front.is_null());
        unsafe {
            DestroyWindow(menu);
            DestroyWindow(sender);
        }
    }

    #[test]
    fn all_buttons_but_not_pointer_motion_or_wheel_dismiss_popups() {
        for msg in [
            WM_LBUTTONDOWN,
            WM_MBUTTONDOWN,
            WM_RBUTTONDOWN,
            WM_XBUTTONDOWN,
        ] {
            assert!(is_mouse_down(msg as WPARAM));
        }
        assert!(!is_mouse_down(WM_MOUSEMOVE as WPARAM));
        assert!(!is_mouse_down(WM_MOUSEWHEEL as WPARAM));
    }
}
