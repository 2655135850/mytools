//! 台前调度（Stage Manager）悬浮卡片、角标与底部胶囊标签的配色和图标光栅化。
use super::glass::{Canvas, OffscreenDib, Rgba};
use crate::app::theme::*;
use std::{cell::RefCell, ptr};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub(super) struct Palette {
    pub top: u32,
    pub bottom: u32,
    pub card_fill: Rgba,
    pub card_rim: Rgba,
    pub card_rim_hot: Rgba,
    pub badge_fill: Rgba,
    pub badge_rim: Rgba,
    pub pill_fill: Rgba,
    pub pill_fill_hot: Rgba,
    pub pill_rim: Rgba,
    pub ink: Rgba,
    pub muted: Rgba,
    pub scroll: Rgba,
    pub shadow_alpha: u8,
}

impl Palette {
    pub fn new(light: bool) -> Self {
        if light {
            Self {
                top: BG_WINDOW,
                bottom: rgb(225, 230, 238),
                card_fill: Rgba::new(255, 255, 255, 214),
                card_rim: Rgba::new(15, 23, 42, 30),
                card_rim_hot: Rgba::new(37, 99, 235, 168),
                badge_fill: Rgba::new(255, 255, 255, 238),
                badge_rim: Rgba::new(15, 23, 42, 28),
                pill_fill: Rgba::new(250, 251, 254, 228),
                pill_fill_hot: Rgba::new(255, 255, 255, 246),
                pill_rim: Rgba::new(15, 23, 42, 26),
                ink: Rgba::new(20, 23, 31, 248),
                muted: Rgba::new(82, 90, 104, 230),
                scroll: Rgba::new(100, 116, 139, 135),
                shadow_alpha: 48,
            }
        } else {
            Self {
                top: rgb(36, 38, 44),
                bottom: rgb(22, 23, 28),
                card_fill: Rgba::new(28, 31, 40, 196),
                card_rim: Rgba::new(255, 255, 255, 40),
                card_rim_hot: Rgba::new(148, 194, 255, 176),
                badge_fill: Rgba::new(34, 37, 46, 232),
                badge_rim: Rgba::new(255, 255, 255, 52),
                pill_fill: Rgba::new(22, 24, 31, 212),
                pill_fill_hot: Rgba::new(34, 38, 48, 236),
                pill_rim: Rgba::new(255, 255, 255, 36),
                ink: Rgba::new(246, 248, 252, 248),
                muted: Rgba::new(186, 193, 206, 228),
                scroll: Rgba::new(200, 208, 224, 120),
                shadow_alpha: 78,
            }
        }
    }

    /// 绘制悬浮缩略图卡片衬底与柔和投影，悬停时平滑提亮高光描边并加深景深。
    pub fn draw_card_stage(&self, canvas: &mut Canvas<'_>, bounds: RECT, emphasis: f32, dpi: u32) {
        let px = |n| scale(n, dpi) as f32;
        let e = emphasis.clamp(0.0, 1.0);
        let radius = px(9);
        let shadow = Rgba::new(
            0,
            0,
            0,
            (self.shadow_alpha as f32 * (1.0 + 0.35 * e)).round().min(125.0) as u8,
        );
        canvas.shadow_round_rect(bounds, radius, px(8) + px(3) * e, px(2) + e, shadow);
        let rim = lerp_rgba(self.card_rim, self.card_rim_hot, e);
        canvas.fill_round_rect(bounds, radius, self.card_fill, Some((1.0, rim)));
    }

    /// 绘制叠在卡片左下角的应用图标圆角方标。
    pub fn draw_icon_badge(&self, canvas: &mut Canvas<'_>, bounds: RECT, emphasis: f32, dpi: u32) {
        let px = |n| scale(n, dpi) as f32;
        let radius = px(7);
        canvas.shadow_round_rect(
            bounds,
            radius,
            px(5),
            px(1),
            Rgba::new(0, 0, 0, (self.shadow_alpha / 2).max(28)),
        );
        let rim = lerp_rgba(self.badge_rim, self.card_rim_hot, emphasis * 0.6);
        canvas.fill_round_rect(bounds, radius, self.badge_fill, Some((1.0, rim)));
    }

    /// 绘制悬浮胶囊底板（用于卡片底部标题、页码及状态提示）。
    pub fn draw_pill(&self, canvas: &mut Canvas<'_>, bounds: RECT, emphasis: f32, dpi: u32) {
        let h = (bounds.bottom - bounds.top).max(2) as f32;
        let radius = 0.5 * h;
        let px = |n| scale(n, dpi) as f32;
        canvas.shadow_round_rect(
            bounds,
            radius,
            px(4),
            px(1),
            Rgba::new(0, 0, 0, (self.shadow_alpha / 2).max(24)),
        );
        let fill = lerp_rgba(self.pill_fill, self.pill_fill_hot, emphasis);
        let rim = lerp_rgba(self.pill_rim, self.card_rim_hot, emphasis * 0.5);
        canvas.fill_round_rect(bounds, radius, fill, Some((1.0, rim)));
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

fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgba::new(ch(a.r, b.r), ch(a.g, b.g), ch(a.b, b.b), ch(a.a, b.a))
}

#[derive(Default)]
struct IconCache {
    small: Option<(i32, Vec<u32>)>,
    large: Option<(i32, Vec<u32>)>,
}

pub(super) struct Icon {
    raw: HICON,
    cache: RefCell<IconCache>,
}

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
                raw = GetClassLongPtrW(h, GCLP_HICONSM);
            }
            if raw == 0 {
                raw = GetClassLongPtrW(h, GCLP_HICON);
            }
            Self {
                raw: if raw == 0 {
                    ptr::null_mut()
                } else {
                    CopyIcon(raw as HICON)
                },
                cache: RefCell::new(IconCache::default()),
            }
        }
    }

    pub fn draw(&self, canvas: &mut Canvas<'_>, x: i32, y: i32, size: i32, large_slot: bool) {
        if size <= 0 {
            return;
        }
        let mut cache = self.cache.borrow_mut();
        let slot = if large_slot {
            &mut cache.large
        } else {
            &mut cache.small
        };
        if slot.as_ref().is_none_or(|(s, _)| *s != size) {
            *slot = Some((size, rasterize_icon(self.raw, size)));
        }
        if let Some((_, pixels)) = slot.as_ref() {
            canvas.draw_icon(x, y, size, pixels);
        }
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe {
                DestroyIcon(self.raw);
            }
        }
    }
}

/// 在黑底与白底并排的 32 位 DIB 上各绘制一次图标，精确反解任意 Win32 图标的预乘 ARGB 像素。
fn rasterize_icon(raw: HICON, size: i32) -> Vec<u32> {
    let n = size.max(1);
    let Some(mut dib) = OffscreenDib::new(n * 2, n) else {
        return Vec::new();
    };
    let stride = (n * 2) as usize;
    {
        let buf = dib.pixels();
        for y in 0..n as usize {
            let row = &mut buf[y * stride..y * stride + stride];
            row[..n as usize].fill(0);
            row[n as usize..].fill(0x00ff_ffff);
        }
    }
    unsafe {
        let icon = if raw.is_null() {
            LoadIconW(ptr::null_mut(), IDI_APPLICATION)
        } else {
            raw
        };
        DrawIconEx(dib.dc, 0, 0, icon, n, n, 0, ptr::null_mut(), DI_NORMAL);
        DrawIconEx(dib.dc, n, 0, icon, n, n, 0, ptr::null_mut(), DI_NORMAL);
        GdiFlush();
    }
    let src = dib.pixels();
    let mut out = Vec::with_capacity((n as usize) * (n as usize));
    for y in 0..n as usize {
        for x in 0..n as usize {
            let pb = src[y * stride + x];
            let pw = src[y * stride + n as usize + x];
            let (bb, gb, rb) = (pb & 0xff, (pb >> 8) & 0xff, (pb >> 16) & 0xff);
            let (bw, gw, rw) = (pw & 0xff, (pw >> 8) & 0xff, (pw >> 16) & 0xff);
            let ar = (255 - (rw as i32 - rb as i32)).clamp(0, 255) as u32;
            let ag = (255 - (gw as i32 - gb as i32)).clamp(0, 255) as u32;
            let ab = (255 - (bw as i32 - bb as i32)).clamp(0, 255) as u32;
            let a = (ar + ag + ab + 1) / 3;
            if a == 0 {
                out.push(0);
            } else {
                out.push((a << 24) | (rb.min(a) << 16) | (gb.min(a) << 8) | bb.min(a));
            }
        }
    }
    out
}

/// 使用内存 DC 测量单行文本像素宽度，不依赖窗口 HDC。
pub(super) fn text_width(text: &str, font: HFONT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    unsafe {
        let dc = CreateCompatibleDC(ptr::null_mut());
        if dc.is_null() {
            return 0;
        }
        let w = measure_text_width(dc, text, font);
        DeleteDC(dc);
        w
    }
}
