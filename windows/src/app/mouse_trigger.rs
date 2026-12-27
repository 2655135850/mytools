use std::{cell::RefCell, ptr, sync::mpsc, thread};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RBUTTON, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HHOOK, KillTimer, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostMessageW, PostThreadMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_MOUSE_LL, WM_APP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_TIMER, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::app::hotkey::{MouseButtonKind, ParsedMouseTrigger};
use crate::app::ui::module_handle;

pub const WM_APP_MOUSE_TRIGGER: u32 = WM_APP + 12;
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

#[derive(Default)]
struct MouseHookState {
    host_hwnd: HWND,
    bindings: Vec<MouseBinding>,
    suppress_x_up: u16,
    hold: Option<RightHold>,
}

struct RightHold {
    timer: usize,
    id: i32,
    point: POINT,
}

impl MouseHookState {
    fn cancel_hold(&mut self) {
        if let Some(hold) = self.hold.take()
            && hold.timer != 0
        {
            unsafe { KillTimer(ptr::null_mut(), hold.timer) };
        }
    }

    fn begin_hold(&mut self, id: i32, point: POINT) {
        self.cancel_hold();
        let timer = unsafe { SetTimer(ptr::null_mut(), 0, RHOLD_DELAY_MS, None) };
        if timer != 0 {
            self.hold = Some(RightHold { timer, id, point });
        }
    }

    fn fire_hold(&mut self, timer: usize, pressed: bool) {
        let Some(hold) = self
            .hold
            .as_mut()
            .filter(|h| h.timer == timer && timer != 0)
        else {
            return;
        };
        unsafe { KillTimer(ptr::null_mut(), timer) };
        if pressed && post_trigger(self.host_hwnd, hold.id, hold.point) {
            // 已触发，等待松开并抑制原生右键菜单。
            hold.timer = 0;
        } else {
            self.hold = None;
        }
    }
}

thread_local! {
    static MOUSE_STATE: RefCell<MouseHookState> = RefCell::new(MouseHookState::default());
}

fn post_trigger(host: HWND, id: i32, point: POINT) -> bool {
    unsafe { PostMessageW(host, WM_APP_MOUSE_TRIGGER, id as WPARAM, pack_point(point)) != 0 }
}

/// 钩子和长按计时使用自己的消息队列，避免主窗口等待文件或系统接口时拖慢鼠标输入。
pub(super) struct Listener {
    thread_id: u32,
    hook: HHOOK,
}

impl Drop for Listener {
    fn drop(&mut self) {
        // 先解绑，再请求线程退出。不能在 UI 线程 join 可能正在调用下一钩子的线程。
        unsafe {
            UnhookWindowsHookEx(self.hook);
            PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
        }
    }
}

pub(super) fn listen(host: HWND, bindings: Vec<MouseBinding>) -> Result<Option<Listener>, String> {
    if bindings.is_empty() {
        return Ok(None);
    }
    // 只有宿主接收句柄后才进入消息循环。若宿主超时，发送失败会立即卸钩。
    let (tx, rx) = mpsc::sync_channel(0);
    let host = host as usize;
    thread::Builder::new()
        .name("PanTools-mouse".into())
        .stack_size(256 * 1024)
        .spawn(move || unsafe {
            // 安装后立即进入阻塞式消息循环。没有鼠标操作时不轮询。
            let mut msg = std::mem::zeroed();
            PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_NOREMOVE);
            MOUSE_STATE.replace(MouseHookState {
                host_hwnd: host as HWND,
                bindings,
                ..Default::default()
            });
            let hook =
                SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), module_handle(), 0);
            if hook.is_null() {
                let _ = tx.send(Err(format!(
                    "安装鼠标快捷键失败：{}",
                    std::io::Error::last_os_error()
                )));
                return;
            }
            if tx.send(Ok((GetCurrentThreadId(), hook as usize))).is_err() {
                UnhookWindowsHookEx(hook);
                return;
            }
            drop(tx);
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_TIMER {
                    let pressed = GetAsyncKeyState(VK_RBUTTON as i32) < 0;
                    MOUSE_STATE.with_borrow_mut(|st| st.fire_hold(msg.wParam, pressed));
                }
            }
            MOUSE_STATE.with_borrow_mut(MouseHookState::cancel_hold);
        })
        .map_err(|e| format!("无法启动鼠标快捷键线程：{e}"))?;
    let (thread_id, hook) = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .map_err(|_| "鼠标快捷键线程未就绪")??;
    Ok(Some(Listener {
        thread_id,
        hook: hook as HHOOK,
    }))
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
        process_mouse(&mut st, msg, info, current_async_modifiers)
    });

    if swallow {
        1
    } else {
        // SAFETY: 未命中的鼠标事件继续传递给系统下一钩子。
        unsafe { CallNextHookEx(ptr::null_mut(), n_code, wparam, lparam) }
    }
}

fn process_mouse(
    st: &mut MouseHookState,
    msg: u32,
    info: &MSLLHOOKSTRUCT,
    modifiers: impl FnOnce() -> u32,
) -> bool {
    if st.bindings.is_empty() || st.host_hwnd.is_null() {
        return false;
    }

    match msg {
        WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_RBUTTONDOWN => {
            let xbtn = (info.mouseData >> 16) as u16;
            let kind = match msg {
                WM_MBUTTONDOWN => MouseButtonKind::Middle,
                WM_RBUTTONDOWN => MouseButtonKind::RightLongPress,
                _ if xbtn == 1 => MouseButtonKind::X1,
                _ if xbtn == 2 => MouseButtonKind::X2,
                _ => return false,
            };
            if !st.bindings.iter().any(|b| b.trigger.button == kind) {
                return false;
            }
            let mods = modifiers();
            let Some(id) = st
                .bindings
                .iter()
                .find(|b| b.matches(kind, mods))
                .map(|b| b.id)
            else {
                return false;
            };
            if msg == WM_RBUTTONDOWN {
                st.begin_hold(id, info.pt);
                return false;
            }
            let sent = post_trigger(st.host_hwnd, id, info.pt);
            if sent && msg == WM_XBUTTONDOWN {
                st.suppress_x_up = xbtn;
            }
            sent
        }
        WM_XBUTTONUP => {
            let xbtn = (info.mouseData >> 16) as u16;
            if st.suppress_x_up != 0 && st.suppress_x_up == xbtn {
                st.suppress_x_up = 0;
                return true;
            }
            false
        }
        WM_MOUSEMOVE => {
            if let Some(hold) = &st.hold
                && hold.timer != 0
                && ((info.pt.x - hold.point.x).abs() > RHOLD_DRAG_TOLERANCE
                    || (info.pt.y - hold.point.y).abs() > RHOLD_DRAG_TOLERANCE)
            {
                st.cancel_hold();
            }
            false
        }
        WM_RBUTTONUP => {
            let triggered = st.hold.as_ref().is_some_and(|h| h.timer == 0);
            st.cancel_hold();
            triggered
        }
        _ => false,
    }
}

#[test]
fn mouse_shortcuts_dispatch_to_the_host_and_cancel_dragged_holds() {
    use windows_sys::{
        Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, PM_REMOVE, WS_POPUP},
        core::w,
    };
    // 隐藏窗口接收真正的异步消息，测试不会安装全局钩子或向桌面发送按键。
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            module_handle(),
            ptr::null(),
        )
    };
    assert!(!hwnd.is_null());
    let mut st = MouseHookState {
        host_hwnd: hwnd,
        bindings: [
            MouseButtonKind::X1,
            MouseButtonKind::X2,
            MouseButtonKind::RightLongPress,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, button)| MouseBinding {
            id: i as i32 + 1,
            trigger: ParsedMouseTrigger {
                modifiers: 0,
                button,
            },
            scope: None,
        })
        .collect(),
        ..Default::default()
    };
    let next = || unsafe {
        let mut msg = std::mem::zeroed();
        (PeekMessageW(
            &mut msg,
            hwnd,
            WM_APP_MOUSE_TRIGGER,
            WM_APP_MOUSE_TRIGGER,
            PM_REMOVE,
        ) != 0)
            .then(|| (msg.wParam, unpack_point(msg.lParam)))
    };
    let mut info: MSLLHOOKSTRUCT = unsafe { std::mem::zeroed() };
    info.pt = POINT { x: -10, y: 19 };
    for id in [1, 2] {
        info.mouseData = id << 16;
        assert!(!process_mouse(&mut st, WM_XBUTTONDOWN, &info, || {
            MOD_CONTROL
        }));
        assert!(process_mouse(&mut st, WM_XBUTTONDOWN, &info, || 0));
        assert!(process_mouse(
            &mut st,
            WM_XBUTTONUP,
            &info,
            || unreachable!()
        ));
        assert!(!process_mouse(
            &mut st,
            WM_XBUTTONUP,
            &info,
            || unreachable!()
        ));
        assert_eq!(next(), Some((id as usize, (-10, 19))));
        assert!(next().is_none());
    }
    assert!(!process_mouse(
        &mut st,
        WM_MBUTTONDOWN,
        &info,
        || unreachable!()
    ));
    for dragged in [true, false] {
        assert!(!process_mouse(&mut st, WM_RBUTTONDOWN, &info, || 0));
        let timer = st.hold.as_ref().unwrap().timer;
        if dragged {
            info.pt.x += 20;
            process_mouse(&mut st, WM_MOUSEMOVE, &info, || unreachable!());
            info.pt.x -= 20;
        }
        st.fire_hold(timer, true);
        assert_eq!(next(), (!dragged).then_some((3, (-10, 19))));
        assert_eq!(
            process_mouse(&mut st, WM_RBUTTONUP, &info, || unreachable!()),
            !dragged
        );
        assert!(st.hold.is_none());
    }
    unsafe { DestroyWindow(hwnd) };
    assert!(listen(hwnd, vec![]).unwrap().is_none());
}

#[test]
fn trigger_preserves_signed_virtual_screen_coordinates() {
    for (x, y) in [
        (0, 0),
        (-1920, 310),
        (28, -760),
        (-35400, -45200),
        (42100, 24),
    ] {
        assert_eq!(unpack_point(pack_point(POINT { x, y })), (x, y));
    }
}
