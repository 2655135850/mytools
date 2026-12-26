use std::ptr;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, MF_SEPARATOR, MF_STRING,
    PostMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
    TrackPopupMenu, WM_APP, WM_NULL,
};

use crate::app::ui::to_wide;

pub const WM_TRAY_ICON: u32 = WM_APP + 1;

const TRAY_UID: u32 = 1;
const CMD_OPEN_SETTINGS: u32 = 1001;
const CMD_OPEN_QUICK_LAUNCH: u32 = 1002;
const CMD_EXIT: u32 = 1003;
const CMD_TODO: u32 = 1004;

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
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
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
    Exit,
}

/// Windows 系统托盘图标封装，负责添加、重建与退出时清理。
pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, icon: HICON) -> Self {
        let mut tray = Self {
            hwnd,
            icon,
            added: false,
        };
        tray.add();
        tray
    }

    pub fn add(&mut self) {
        let mut data = self.build_nid();
        // SAFETY: NOTIFYICONDATAW 结构体大小与字段完整初始化。
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &mut data) };
        self.added = ok != 0;
    }

    pub fn remove(&mut self) {
        if !self.added {
            return;
        }
        let mut data = self.build_nid();
        // SAFETY: 退出或清理时卸载托盘图标。
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &mut data);
        }
        self.added = false;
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
        let exit_label = to_wide("退出 mytools");

        // SAFETY: Win32 托盘右键菜单标准流程（先 SetForegroundWindow，结束后投递 WM_NULL 关闭菜单焦点）。
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return None;
            }
            AppendMenuW(menu, MF_STRING, CMD_OPEN_SETTINGS as usize, open_label.as_ptr());
            AppendMenuW(
                menu,
                MF_STRING,
                CMD_OPEN_QUICK_LAUNCH as usize,
                quick_label.as_ptr(),
            );
            if todo_enabled {
                AppendMenuW(menu, MF_STRING, CMD_TODO as usize, to_wide("待办管理").as_ptr());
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

        let tip = "mytools（双击打开设置）";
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
