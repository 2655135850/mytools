//! 侧栏与卡片配色，主窗口四周保留原生桌面。
use crate::app::theme::*;
use std::ptr;
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub(super) struct Palette {
    pub light: bool,
    pub top: u32,
    pub bottom: u32,
    pub paper: u32,
    pub ink: u32,
    pub muted: u32,
    pub edge: u32,
    pub hover: u32,
    pub shadow: u32,
    pub scroll: u32,
}
impl Palette {
    pub fn new(light: bool) -> Self {
        if light {
            Self {
                light,
                top: BG_WINDOW,
                bottom: rgb(227, 231, 238),
                paper: BG_SURFACE,
                ink: TEXT_PRIMARY,
                muted: TEXT_SECONDARY,
                edge: BORDER_LIGHT,
                hover: rgb(93, 114, 149),
                shadow: rgb(94, 109, 132),
                scroll: SCROLLBAR_THUMB,
            }
        } else {
            Self {
                light,
                top: rgb(43, 44, 49),
                bottom: rgb(25, 26, 30),
                paper: rgb(55, 56, 62),
                ink: rgb(245, 245, 247),
                muted: rgb(187, 189, 197),
                edge: rgb(78, 80, 87),
                hover: rgb(208, 216, 232),
                shadow: rgb(2, 3, 6),
                scroll: rgb(94, 96, 108),
            }
        }
    }
    pub fn background(&self, dc: HDC, r: RECT) {
        let vertex = |x, y, c: u32| TRIVERTEX {
            x,
            y,
            Red: ((c & 255) << 8) as u16,
            Green: (c & 0xff00) as u16,
            Blue: ((c >> 8) & 0xff00) as u16,
            Alpha: 0,
        };
        let vertices = [
            vertex(r.left, r.top, self.top),
            vertex(r.right, r.bottom, self.bottom),
        ];
        let mesh = GRADIENT_RECT {
            UpperLeft: 0,
            LowerRight: 1,
        };
        unsafe {
            if GdiGradientFill(
                dc,
                vertices.as_ptr(),
                2,
                ptr::from_ref(&mesh).cast(),
                1,
                GRADIENT_FILL_RECT_V,
            ) == 0
            {
                fill_rect(dc, r, self.top);
            }
        }
    }
    pub fn preview(&self, dc: HDC, bounds: RECT, tone: Option<f32>, emphasis: f32, dpi: u32) {
        let px = |n| scale(n, dpi);
        let Some(tone) = tone else {
            // 玻璃上的卡片仅留细描边，避免不透明的阴影色块切断背景。
            let rim = if self.light {
                rgb(250, 252, 255)
            } else {
                rgb(103, 116, 132)
            };
            fill_round_rect(
                dc,
                bounds,
                px(10),
                self.paper,
                Some(mix(rim, self.hover, emphasis)),
            );
            return;
        };
        let bg = mix(self.top, self.bottom, tone);
        // 阴影跟随预览的真实宽高比，竖屏预览不会多出两侧大块实色边框。
        for (spread, depth) in [(5, 0.04), (3, 0.08), (1, 0.15)] {
            let mut r = expand(bounds, px(spread));
            r.top += px(2);
            r.bottom += px(2);
            fill_round_rect(
                dc,
                r,
                px(10 + spread),
                mix(bg, self.shadow, depth + 0.04 * emphasis),
                None,
            );
        }
        let edge = mix(self.edge, self.hover, emphasis);
        fill_round_rect(dc, bounds, px(10), self.paper, Some(edge));
    }
}
pub(super) fn expand(r: RECT, n: i32) -> RECT {
    RECT {
        left: r.left - n,
        right: r.right + n,
        top: r.top - n,
        bottom: r.bottom + n,
    }
}
fn mix(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift: u32| {
        let from = ((a >> shift) & 255) as f32;
        let to = ((b >> shift) & 255) as f32;
        (from + (to - from) * t.clamp(0., 1.)).round() as u8
    };
    rgb(channel(0), channel(8), channel(16))
}

pub(super) struct Icon(HICON);
impl Icon {
    pub fn load(h: HWND) -> Self {
        // 优先取每个窗口自己的图标。对跨进程请求设置上限，副本随卡片释放。
        unsafe {
            let mut raw = 0;
            SendMessageTimeoutW(
                h,
                WM_GETICON,
                ICON_SMALL2 as _,
                0,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                12,
                &mut raw,
            );
            if raw == 0 {
                raw = GetClassLongPtrW(h, GCLP_HICONSM)
            }
            if raw == 0 {
                raw = GetClassLongPtrW(h, GCLP_HICON)
            }
            Self(if raw == 0 {
                ptr::null_mut()
            } else {
                CopyIcon(raw as HICON)
            })
        }
    }
    pub fn draw(&self, dc: HDC, x: i32, y: i32, size: i32) {
        unsafe {
            let icon = if self.0.is_null() {
                LoadIconW(ptr::null_mut(), IDI_APPLICATION)
            } else {
                self.0
            };
            DrawIconEx(dc, x, y, icon, size, size, 0, ptr::null_mut(), DI_NORMAL);
        }
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                DestroyIcon(self.0);
            }
        }
    }
}
