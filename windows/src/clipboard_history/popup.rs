use super::{Entry, history};
use crate::app::{theme::*, ui::*};
use std::{cell::RefCell, mem, ptr, sync::Arc};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Input::KeyboardAndMouse::{
            GetCapture, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
        },
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const WIDTH: i32 = 388;
const HEADER: i32 = 48;
const ROW: i32 = 43;
const FOOTER: i32 = 36;
const VISIBLE: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Clear,
    Row(usize),
}

struct Panel {
    hwnd: HWND,
    dpi: u32,
    fonts: FontSet,
    records: Vec<Arc<Entry>>,
    limit: usize,
    start: usize,
    focus: usize,
    pressed: Option<Target>,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

impl Panel {
    fn load(&mut self) {
        let h = history();
        self.records = h.entries.iter().cloned().collect();
        self.limit = h.limit;
        self.start = 0;
        self.focus = 0;
        // 刷新后，同一行号可能已经指向另一条内容。
        self.pressed = None;
    }

    fn size(&self) -> (i32, i32) {
        let rows = self.records.len().clamp(2, VISIBLE);
        (
            scale(WIDTH, self.dpi),
            scale(HEADER + FOOTER, self.dpi) + scale(ROW, self.dpi) * rows as i32,
        )
    }

    fn clear_rect(&self) -> RECT {
        let s = |v| scale(v, self.dpi);
        RECT {
            left: s(WIDTH - 82),
            top: s(6),
            right: s(WIDTH - 8),
            bottom: s(42),
        }
    }

    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        if !self.records.is_empty() && pt_in_rect(self.clear_rect(), x, y) {
            return Some(Target::Clear);
        }
        let offset = y - scale(HEADER, self.dpi);
        if x < 0 || x >= scale(WIDTH, self.dpi) || offset < 0 {
            return None;
        }
        let row = (offset / scale(ROW, self.dpi)) as usize;
        let index = self.start + row;
        (row < VISIBLE && index < self.records.len()).then_some(Target::Row(index))
    }

    fn release(&mut self, x: i32, y: i32) -> Option<Target> {
        // 快捷启动在按下时打开浮窗。它的抬键不属于剪贴板上的点击。
        let pressed = self.pressed.take()?;
        self.hit(x, y).filter(|target| *target == pressed)
    }

    fn paint(&self, dc: HDC) {
        let s = |v| scale(v, self.dpi);
        let (w, h) = self.size();
        let Some(buffer) = DoubleBuffer::new(dc, w, h) else {
            return;
        };
        let draw = buffer.hdc;
        let rc = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        fill_rect(draw, rc(0, 0, w, h), BG_SURFACE);
        draw_text(
            draw,
            "剪贴板",
            rc(s(16), 0, s(90), s(HEADER)),
            self.fonts.title,
            TEXT_PRIMARY,
            flags,
        );
        draw_text(
            draw,
            &format!("{} / {}", self.records.len(), self.limit),
            rc(s(82), 0, s(195), s(HEADER)),
            self.fonts.caption,
            TEXT_SECONDARY,
            flags,
        );
        if !self.records.is_empty() {
            draw_text(
                draw,
                "清空历史",
                self.clear_rect(),
                self.fonts.caption,
                TEXT_SECONDARY,
                flags | DT_CENTER,
            );
        }
        draw_line(draw, 0, s(HEADER) - 1, w, s(HEADER) - 1, BORDER_LIGHT);
        if self.records.is_empty() {
            let note = if self.limit == 0 {
                "已暂停记录，可在剪贴板设置中调整条数"
            } else if !super::WORKER.with_borrow(Option::is_some) {
                "无法监听剪贴板，请重新启用该工具"
            } else {
                "复制文字、图片或文件后会显示在这里"
            };
            draw_text(
                draw,
                note,
                rc(0, s(HEADER), w, h - s(FOOTER)),
                self.fonts.body,
                TEXT_SECONDARY,
                flags | DT_CENTER,
            );
        }
        for (i, e) in self
            .records
            .iter()
            .enumerate()
            .skip(self.start)
            .take(VISIBLE)
        {
            let top = s(HEADER) + (i - self.start) as i32 * s(ROW);
            let bottom = top + s(ROW);
            if self.focus == i {
                fill_round_rect(
                    draw,
                    rc(s(7), top + s(2), w - s(8), bottom - s(2)),
                    s(7),
                    BG_SELECTED,
                    None,
                );
            }
            let color = match e.kind {
                "文件" => rgb(159, 92, 15),
                "图片" => rgb(26, 123, 109),
                _ => rgb(68, 95, 164),
            };
            draw_text(
                draw,
                e.kind,
                rc(s(17), top, s(55), bottom),
                self.fonts.caption,
                color,
                flags,
            );
            let mut left = s(62);
            if let Some((width, height, bits, bytes)) = e.bitmap() {
                // 只向 GDI 传入重建的头和已核对长度的像素区。
                let height_abs = height.abs();
                let ratio = (s(52) as f64 / width as f64).min(s(31) as f64 / height_abs as f64);
                let dw = (width as f64 * ratio).round().max(1.) as i32;
                let dh = (height_abs as f64 * ratio).round().max(1.) as i32;
                unsafe {
                    let mut info: BITMAPINFO = mem::zeroed();
                    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
                    info.bmiHeader.biWidth = width;
                    info.bmiHeader.biHeight = height;
                    info.bmiHeader.biPlanes = 1;
                    info.bmiHeader.biBitCount = bits;
                    StretchDIBits(
                        draw,
                        left + (s(52) - dw) / 2,
                        (top + bottom - dh) / 2,
                        dw,
                        dh,
                        0,
                        0,
                        width,
                        height_abs,
                        bytes.as_ptr().cast(),
                        &info,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
                left += s(63);
            }
            draw_text(
                draw,
                &e.preview,
                rc(left, top, w - s(20), bottom),
                self.fonts.body,
                TEXT_PRIMARY,
                flags,
            );
        }
        let foot = h - s(FOOTER);
        if self.records.len() > VISIBLE {
            let len = self.records.len() as i32;
            let available = foot - s(HEADER);
            let thumb = (available * VISIBLE as i32 / len).max(s(14));
            let y = s(HEADER) + self.start as i32 * (available - thumb) / (len - VISIBLE as i32);
            fill_round_rect(
                draw,
                rc(w - s(5), y, w - s(2), y + thumb),
                s(2),
                SCROLLBAR_THUMB,
                None,
            );
        }
        draw_line(draw, 0, foot, w, foot, BORDER_LIGHT);
        draw_text(
            draw,
            "↑↓ 选择    Enter 复制    Esc 关闭",
            rc(s(16), foot, w - s(14), h),
            self.fonts.caption,
            TEXT_SECONDARY,
            flags,
        );
        buffer.present(dc);
    }
}

pub(super) fn close() {
    if let Some(p) = PANEL.take() {
        popup::unwatch(p.hwnd);
        unsafe {
            DestroyWindow(p.hwnd);
        }
    }
}

pub(super) fn refresh() {
    let info = PANEL.with_borrow_mut(|slot| {
        let panel = slot.as_mut()?;
        panel.load();
        Some((panel.hwnd, panel.size()))
    });
    if let Some((hwnd, (w, h))) = info {
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, w, h, SWP_NOMOVE | SWP_NOACTIVATE);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub(super) fn toggle() -> Result<(), String> {
    if PANEL.with_borrow(Option::is_some) {
        close();
        return Ok(());
    }
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("PanToolsClipboardHistory"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            w!("剪贴板"),
            WS_POPUP,
            pt.x,
            pt.y,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            module_handle(),
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("无法创建剪贴板窗口".into());
        }
        let dpi = window_dpi(hwnd);
        PANEL.replace(Some(Panel {
            hwnd,
            dpi,
            fonts: FontSet::new(dpi),
            records: Vec::new(),
            limit: 0,
            start: 0,
            focus: 0,
            pressed: None,
        }));
        refresh();
        let (w, h) = PANEL.with_borrow(|s| s.as_ref().unwrap().size());
        position_on_cursor_monitor(hwnd, w, h, 0.22);
        apply_dwm_rounded_corners(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        popup::watch(hwnd);
    }
    Ok(())
}

fn restore(hwnd: HWND, index: usize) {
    let selected = PANEL.with_borrow(|slot| {
        let panel = slot.as_ref()?;
        panel.records.get(index).cloned()
    });
    if let Some(entry) = selected {
        match entry.restore(hwnd) {
            Ok(()) => {
                let mut h = history();
                let epoch = h.epoch;
                h.push(epoch, entry);
                drop(h);
                close();
            }
            Err(err) => show_info_message(hwnd, "剪贴板", &err),
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => {
                close();
                0
            }
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => {
                popup::deactivated(hwnd, lp);
                0
            }
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                0
            }
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                PANEL.with_borrow(|s| {
                    if let Some(p) = s {
                        p.paint(dc)
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONDOWN | WM_MOUSEMOVE => {
                let x = lp as i16 as i32;
                let y = (lp >> 16) as i16 as i32;
                let hit = PANEL.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    let hit = p.hit(x, y);
                    if msg == WM_LBUTTONDOWN {
                        p.pressed = hit;
                    }
                    if let Some(Target::Row(index)) = hit {
                        p.focus = index;
                    }
                    hit
                });
                if msg == WM_LBUTTONDOWN && hit.is_some() {
                    SetCapture(hwnd);
                }
                if matches!(hit, Some(Target::Row(_))) {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                0
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                PANEL.with_borrow_mut(|slot| {
                    if let Some(p) = slot {
                        p.pressed = None;
                    }
                });
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_LBUTTONUP => {
                let x = lp as i16 as i32;
                let y = (lp >> 16) as i16 as i32;
                let click = PANEL.with_borrow_mut(|slot| slot.as_mut()?.release(x, y));
                // ReleaseCapture 会同步发送 WM_CAPTURECHANGED，先释放面板借用。
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                match click {
                    Some(Target::Clear) => {
                        let mut h = history();
                        h.epoch = h.epoch.wrapping_add(1);
                        h.entries.clear();
                        drop(h);
                        refresh()
                    }
                    Some(Target::Row(index)) => restore(hwnd, index),
                    None => {}
                }
                0
            }
            WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
                close();
                0
            }
            WM_KEYDOWN if wp as u16 == VK_RETURN => {
                if let Some(index) = PANEL.with_borrow(|slot| slot.as_ref().map(|p| p.focus)) {
                    restore(hwnd, index);
                }
                0
            }
            WM_KEYDOWN | WM_MOUSEWHEEL => {
                PANEL.with_borrow_mut(|slot| {
                    let Some(p) = slot.as_mut() else { return };
                    if msg == WM_MOUSEWHEEL {
                        let delta = if (wp >> 16) as i16 > 0 { -1 } else { 1 };
                        p.start = p
                            .start
                            .saturating_add_signed(delta)
                            .min(p.records.len().saturating_sub(VISIBLE));
                        p.focus = p
                            .focus
                            .saturating_add_signed(delta)
                            .min(p.records.len().saturating_sub(1));
                    } else {
                        match wp as u16 {
                            VK_UP => p.focus = p.focus.saturating_sub(1),
                            VK_DOWN => {
                                p.focus = (p.focus + 1).min(p.records.len().saturating_sub(1))
                            }
                            _ => return,
                        }
                        p.start = p
                            .start
                            .min(p.focus)
                            .max((p.focus + 1).saturating_sub(VISIBLE));
                    }
                });
                InvalidateRect(hwnd, ptr::null(), 0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(hwnd: HWND) -> Panel {
        let entries = ["第一条", "第二条"].map(|value| {
            Arc::new(Entry {
                kind: "文字",
                preview: value.into(),
                format: 13,
                bytes: vec![],
            })
        });
        Panel {
            hwnd,
            dpi: 96,
            fonts: FontSet::new(96),
            records: entries.into(),
            limit: 20,
            start: 0,
            focus: 0,
            pressed: None,
        }
    }

    #[test]
    fn only_a_complete_click_on_the_same_target_activates_it() {
        let mut p = panel(ptr::null_mut());
        let y = HEADER + ROW + 5;
        assert_eq!(p.release(180, y), None);
        p.pressed = p.hit(180, y);
        assert_eq!(p.release(180, y - ROW), None);
        p.pressed = p.hit(180, y);
        assert_eq!(p.release(330, 20), None);
        p.pressed = p.hit(180, y);
        assert_eq!(p.release(185, y + 1), Some(Target::Row(1)));
        assert_eq!(p.release(185, y + 1), None);
        p.pressed = p.hit(330, 20);
        assert_eq!(p.release(330, 20), Some(Target::Clear));
    }

    #[test]
    fn release_from_launcher_must_not_clear_history() {
        // 在隐藏窗口上回放上一浮窗传来的抬键，不读写系统剪贴板。
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                w!("STATIC"),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                WIDTH,
                170,
                ptr::null_mut(),
                ptr::null_mut(),
                module_handle(),
                ptr::null(),
            );
            assert!(!hwnd.is_null());
            let p = panel(hwnd);
            history().entries = p.records.iter().cloned().collect();
            PANEL.replace(Some(p));
            proc(hwnd, WM_LBUTTONUP, 0, (20 << 16) | 330);
            proc(hwnd, WM_CLOSE, 0, 0);
            assert_eq!(IsWindow(hwnd), 0);
            let entries = mem::take(&mut history().entries);
            assert_eq!(entries.len(), 2);
            assert!(entries.iter().all(|entry| Arc::strong_count(entry) == 1));
        }
    }
}
