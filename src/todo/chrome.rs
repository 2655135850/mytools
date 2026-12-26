//! 待办列表和编辑窗共用的标题栏。拖动、缩放和系统命令仍交给 Windows。
use crate::app::{theme::*, ui::window_dpi};
use std::{cell::Cell, mem, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub(super) const HEIGHT: i32 = 48;
pub(super) const GREEN: u32 = rgb(5, 129, 93);

/// 按目标尺寸生成圆角勾选图标，调用方负责用 DestroyIcon 释放。
pub(crate) fn icon(size: i32) -> HICON {
    let mut pixels = Vec::with_capacity((size * size) as usize);
    let unit = 8.0 / size as f32;
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0u32; 4];
            for j in 0..4 {
                for i in 0..4 {
                    let x = ((4 * x + i) as f32 + 0.5) * unit;
                    let y = ((4 * y + j) as f32 + 0.5) * unit;
                    if (x - x.clamp(8., 24.)).hypot(y - y.clamp(8., 24.)) > 7. {
                        continue;
                    }
                    let a = ((x + y - 24.) * 0.5).clamp(0., 5.);
                    let b = ((x - y + 8.) * 0.5).clamp(0., 10.);
                    let tick = (x - 8. - a).hypot(y - 16. - a) < 1.9
                        || (x - 13. - b).hypot(y - 21. + b) < 1.9;
                    let ink: [u32; 4] = if tick {
                        [255, 255, 255, 255]
                    } else {
                        [93, 129, 5, 255]
                    };
                    for (total, channel) in sum.iter_mut().zip(ink) {
                        *total += channel;
                    }
                }
            }
            pixels.push(u32::from_le_bytes(sum.map(|c| ((c + 8) / 16) as u8)));
        }
    }
    icon_from_pixels(size as usize, &pixels)
}

pub(super) struct Caption {
    hwnd: HWND,
    icons: [HICON; 3],
    dpi: u32,
}

impl Drop for Caption {
    fn drop(&mut self) {
        for icon in self.icons {
            if !icon.is_null() {
                unsafe { DestroyIcon(icon) };
            }
        }
    }
}

impl Caption {
    pub(super) fn attach(hwnd: HWND, dpi: u32) -> Self {
        let icons = [16, 24, 32].map(|n| icon(scale(n, dpi)));
        unsafe {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icons[0] as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icons[2] as isize);
        }
        Self { hwnd, icons, dpi }
    }

    pub(super) fn draw(
        &self,
        dc: HDC,
        width: i32,
        fonts: &FontSet,
        title: &str,
        count: Option<usize>,
    ) {
        let s = |n| scale(n, self.dpi);
        let h = s(HEIGHT);
        let band = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: h,
        };
        fill_rect(dc, band, BG_SURFACE);
        unsafe {
            DrawIconEx(
                dc,
                s(16),
                (h - s(24)) / 2,
                self.icons[1],
                s(24),
                s(24),
                0,
                ptr::null_mut(),
                DI_NORMAL,
            );
        }
        let flags = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
        let title_end = {
            let r = RECT {
                left: s(48),
                right: width - s(136),
                ..band
            };
            draw_text(dc, title, r, fonts.title, TEXT_PRIMARY, flags);
            r.left + measure_text_width(dc, title, fonts.title)
        };
        if let Some(n) = count {
            let r = RECT {
                left: title_end + s(12),
                right: width - s(136),
                ..band
            };
            draw_text(
                dc,
                &format!("{n} 项"),
                r,
                fonts.caption,
                TEXT_SECONDARY,
                flags,
            );
        }
        let pointer = POINTER.get();
        let maximized = unsafe { IsZoomed(self.hwnd) != 0 };
        for (cmd, r) in buttons(width, self.dpi, resizable(self.hwnd)) {
            let hot = pointer.hwnd == self.hwnd && pointer.hot == Some(cmd);
            if hot {
                let bg = if cmd == SC_CLOSE {
                    BG_DANGER
                } else if pointer.down == Some(cmd) {
                    BG_SELECTED
                } else {
                    BG_HOVER
                };
                fill_round_rect(dc, r, s(6), bg, None);
            }
            let color = if hot && cmd == SC_CLOSE {
                TEXT_DANGER
            } else {
                TEXT_SECONDARY
            };
            let x = (r.left + r.right) / 2;
            let y = (r.top + r.bottom) / 2;
            let d = s(5);
            let line = |x1, y1, x2, y2| draw_line(dc, x1, y1, x2, y2, color);
            let square = |x, y, d| {
                line(x - d, y - d, x + d, y - d);
                line(x + d, y - d, x + d, y + d);
                line(x + d, y + d, x - d, y + d);
                line(x - d, y + d, x - d, y - d);
            };
            match cmd {
                SC_CLOSE => {
                    line(x - d, y - d, x + d + 1, y + d + 1);
                    line(x - d, y + d, x + d + 1, y - d - 1);
                }
                SC_MAXIMIZE if maximized => {
                    square(x - s(1), y + s(1), s(4));
                    line(x - s(3), y - d, x + d, y - d);
                    line(x + d, y - d, x + d, y + s(3));
                }
                SC_MAXIMIZE => square(x, y, d),
                _ => line(x - d, y, x + d + 1, y),
            }
        }
    }
}

fn resizable(hwnd: HWND) -> bool {
    unsafe { GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME != 0 }
}

fn buttons(width: i32, dpi: u32, resize: bool) -> impl Iterator<Item = (u32, RECT)> {
    [SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE]
        .into_iter()
        .filter(move |cmd| resize || *cmd != SC_MAXIMIZE)
        .enumerate()
        .map(move |(i, cmd)| {
            let right = width - scale(10 + i as i32 * 39, dpi);
            (
                cmd,
                RECT {
                    left: right - scale(36, dpi),
                    right,
                    top: scale(9, dpi),
                    bottom: scale(39, dpi),
                },
            )
        })
}

fn button(width: i32, dpi: u32, resize: bool, pt: POINT) -> Option<u32> {
    buttons(width, dpi, resize)
        .find(|(_, r)| pt_in_rect(*r, pt.x, pt.y))
        .map(|(cmd, _)| cmd)
}

fn hit(area: RECT, dpi: u32, resize: bool, zoomed: bool, pt: POINT) -> u32 {
    if resize && !zoomed {
        let edge = scale(5, dpi);
        let left = pt.x < edge;
        let right = pt.x >= area.right - edge;
        if pt.y < edge {
            return if left {
                HTTOPLEFT
            } else if right {
                HTTOPRIGHT
            } else {
                HTTOP
            };
        }
        if pt.y >= area.bottom - edge {
            return if left {
                HTBOTTOMLEFT
            } else if right {
                HTBOTTOMRIGHT
            } else {
                HTBOTTOM
            };
        }
        if left {
            return HTLEFT;
        }
        if right {
            return HTRIGHT;
        }
    }
    if pt.y < scale(HEIGHT, dpi) && button(area.right, dpi, resize, pt).is_none() {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

// 同一 UI 线程只有一个鼠标捕获窗口。记录所属 HWND，切换编辑窗时不串用按下状态。
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Pointer {
    hwnd: HWND,
    hot: Option<u32>,
    down: Option<u32>,
}
thread_local! { static POINTER: Cell<Pointer> = Cell::new(Pointer::default()); }

fn pointer(hwnd: HWND, msg: u32, pt: POINT) -> bool {
    let old = POINTER.get();
    let owned = old.hwnd == hwnd;
    let down = if owned { old.down } else { None };
    let dpi = window_dpi(hwnd);
    let leave = matches!(
        msg,
        WM_MOUSELEAVE | WM_CAPTURECHANGED | WM_CANCELMODE | WM_NCDESTROY
    );
    let hot = if leave || pt.y >= scale(HEIGHT, dpi) {
        None
    } else {
        let mut rc = unsafe { mem::zeroed() };
        unsafe { GetClientRect(hwnd, &mut rc) };
        button(rc.right, dpi, resizable(hwnd), pt)
    };
    let press = matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) && hot.is_some();
    let release = msg == WM_LBUTTONUP && down.is_some();
    if !owned && hot.is_none() {
        return false;
    }
    let mut next = Pointer { hwnd, hot, down };
    if press {
        next.down = hot;
    } else if release || matches!(msg, WM_CAPTURECHANGED | WM_CANCELMODE | WM_NCDESTROY) {
        next.down = None;
    }
    if next.hot.is_none() && next.down.is_none() {
        next = Pointer::default();
    }
    POINTER.set(next);
    unsafe {
        if next != old && msg != WM_NCDESTROY {
            InvalidateRect(hwnd, ptr::null(), 0);
            if hot.is_some() && msg == WM_MOUSEMOVE {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
        }
        if press {
            SetCapture(hwnd);
        } else if down.is_some()
            && matches!(msg, WM_LBUTTONUP | WM_CANCELMODE)
            && GetCapture() == hwnd
        {
            ReleaseCapture();
        }
        if release
            && down == hot
            && let Some(mut cmd) = down
        {
            if cmd == SC_MAXIMIZE && IsZoomed(hwnd) != 0 {
                cmd = SC_RESTORE;
            }
            SendMessageW(hwnd, WM_SYSCOMMAND, cmd as usize, 0);
        }
    }
    press || release
}

pub(super) fn message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let point = || POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    };
    unsafe {
        match msg {
            WM_NCCALCSIZE if wp != 0 => {
                if IsZoomed(hwnd) != 0 {
                    let r = &mut (*(lp as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                    let mut info: MONITORINFO = mem::zeroed();
                    info.cbSize = size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(MonitorFromRect(r, MONITOR_DEFAULTTONEAREST), &mut info) != 0
                    {
                        *r = info.rcWork;
                    }
                }
                Some(0)
            }
            WM_NCACTIVATE => Some(DefWindowProcW(hwnd, msg, wp, -1)),
            WM_NCHITTEST => {
                let mut rc = mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let mut pt = point();
                ScreenToClient(hwnd, &mut pt);
                Some(hit(
                    rc,
                    window_dpi(hwnd),
                    resizable(hwnd),
                    IsZoomed(hwnd) != 0,
                    pt,
                ) as LRESULT)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSELEAVE
            | WM_CAPTURECHANGED | WM_CANCELMODE | WM_NCDESTROY => {
                pointer(hwnd, msg, point()).then_some(0)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_buttons_are_distinct_from_drag_and_resize_edges() {
        for dpi in [96, 120, 144, 192] {
            let s = |n| scale(n, dpi);
            let area = RECT {
                left: 0,
                top: 0,
                right: s(524),
                bottom: s(450),
            };
            let pt = |x, y| POINT { x: s(x), y: s(y) };
            assert_eq!(hit(area, dpi, true, false, pt(1, 1)), HTTOPLEFT);
            assert_eq!(hit(area, dpi, true, false, pt(523, 449)), HTBOTTOMRIGHT);
            assert_eq!(hit(area, dpi, true, true, pt(1, 1)), HTCAPTION);
            assert_eq!(hit(area, dpi, false, false, pt(523, 449)), HTCLIENT);
            for resize in [true, false] {
                assert_eq!(hit(area, dpi, resize, false, pt(70, 24)), HTCAPTION);
                assert_eq!(hit(area, dpi, resize, false, pt(70, 52)), HTCLIENT);
                assert_eq!(
                    buttons(area.right, dpi, resize).count(),
                    if resize { 3 } else { 2 }
                );
                for (cmd, r) in buttons(area.right, dpi, resize) {
                    let at = POINT {
                        x: r.left + s(3),
                        y: r.top + s(3),
                    };
                    assert!(resize || cmd != SC_MAXIMIZE);
                    assert_eq!(button(area.right, dpi, resize, at), Some(cmd));
                    assert_eq!(hit(area, dpi, resize, false, at), HTCLIENT);
                }
            }
        }
    }
}
