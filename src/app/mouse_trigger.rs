use std::cell::RefCell;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RBUTTON, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, HHOOK, KillTimer, MSLLHOOKSTRUCT, PostMessageW, SetTimer, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_MOUSE_LL, WM_APP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::app::hotkey::{MouseButtonKind, ParsedMouseTrigger};
use crate::app::ui::module_handle;

pub const WM_APP_MOUSE_TRIGGER: u32 = WM_APP + 12;
pub const WM_APP_RHOLD_START: u32 = WM_APP + 13;
pub const WM_APP_RHOLD_CANCEL: u32 = WM_APP + 14;

pub const TIMER_ID_RHOLD: usize = 9001;
const RHOLD_DELAY_MS: u32 = 320;
const RHOLD_DRAG_TOLERANCE: i32 = 8;

// x64 的 LPARAM 可完整携带两个有符号屏幕坐标，避免异步调度后读到已移动的指针。
fn pack_point(pt: POINT) -> LPARAM {
    ((pt.x as u32 as u64) | ((pt.y as u64) << 32)) as LPARAM
}

pub fn unpack_point(value: LPARAM) -> (i32, i32) {
    (value as i32, (value as i64 >> 32) as i32)
}

/// 单条活动全局鼠标触发绑定。
#[derive(Debug, Clone, Copy)]
pub struct MouseBinding {
    pub id: i32,
    pub trigger: ParsedMouseTrigger,
    pub scope: Option<fn() -> bool>,
}

impl MouseBinding {
    fn matches(&self, button: MouseButtonKind, modifiers: u32) -> bool {
        self.trigger.button == button
            && self.trigger.modifiers == modifiers
            && self.scope.is_none_or(|accepts| accepts())
    }
}

struct MouseHookState {
    hook: HHOOK,
    host_hwnd: HWND,
    bindings: Vec<MouseBinding>,
    suppress_x_up: u16,
    rhold_active: bool,
    rhold_triggered: bool,
    rhold_binding_id: i32,
    rhold_down_pt: POINT,
}

impl Default for MouseHookState {
    fn default() -> Self {
        Self {
            hook: ptr::null_mut(),
            host_hwnd: ptr::null_mut(),
            bindings: Vec::new(),
            suppress_x_up: 0,
            rhold_active: false,
            rhold_triggered: false,
            rhold_binding_id: 0,
            rhold_down_pt: POINT { x: 0, y: 0 },
        }
    }
}

thread_local! {
    static MOUSE_STATE: RefCell<MouseHookState> = RefCell::new(MouseHookState::default());
}

/// 更新活动鼠标触发列表；无任何鼠标触发绑定时自动卸载低级鼠标钩子，保持零后台开销。
pub fn set_bindings(host_hwnd: HWND, bindings: Vec<MouseBinding>) -> Result<(), String> {
    MOUSE_STATE.with(|slot| {
        let mut st = slot.borrow_mut();
        st.host_hwnd = host_hwnd;
        st.bindings = bindings;
        st.rhold_active = false;
        st.rhold_triggered = false;
        st.suppress_x_up = 0;

        if st.bindings.is_empty() {
            unhook_locked(&mut st);
            return Ok(());
        }

        if st.hook.is_null() {
            // SAFETY: 在主 UI 消息循环线程上安装低级鼠标钩子，仅在存在鼠标触发绑定时启用。
            let h = unsafe {
                SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), module_handle(), 0)
            };
            if h.is_null() {
                return Err("安装全局鼠标触发钩子失败".to_string());
            }
            st.hook = h;
        }
        Ok(())
    })
}

pub fn clear_bindings(host_hwnd: HWND) {
    if !host_hwnd.is_null() {
        // SAFETY: 清理可能尚未触发的右键长按计时器。
        unsafe {
            KillTimer(host_hwnd, TIMER_ID_RHOLD);
        }
    }
    MOUSE_STATE.with(|slot| {
        let mut st = slot.borrow_mut();
        st.bindings.clear();
        st.rhold_active = false;
        st.rhold_triggered = false;
        st.suppress_x_up = 0;
        unhook_locked(&mut st);
    });
}

/// 宿主窗口收到 `WM_APP_RHOLD_START` 后启动右键长按判定计时器。
pub fn on_host_rhold_start(host_hwnd: HWND) {
    // SAFETY: 在宿主窗口上启动一次性右键长按计时器。
    unsafe {
        SetTimer(host_hwnd, TIMER_ID_RHOLD, RHOLD_DELAY_MS, None);
    }
}

/// 宿主窗口收到 `WM_APP_RHOLD_CANCEL` 后取消计时器。
pub fn on_host_rhold_cancel(host_hwnd: HWND) {
    // SAFETY: 取消右键长按计时器。
    unsafe {
        KillTimer(host_hwnd, TIMER_ID_RHOLD);
    }
}

/// 计时器到期时确认右键仍按下且未被拖拽取消，返回绑定 ID 和按下位置。
pub fn on_host_rhold_timer(host_hwnd: HWND) -> Option<(i32, (i32, i32))> {
    // SAFETY: 一次性计时器触发后立即销毁。
    unsafe {
        KillTimer(host_hwnd, TIMER_ID_RHOLD);
    }
    // SAFETY: 核对物理鼠标右键当前仍处于按下状态。
    let rbutton_down = unsafe { (GetAsyncKeyState(VK_RBUTTON as i32) as u16) & 0x8000 != 0 };

    MOUSE_STATE.with(|slot| {
        let mut st = slot.borrow_mut();
        if st.rhold_active && !st.rhold_triggered && rbutton_down {
            st.rhold_triggered = true;
            Some((st.rhold_binding_id, (st.rhold_down_pt.x, st.rhold_down_pt.y)))
        } else {
            st.rhold_active = false;
            None
        }
    })
}

fn unhook_locked(st: &mut MouseHookState) {
    if !st.hook.is_null() {
        // SAFETY: 卸载本模块安装的低级鼠标钩子。
        unsafe {
            UnhookWindowsHookEx(st.hook);
        }
        st.hook = ptr::null_mut();
    }
}

fn current_async_modifiers() -> u32 {
    // SAFETY: GetAsyncKeyState 适合在低级钩子回调中极速读取修饰键状态。
    unsafe {
        let mut mods = 0u32;
        if (GetAsyncKeyState(VK_CONTROL as i32) as u16) & 0x8000 != 0 {
            mods |= MOD_CONTROL;
        }
        if (GetAsyncKeyState(VK_MENU as i32) as u16) & 0x8000 != 0 {
            mods |= MOD_ALT;
        }
        if (GetAsyncKeyState(VK_SHIFT as i32) as u16) & 0x8000 != 0 {
            mods |= MOD_SHIFT;
        }
        if ((GetAsyncKeyState(VK_LWIN as i32) as u16) & 0x8000 != 0)
            || ((GetAsyncKeyState(VK_RWIN as i32) as u16) & 0x8000 != 0)
        {
            mods |= MOD_WIN;
        }
        mods
    }
}

unsafe extern "system" fn low_level_mouse_proc(
    n_code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if n_code < 0 || lparam == 0 {
        // SAFETY: 按 Win32 钩子规范透传负码消息。
        return unsafe { CallNextHookEx(ptr::null_mut(), n_code, wparam, lparam) };
    }

    // SAFETY: n_code >= 0 时 lparam 指向合法 MSLLHOOKSTRUCT。
    let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
    let msg = wparam as u32;

    let swallow = MOUSE_STATE.with(|slot| {
        let Ok(mut st) = slot.try_borrow_mut() else {
            return false;
        };
        if st.bindings.is_empty() || st.host_hwnd.is_null() {
            return false;
        }

        match msg {
            WM_MBUTTONDOWN => {
                let mods = current_async_modifiers();
                if let Some(binding) = st.bindings.iter().find(|b| b.matches(MouseButtonKind::Middle, mods)) {
                    let id = binding.id;
                    let host = st.host_hwnd;
                    // SAFETY: 异步投递触发消息，绝不在低级钩子中同步执行 UI 逻辑。
                    unsafe {
                        PostMessageW(host, WM_APP_MOUSE_TRIGGER, id as WPARAM, pack_point(info.pt));
                    }
                    return true;
                }
                false
            }
            WM_XBUTTONDOWN => {
                let xbtn = ((info.mouseData >> 16) & 0xFFFF) as u16;
                let kind = match xbtn {
                    1 => MouseButtonKind::X1,
                    2 => MouseButtonKind::X2,
                    _ => return false,
                };
                let mods = current_async_modifiers();
                if let Some(binding) = st
                    .bindings
                    .iter()
                    .find(|b| b.matches(kind, mods))
                {
                    let id = binding.id;
                    let host = st.host_hwnd;
                    st.suppress_x_up = xbtn;
                    unsafe {
                        PostMessageW(host, WM_APP_MOUSE_TRIGGER, id as WPARAM, pack_point(info.pt));
                    }
                    return true;
                }
                false
            }
            WM_XBUTTONUP => {
                let xbtn = ((info.mouseData >> 16) & 0xFFFF) as u16;
                if st.suppress_x_up != 0 && st.suppress_x_up == xbtn {
                    st.suppress_x_up = 0;
                    return true;
                }
                false
            }
            WM_RBUTTONDOWN => {
                let mods = current_async_modifiers();
                let matched_id = st
                    .bindings
                    .iter()
                    .find(|b| b.matches(MouseButtonKind::RightLongPress, mods))
                    .map(|b| b.id);
                if let Some(binding_id) = matched_id {
                    st.rhold_active = true;
                    st.rhold_triggered = false;
                    st.rhold_binding_id = binding_id;
                    st.rhold_down_pt = info.pt;
                    let host = st.host_hwnd;
                    unsafe {
                        PostMessageW(host, WM_APP_RHOLD_START, 0, 0);
                    }
                }
                false
            }
            WM_MOUSEMOVE => {
                if st.rhold_active && !st.rhold_triggered {
                    let dx = (info.pt.x - st.rhold_down_pt.x).abs();
                    let dy = (info.pt.y - st.rhold_down_pt.y).abs();
                    if dx > RHOLD_DRAG_TOLERANCE || dy > RHOLD_DRAG_TOLERANCE {
                        st.rhold_active = false;
                        let host = st.host_hwnd;
                        unsafe {
                            PostMessageW(host, WM_APP_RHOLD_CANCEL, 0, 0);
                        }
                    }
                }
                false
            }
            WM_RBUTTONUP => {
                if st.rhold_active {
                    let was_triggered = st.rhold_triggered;
                    st.rhold_active = false;
                    st.rhold_triggered = false;
                    let host = st.host_hwnd;
                    unsafe {
                        PostMessageW(host, WM_APP_RHOLD_CANCEL, 0, 0);
                    }
                    return was_triggered;
                }
                false
            }
            _ => false,
        }
    });

    if swallow {
        1
    } else {
        // SAFETY: 未命中的鼠标事件继续传递给系统下一钩子。
        unsafe { CallNextHookEx(ptr::null_mut(), n_code, wparam, lparam) }
    }
}

#[test]
fn trigger_preserves_signed_virtual_screen_coordinates() {
    for (x, y) in [(0, 0), (-1920, 310), (28, -760), (-35400, -45200), (42100, 24)] {
        assert_eq!(unpack_point(pack_point(POINT { x, y })), (x, y));
    }
}
