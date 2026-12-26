//! 统一配置窗的可编辑下拉框。每个框独立接收结果，切换页面或修改密钥即丢弃旧通道。
use super::{get_window_text, set_window_text, to_wide};
use crate::app::{
    module::ChoiceKey,
    theme::{
        BG_SURFACE, BG_WINDOW, BORDER_STRONG, TEXT_SECONDARY, draw_line, fill_rect,
        fill_round_rect, scale,
    },
};
use std::{sync::mpsc, thread};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, ExcludeClipRect, HDC, InvalidateRect, RestoreDC, SaveDC,
};
use windows_sys::Win32::UI::{
    Controls::{CB_SETCUEBANNER, COMBOBOXINFO, EM_SETMARGINS, GetComboBoxInfo},
    Shell::{DefSubclassProc, SetWindowSubclass},
    WindowsAndMessaging::*,
};

pub(super) const READY: u32 = WM_APP + 72;

type Items = Result<Vec<String>, String>;

#[derive(Default)]
pub(super) struct Choices {
    pending: Option<mpsc::Receiver<Items>>,
    pub hint: Option<(String, bool)>,
}

impl Choices {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn start(
        &mut self,
        owner: HWND,
        idx: usize,
        key: ChoiceKey,
        fetch: fn(ChoiceKey) -> Items,
    ) {
        if self.busy() {
            return;
        }
        let dest = owner as isize;
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("settings-list".into())
            .spawn(move || {
                if sender.send(fetch(key)).is_ok() {
                    unsafe {
                        PostMessageW(dest as HWND, READY, idx, 0);
                    }
                }
            });
        if worker.is_ok() {
            self.pending = Some(receiver);
            self.hint = Some(("正在获取列表…".into(), false));
        } else {
            self.hint = Some(("无法启动查询，请重试".into(), true));
        }
    }

    pub fn finish(&mut self, combo: HWND) -> bool {
        let Some(reply) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return false;
        };
        self.pending = None;
        match reply {
            Ok(items) if !items.is_empty() => {
                let current = get_window_text(combo);
                let message =
                    if !current.trim().is_empty() && !items.iter().any(|id| id == current.trim()) {
                        format!("已获取 {} 项。当前名称不在列表中，可重新选择", items.len())
                    } else {
                        format!("已获取 {} 项，展开选择或手动输入", items.len())
                    };
                replace_options(combo, &items);
                self.hint = Some((message, false));
                true
            }
            Ok(_) => {
                self.hint = Some(("列表为空，可手动输入".into(), true));
                false
            }
            Err(error) => {
                self.hint = Some((error, true));
                false
            }
        }
    }
}

pub(super) fn setup(combo: HWND, dpi: u32, placeholder: &str) {
    unsafe {
        SendMessageW(
            combo,
            CB_SETCUEBANNER,
            0,
            to_wide(placeholder).as_ptr() as isize,
        );
        SendMessageW(combo, CB_SETITEMHEIGHT, usize::MAX, scale(22, dpi) as isize);
        SendMessageW(combo, CB_SETDROPPEDWIDTH, scale(390, dpi) as usize, 0);
        if let Some(info) = combo_info(combo) {
            SendMessageW(
                info.hwndItem,
                EM_SETMARGINS,
                EC_LEFTMARGIN as usize,
                scale(5, dpi) as isize,
            );
            SetWindowSubclass(combo, Some(combo_proc), 1, dpi as usize);
        }
    }
}

fn combo_info(hwnd: HWND) -> Option<COMBOBOXINFO> {
    unsafe {
        let mut info: COMBOBOXINFO = std::mem::zeroed();
        info.cbSize = size_of::<COMBOBOXINFO>() as u32;
        (GetComboBoxInfo(hwnd, &mut info) != 0).then_some(info)
    }
}

// 文字输入、选择和滚动仍由原生组合框处理，只自绘外框和下拉箭头。
fn paint_frame(hwnd: HWND, dc: HDC, dpi: u32, info: COMBOBOXINFO) {
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let r = info.rcItem;
        ExcludeClipRect(dc, r.left, r.top, r.right, r.bottom);
        let mut bounds = std::mem::zeroed();
        GetClientRect(hwnd, &mut bounds);
        fill_rect(dc, bounds, BG_SURFACE);
        fill_round_rect(dc, bounds, scale(6, dpi), BG_WINDOW, Some(BORDER_STRONG));
        let x = (info.rcButton.left + info.rcButton.right) / 2;
        let y = bounds.bottom / 2;
        let size = scale(4, dpi);
        draw_line(dc, x - size, y - size / 2, x, y + size / 2, TEXT_SECONDARY);
        draw_line(
            dc,
            x,
            y + size / 2,
            x + size + 1,
            y - size / 2 - 1,
            TEXT_SECONDARY,
        );
        RestoreDC(dc, saved);
    }
}

unsafe extern "system" fn combo_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    dpi: usize,
) -> LRESULT {
    unsafe {
        if matches!(msg, WM_PAINT | WM_PRINTCLIENT)
            && let Some(info) = combo_info(hwnd)
        {
            if msg == WM_PAINT {
                let mut ps = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                paint_frame(hwnd, dc, dpi as u32, info);
                EndPaint(hwnd, &ps);
            } else {
                paint_frame(hwnd, wp as HDC, dpi as u32, info);
            }
            return 0;
        }
        // 未展开时让滚轮继续滚动设置页，避免意外切换模型。
        if msg == WM_MOUSEWHEEL && SendMessageW(hwnd, CB_GETDROPPEDSTATE, 0, 0) == 0 {
            return SendMessageW(GetParent(hwnd), msg, wp, lp);
        }
        let result = DefSubclassProc(hwnd, msg, wp, lp);
        if matches!(msg, WM_LBUTTONUP | WM_CAPTURECHANGED | CB_SHOWDROPDOWN) {
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
        result
    }
}

pub(super) fn position(combo: HWND, r: RECT, dpi: u32) {
    unsafe {
        let mut field: RECT = std::mem::zeroed();
        GetWindowRect(combo, &mut field);
        let height = field.bottom - field.top;
        MoveWindow(
            combo,
            r.left,
            r.top + (r.bottom - r.top - height) / 2,
            r.right - r.left,
            height + scale(190, dpi),
            1,
        );
    }
}

pub(super) fn replace_options(combo: HWND, items: &[String]) {
    let current = get_window_text(combo);
    unsafe {
        SendMessageW(combo, CB_SHOWDROPDOWN, 0, 0);
        SendMessageW(combo, CB_RESETCONTENT, 0, 0);
        for item in items {
            SendMessageW(combo, CB_ADDSTRING, 0, to_wide(item).as_ptr() as isize);
        }
        if let Some(idx) = items.iter().position(|id| *id == current) {
            SendMessageW(combo, CB_SETCURSEL, idx, 0);
        } else {
            set_window_text(combo, &current);
        }
    }
}
