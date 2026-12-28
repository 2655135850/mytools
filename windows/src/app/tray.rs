use std::ptr;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, KillTimer, MF_SEPARATOR,
    MF_STRING, PostMessageW, SetForegroundWindow, SetTimer, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, TrackPopupMenu, WM_APP, WM_NULL,
};

use crate::app::ui::to_wide;

pub const WM_TRAY_ICON: u32 = WM_APP + 1;
pub const TRAY_RETRY_TIMER: usize = 9002;

const RETRY_DELAYS_MS: [u32; 6] = [500, 1_000, 2_000, 4_000, 8_000, 16_000];
const TRAY_UID: u32 = 1;
const CMD_OPEN_SETTINGS: u32 = 1001;
const CMD_OPEN_QUICK_LAUNCH: u32 = 1002;
const CMD_EXIT: u32 = 1003;
const CMD_TODO: u32 = 1004;
const CMD_RECEIVE: u32 = 1005;
const CMD_STOP_RECEIVING: u32 = 1006;
const CMD_WINDOWS: u32 = 1007;
const CMD_LAYOUT: u32 = 1008;
const CMD_WINDOW_SETTINGS: u32 = 1009;

thread_local! {
    static LAN_NOTICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn lan_notice() -> bool {
    LAN_NOTICE.get()
}

pub(crate) fn notify_lan(title: &str, body: &str) {
    if notify(crate::app::host_window(), title, body) {
        LAN_NOTICE.set(true);
    }
}

/// 使用已有托盘图标投递 Windows 通知，不创建常驻提醒窗口。
pub(crate) fn notify(hwnd: HWND, title: &str, body: &str) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_UID;
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    write_notice(&mut data.szInfoTitle, title);
    write_notice(&mut data.szInfo, body);
    let shown = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 };
    if shown {
        LAN_NOTICE.set(false);
    }
    shown
}

fn write_notice(dst: &mut [u16], text: &str) {
    let mut used = 0;
    for ch in text.chars().filter(|ch| !ch.is_control()) {
        if used + ch.len_utf16() >= dst.len() {
            break;
        }
        used += ch.encode_utf16(&mut dst[used..]).len();
    }
    dst[used] = 0;
}

#[test]
fn notice_reserves_a_terminator_and_does_not_split_a_surrogate_pair() {
    let mut buf = [1; 5];
    write_notice(&mut buf, "审\n核📝中");
    assert_eq!(String::from_utf16(&buf[..4]).unwrap(), "审核📝");
    assert_eq!(buf[4], 0);
    write_notice(&mut buf, "请审核📝");
    assert_eq!(buf[3], 0);
}

/// 系统托盘右键菜单命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    OpenSettings,
    OpenQuickLaunch,
    Todo,
    Receive,
    StopReceiving,
    ToggleWindows,
    RestoreWindows,
    WindowSettings,
    Exit,
}

/// Windows 系统托盘图标封装，负责添加、重建与退出时清理。
pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
    // 0 表示没有挂起的计时器，非零值为下一次重试的序号。
    retry_step: usize,
}

fn register_icon(
    verify_first: bool,
    step: usize,
    mut send: impl FnMut(u32) -> bool,
    arm_timer: impl FnOnce(u32) -> bool,
) -> (bool, usize) {
    // Explorer 可能已处理上一次超时的 ADD。同一 HWND 和 uID 可以用 MODIFY 确认。
    if (verify_first && send(NIM_MODIFY)) || send(NIM_ADD) || send(NIM_MODIFY) {
        return (true, 0);
    }
    if let Some(&delay) = RETRY_DELAYS_MS.get(step)
        && arm_timer(delay)
    {
        return (false, step + 1);
    }
    (false, 0)
}

impl TrayIcon {
    pub fn new(hwnd: HWND, icon: HICON) -> Self {
        let mut tray = Self {
            hwnd,
            icon,
            added: false,
            retry_step: 0,
        };
        tray.add();
        tray
    }

    pub fn add(&mut self) {
        // 首次启动或收到 TaskbarCreated 时重新建立图标。
        self.refresh(false, 0);
    }

    pub fn ensure(&mut self) {
        // 唤醒已有实例时优先复用图标。正在重试时保留当前退避间隔。
        self.refresh(true, self.retry_step.saturating_sub(1));
    }

    pub fn retry(&mut self) {
        // KillTimer 不会移除已入队的 WM_TIMER。
        if self.retry_step != 0 {
            self.refresh(false, self.retry_step);
        }
    }

    fn refresh(&mut self, verify_first: bool, step: usize) {
        self.cancel_retry();
        let data = self.build_nid();
        let hwnd = self.hwnd;
        (self.added, self.retry_step) = register_icon(
            verify_first,
            step,
            |command| unsafe { Shell_NotifyIconW(command, &data) != 0 },
            |delay| unsafe { SetTimer(hwnd, TRAY_RETRY_TIMER, delay, None) != 0 },
        );
    }

    fn cancel_retry(&mut self) {
        if std::mem::take(&mut self.retry_step) != 0 {
            unsafe { KillTimer(self.hwnd, TRAY_RETRY_TIMER) };
        }
    }

    pub fn remove(&mut self) {
        self.cancel_retry();
        if std::mem::take(&mut self.added) {
            let data = self.build_nid();
            unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        }
    }

    /// 在当前鼠标位置弹出极简托盘右键菜单（不持有应用状态借用，防止模态菜单重入）。
    pub fn show_context_menu(
        hwnd: HWND,
        main_window_trigger: &str,
        quick_launch_trigger: &str,
        todo_enabled: bool,
    ) -> Option<TrayCommand> {
        let open_label = if main_window_trigger.trim().is_empty() {
            to_wide("打开主设置")
        } else {
            to_wide(&format!("打开主设置\t{main_window_trigger}"))
        };
        let quick_label = if quick_launch_trigger.trim().is_empty() {
            to_wide("快捷启动菜单")
        } else {
            to_wide(&format!("快捷启动菜单\t{quick_launch_trigger}"))
        };
        let exit_label = to_wide("退出 PanTools");

        // SAFETY: Win32 托盘右键菜单标准流程（先 SetForegroundWindow，结束后投递 WM_NULL 关闭菜单焦点）。
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            AppendMenuW(
                menu,
                MF_STRING,
                CMD_OPEN_SETTINGS as usize,
                open_label.as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_STRING,
                CMD_OPEN_QUICK_LAUNCH as usize,
                quick_label.as_ptr(),
            );
            if todo_enabled {
                AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_TODO as usize,
                    to_wide("待办管理").as_ptr(),
                );
            }
            if crate::app::tool_enabled("window_manager") {
                let active = crate::window_manager::active();
                let label = if active { "暂停窗口管理" } else { "开启窗口管理" };
                AppendMenuW(menu, MF_STRING, CMD_WINDOWS as usize, to_wide(label).as_ptr());
                if active {
                    AppendMenuW(menu, MF_STRING, CMD_LAYOUT as usize, to_wide("恢复所有窗口布局并关闭").as_ptr());
                }
                AppendMenuW(menu, MF_STRING, CMD_WINDOW_SETTINGS as usize, to_wide("窗口管理设置").as_ptr());
            }
            if crate::lan_transfer::receiving() {
                AppendMenuW(menu, MF_STRING, CMD_RECEIVE as usize, to_wide("打开局域网接收").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_STOP_RECEIVING as usize, to_wide("停止接收").as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, CMD_EXIT as usize, exit_label.as_ptr());

            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                ptr::null(),
            ) as u32;
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);

            match cmd {
                CMD_OPEN_SETTINGS => Some(TrayCommand::OpenSettings),
                CMD_OPEN_QUICK_LAUNCH => Some(TrayCommand::OpenQuickLaunch),
                CMD_TODO => Some(TrayCommand::Todo),
                CMD_RECEIVE => Some(TrayCommand::Receive),
                CMD_STOP_RECEIVING => Some(TrayCommand::StopReceiving),
                CMD_WINDOWS => Some(TrayCommand::ToggleWindows),
                CMD_LAYOUT => Some(TrayCommand::RestoreWindows),
                CMD_WINDOW_SETTINGS => Some(TrayCommand::WindowSettings),
                CMD_EXIT => Some(TrayCommand::Exit),
                _ => None,
            }
        }
    }

    fn build_nid(&self) -> NOTIFYICONDATAW {
        // SAFETY: 零初始化标准 Win32 POD 结构。
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_UID;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY_ICON;
        data.hIcon = self.icon;

        let tip = "PanTools（双击打开设置）";
        for (dst, src) in data.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        data
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_and_recovery_reuse_existing_icons() {
        for (verify, expected) in [
            (false, &[NIM_ADD][..]),
            (false, &[NIM_ADD, NIM_MODIFY][..]),
            (true, &[NIM_MODIFY][..]),
            (true, &[NIM_MODIFY, NIM_ADD][..]),
            (true, &[NIM_MODIFY, NIM_ADD, NIM_MODIFY][..]),
        ] {
            let mut calls = Vec::new();
            let result = register_icon(
                verify,
                0,
                |cmd| {
                    calls.push(cmd);
                    calls.len() == expected.len()
                },
                |_| panic!("成功后不应安排重试"),
            );
            assert_eq!(calls, expected);
            assert_eq!(result, (true, 0));
        }
    }

    #[test]
    fn unavailable_explorer_uses_a_finite_backoff() {
        let mut delays = Vec::new();
        let mut step = 0;
        for _ in 0..=RETRY_DELAYS_MS.len() {
            let (added, next) = register_icon(
                false,
                step,
                |_| false,
                |delay| {
                    delays.push(delay);
                    true
                },
            );
            assert!(!added);
            step = next;
        }
        assert_eq!(delays, RETRY_DELAYS_MS);
        assert_eq!(step, 0);
        assert_eq!(register_icon(true, step, |_| false, |_| true), (false, 1));
    }

    #[test]
    fn recovery_or_timer_failure_leaves_no_retry_pending() {
        assert_eq!(register_icon(false, 2, |_| true, |_| true), (true, 0));
        assert_eq!(register_icon(false, 2, |_| false, |_| false), (false, 0));
    }
}
