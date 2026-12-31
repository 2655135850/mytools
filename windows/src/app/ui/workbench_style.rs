use std::{
    ptr,
    time::{Duration, Instant},
};

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BS_SOLID, CreateRoundRectRgn, DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    Ellipse, ExtCreatePen, ExtSelectClipRgn, GRADIENT_FILL_RECT_H, GRADIENT_FILL_RECT_V,
    GRADIENT_RECT, GdiGradientFill, GetStockObject, HDC, HFONT, HOLLOW_BRUSH, IntersectClipRect,
    LOGBRUSH, PS_ENDCAP_ROUND, PS_GEOMETRIC, PS_JOIN_ROUND, PS_SOLID, Polyline, RGN_AND, RestoreDC,
    SaveDC, SelectObject, TRIVERTEX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    KillTimer, LWA_ALPHA, SPI_GETCLIENTAREAANIMATION, SetLayeredWindowAttributes, SetTimer,
    SystemParametersInfoW,
};

use crate::app::theme::{draw_text, fill_round_rect, rgb, scale};

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}
fn width(r: RECT) -> i32 {
    r.right - r.left
}
fn height(r: RECT) -> i32 {
    r.bottom - r.top
}
fn offset(r: RECT, x: i32, y: i32) -> RECT {
    rect(r.left + x, r.top + y, r.right + x, r.bottom + y)
}

pub(crate) const INK: u32 = rgb(35, 35, 55);
pub(crate) const SEARCH: u32 = rgb(246, 244, 250);
pub(crate) const MUTED: u32 = rgb(98, 97, 120);
pub(crate) const QUIET: u32 = rgb(112, 108, 132);
pub(crate) const PAPER: u32 = rgb(255, 255, 255);
pub(crate) const CANVAS: u32 = rgb(250, 249, 253);
pub(crate) const LINE: u32 = rgb(232, 228, 240);
pub(crate) const BORDER: u32 = rgb(222, 216, 234);
pub(crate) const ACCENT: u32 = rgb(97, 76, 197);
pub(crate) const ACCENT_HOVER: u32 = rgb(82, 61, 179);
pub(crate) const ACCENT_INK: u32 = rgb(80, 61, 165);
pub(crate) const SELECTED: u32 = rgb(233, 227, 253);
pub(crate) const HOVER: u32 = rgb(240, 235, 250);
pub(crate) const PRESSED: u32 = rgb(226, 218, 247);
pub(crate) const HERO_A: u32 = rgb(245, 241, 255);
pub(crate) const HERO_B: u32 = rgb(232, 224, 253);
pub(crate) const GREEN: u32 = rgb(43, 114, 87);
pub(crate) const GREEN_BG: u32 = rgb(229, 243, 235);

pub(crate) fn blend_color(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift| {
        let from = ((a >> shift) & 255u32) as f32;
        let to = ((b >> shift) & 255u32) as f32;
        ((from + (to - from) * t).round() as u32) << shift
    };
    channel(0) | channel(8) | channel(16)
}

pub(crate) fn gradient(dc: HDC, rc: RECT, radius: i32, from: u32, to: u32, vertical: bool) {
    let vertex = |x, y, color: u32| TRIVERTEX {
        x,
        y,
        Red: ((color & 255) as u16) << 8,
        Green: (((color >> 8) & 255) as u16) << 8,
        Blue: (((color >> 16) & 255) as u16) << 8,
        Alpha: 0,
    };
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        let region = CreateRoundRectRgn(
            rc.left,
            rc.top,
            rc.right + 1,
            rc.bottom + 1,
            radius * 2,
            radius * 2,
        );
        if !region.is_null() {
            ExtSelectClipRgn(dc, region, RGN_AND);
            DeleteObject(region);
            let corners = [
                vertex(rc.left, rc.top, from),
                vertex(rc.right, rc.bottom, to),
            ];
            let mesh = GRADIENT_RECT {
                UpperLeft: 0,
                LowerRight: 1,
            };
            GdiGradientFill(
                dc,
                corners.as_ptr(),
                2,
                (&mesh as *const GRADIENT_RECT).cast(),
                1,
                if vertical {
                    GRADIENT_FILL_RECT_V
                } else {
                    GRADIENT_FILL_RECT_H
                },
            );
        }
        RestoreDC(dc, saved);
    }
}

pub(crate) fn inset(r: RECT, by: i32) -> RECT {
    rect(r.left + by, r.top + by, r.right - by, r.bottom - by)
}

pub(crate) fn draw_focus_outline(dc: HDC, rc: RECT, dpi: u32, color: u32) {
    let outline = inset(rc, -scale(2, dpi));
    unsafe {
        let pen = ExtCreatePen(
            (PS_GEOMETRIC | PS_SOLID) as u32,
            scale(2, dpi) as u32,
            &LOGBRUSH {
                lbStyle: BS_SOLID,
                lbColor: color,
                lbHatch: 0,
            },
            0,
            ptr::null(),
        );
        if !pen.is_null() {
            let prev = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
            let old = SelectObject(dc, pen);
            let corner = scale(16, dpi);
            windows_sys::Win32::Graphics::Gdi::RoundRect(
                dc,
                outline.left,
                outline.top,
                outline.right,
                outline.bottom,
                corner,
                corner,
            );
            SelectObject(dc, old);
            SelectObject(dc, prev);
            DeleteObject(pen);
        }
    }
}

fn icon_spec(id: &str) -> (u32, u32, Glyph) {
    match id {
        "screenshot" => (rgb(113, 152, 252), rgb(66, 106, 214), Glyph::Capture),
        "mouse_actions" => (rgb(239, 169, 115), rgb(193, 103, 56), Glyph::Mouse),
        "ai" => (rgb(172, 146, 248), rgb(117, 79, 200), Glyph::Sparkle),
        "clipboard_history" => (rgb(242, 137, 173), rgb(191, 70, 109), Glyph::Clipboard),
        "file_search" => (rgb(101, 189, 228), rgb(44, 119, 174), Glyph::Folder),
        "memory_cleaner" => (rgb(105, 192, 175), rgb(41, 129, 118), Glyph::Memory),
        "todo" => (rgb(134, 195, 130), rgb(57, 132, 86), Glyph::Todo),
        "lan_transfer" => (rgb(146, 156, 243), rgb(89, 98, 199), Glyph::Network),
        _ => (rgb(164, 154, 247), rgb(105, 83, 199), Glyph::Grid),
    }
}

pub(crate) fn tool_tile(dc: HDC, id: &str, rc: RECT, enabled: bool) {
    let (hi, lo, glyph) = icon_spec(id);
    let tone = |color| {
        if enabled {
            color
        } else {
            blend_color(color, rgb(125, 120, 144), 0.71)
        }
    };
    symbol_tile(dc, rc, glyph, tone(hi), tone(lo));
}

pub(crate) fn symbol_tile(dc: HDC, rc: RECT, glyph: Glyph, hi: u32, lo: u32) {
    let radius = (width(rc) * 27 / 100).max(2);
    let shadow = offset(rc, 0, (width(rc) / 16).max(1));
    fill_round_rect(dc, shadow, radius, blend_color(lo, CANVAS, 0.79), None);
    gradient(dc, rc, radius, hi, lo, true);
    draw_glyph(dc, glyph, inset(rc, width(rc) / 6), PAPER);
}

pub(crate) fn clip(dc: HDC, rc: RECT, draw: impl FnOnce()) {
    unsafe {
        let saved = SaveDC(dc);
        if saved != 0 {
            IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
            draw();
            RestoreDC(dc, saved);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Glyph {
    Grid,
    Capture,
    Mouse,
    Sparkle,
    Clipboard,
    Folder,
    Memory,
    Todo,
    Network,
    Search,
    Gear,
    Back,
    Pin,
    Text,
    Download,
}

pub(crate) fn draw_glyph(dc: HDC, glyph: Glyph, rc: RECT, color: u32) {
    use windows_sys::Win32::Foundation::POINT;

    let at = |x, y| POINT {
        x: rc.left + width(rc) * x / 24,
        y: rc.top + height(rc) * y / 24,
    };
    unsafe {
        let pen = ExtCreatePen(
            (PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND) as u32,
            ((width(rc) + 9) / 13).max(1) as u32,
            &LOGBRUSH {
                lbStyle: BS_SOLID,
                lbColor: color,
                lbHatch: 0,
            },
            0,
            ptr::null(),
        );
        if pen.is_null() {
            return;
        }
        let prev_pen = SelectObject(dc, pen);
        let prev_brush = SelectObject(dc, GetStockObject(HOLLOW_BRUSH));
        let line = |path: &[(i32, i32)]| {
            let points: Vec<_> = path.iter().map(|&(x, y)| at(x, y)).collect();
            Polyline(dc, points.as_ptr(), points.len() as i32);
        };
        let ellipse = |x, y, w, h| {
            let a = at(x, y);
            let b = at(x + w, y + h);
            Ellipse(dc, a.x, a.y, b.x, b.y);
        };
        let box_outline = |x, y, w, h| {
            line(&[
                (x + 1, y),
                (x + w - 1, y),
                (x + w, y + 1),
                (x + w, y + h - 1),
                (x + w - 1, y + h),
                (x + 1, y + h),
                (x, y + h - 1),
                (x, y + 1),
                (x + 1, y),
            ])
        };
        match glyph {
            Glyph::Grid => {
                for (x, y) in [(4, 4), (14, 4), (4, 14), (14, 14)] {
                    box_outline(x, y, 6, 6);
                }
            }
            Glyph::Capture => {
                line(&[(3, 8), (3, 4), (8, 4)]);
                line(&[(16, 4), (21, 4), (21, 8)]);
                line(&[(3, 16), (3, 20), (8, 20)]);
                line(&[(16, 20), (21, 20), (21, 16)]);
                ellipse(8, 8, 9, 9);
            }
            Glyph::Mouse => {
                line(&[
                    (12, 3),
                    (8, 4),
                    (6, 7),
                    (6, 16),
                    (8, 20),
                    (12, 21),
                    (16, 20),
                    (18, 16),
                    (18, 7),
                    (16, 4),
                    (12, 3),
                ]);
                line(&[(12, 6), (12, 11)]);
            }
            Glyph::Sparkle => {
                line(&[
                    (10, 3),
                    (12, 9),
                    (18, 11),
                    (12, 13),
                    (10, 19),
                    (8, 13),
                    (2, 11),
                    (8, 9),
                    (10, 3),
                ]);
                line(&[(19, 3), (19, 8)]);
                line(&[(16, 5), (22, 5)]);
                line(&[(19, 15), (19, 21)]);
                line(&[(16, 18), (22, 18)]);
            }
            Glyph::Clipboard => {
                line(&[
                    (8, 5),
                    (5, 5),
                    (4, 6),
                    (4, 20),
                    (5, 21),
                    (19, 21),
                    (20, 20),
                    (20, 6),
                    (19, 5),
                    (16, 5),
                ]);
                box_outline(8, 3, 8, 4);
                line(&[(8, 11), (16, 11)]);
                line(&[(8, 16), (14, 16)]);
            }
            Glyph::Folder => {
                line(&[
                    (21, 8),
                    (12, 8),
                    (10, 5),
                    (4, 5),
                    (3, 6),
                    (3, 19),
                    (4, 20),
                    (20, 20),
                    (21, 19),
                    (21, 8),
                ]);
                ellipse(10, 10, 6, 6);
                line(&[(15, 15), (18, 17)]);
            }
            Glyph::Memory => {
                box_outline(6, 6, 12, 12);
                for p in [8, 12, 16] {
                    line(&[(p, 3), (p, 6)]);
                    line(&[(p, 18), (p, 21)]);
                    line(&[(3, p), (6, p)]);
                    line(&[(18, p), (21, p)]);
                }
                box_outline(10, 10, 4, 4);
            }
            Glyph::Todo => {
                box_outline(4, 4, 16, 16);
                line(&[(8, 12), (11, 15), (17, 9)]);
            }
            Glyph::Network => {
                ellipse(9, 3, 6, 6);
                ellipse(3, 15, 6, 6);
                ellipse(15, 15, 6, 6);
                line(&[(12, 9), (12, 12), (6, 12), (6, 15)]);
                line(&[(12, 12), (18, 12), (18, 15)]);
            }
            Glyph::Search => {
                ellipse(3, 3, 13, 13);
                line(&[(14, 14), (21, 21)]);
            }
            Glyph::Gear => {
                ellipse(4, 4, 16, 16);
                ellipse(9, 9, 6, 6);
                for (x1, y1, x2, y2) in [
                    (12, 1, 12, 4),
                    (12, 20, 12, 23),
                    (1, 12, 4, 12),
                    (20, 12, 23, 12),
                ] {
                    line(&[(x1, y1), (x2, y2)]);
                }
            }
            Glyph::Back => line(&[(14, 5), (7, 12), (14, 19)]),
            Glyph::Pin => {
                line(&[
                    (8, 4),
                    (16, 4),
                    (15, 10),
                    (18, 13),
                    (18, 15),
                    (6, 15),
                    (6, 13),
                    (9, 10),
                    (8, 4),
                ]);
                line(&[(12, 15), (12, 21)]);
            }
            Glyph::Text => {
                line(&[(4, 7), (4, 4), (20, 4), (20, 7)]);
                line(&[(12, 4), (12, 20)]);
                line(&[(8, 20), (16, 20)]);
            }
            Glyph::Download => {
                line(&[(12, 3), (12, 14), (8, 10)]);
                line(&[(12, 14), (16, 10)]);
                line(&[(5, 14), (5, 20), (19, 20), (19, 14)]);
            }
        }
        SelectObject(dc, prev_pen);
        SelectObject(dc, prev_brush);
        DeleteObject(pen);
    }
}

pub(crate) fn tile_rect(x: i32, y: i32, size: i32) -> RECT {
    rect(x, y, x + size, y + size)
}

pub(crate) fn search_well(dc: HDC, r: RECT, dpi: u32, font: HFONT) {
    let s = |v| scale(v, dpi);
    fill_round_rect(dc, r, s(9), SEARCH, Some(BORDER));
    draw_glyph(
        dc,
        Glyph::Search,
        tile_rect(r.left + s(10), (r.top + r.bottom - s(16)) / 2, s(16)),
        QUIET,
    );
    draw_text(
        dc,
        "搜索",
        rect(r.left + s(32), r.top, r.left + s(59), r.bottom),
        font,
        MUTED,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
}

pub(crate) fn row_feedback(dc: HDC, r: RECT, dpi: u32, amount: f32, pressed: bool) {
    if amount > 0.0 || pressed {
        let color = if pressed {
            PRESSED
        } else {
            blend_color(PAPER, SELECTED, amount)
        };
        fill_round_rect(dc, r, scale(8, dpi), color, None);
    }
}

pub(crate) fn animations_enabled() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        ) != 0
            && enabled != 0
    }
}

pub(crate) const FADE_TIMER: usize = 7246;

#[derive(Default)]
pub(crate) struct Fade {
    segment: Option<(Instant, f32)>,
    closing: bool,
}

impl Fade {
    fn opacity(&self, now: Instant) -> f32 {
        let Some((start, from)) = self.segment else {
            return if self.closing { 0.0 } else { 255.0 };
        };
        let t = progress(
            start,
            now,
            Duration::from_millis(if self.closing { 105 } else { 145 }),
        );
        let target = if self.closing { 0.0 } else { 255.0 };
        from + (target - from) * t
    }

    pub(crate) fn begin(&mut self, hwnd: HWND, closing: bool) -> bool {
        let now = Instant::now();
        let from = self
            .segment
            .map_or(if closing { 255.0 } else { 120.0 }, |_| self.opacity(now));
        self.closing = closing;
        unsafe {
            if animations_enabled() && SetTimer(hwnd, FADE_TIMER, 15, None) != 0 {
                self.segment = Some((now, from));
                SetLayeredWindowAttributes(hwnd, 0, from.round() as u8, LWA_ALPHA);
                true
            } else {
                self.segment = None;
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
                false
            }
        }
    }

    pub(crate) fn closing(&self) -> bool {
        self.closing
    }

    pub(crate) fn tick(&mut self, hwnd: HWND) -> bool {
        if self.segment.is_none() {
            return false;
        }
        let opacity = self.opacity(Instant::now()).round() as u8;
        unsafe {
            SetLayeredWindowAttributes(hwnd, 0, opacity, LWA_ALPHA);
        }
        if opacity == if self.closing { 0 } else { 255 } {
            self.segment = None;
            unsafe {
                KillTimer(hwnd, FADE_TIMER);
            }
            return self.closing;
        }
        false
    }
}

fn progress(start: Instant, now: Instant, duration: Duration) -> f32 {
    let t = (now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32()).min(1.0);
    1.0 - (1.0 - t).powi(3)
}

const SELECTION_TIME: Duration = Duration::from_millis(125);
pub(crate) const SELECTION_TIMER: usize = 7247;

#[derive(Default)]
pub(crate) struct SelectionFeedback {
    from: Vec<(usize, f32)>,
    to: Option<usize>,
    start: Option<Instant>,
}

impl SelectionFeedback {
    pub(crate) fn change(&mut self, from: Option<usize>, to: Option<usize>) {
        if from == to {
            return;
        }
        if !animations_enabled() {
            *self = Self::default();
            return;
        }
        self.retarget(from, to, Instant::now());
    }

    fn retarget(&mut self, from: Option<usize>, to: Option<usize>, now: Instant) {
        let mut weights: Vec<_> = self.from.iter().map(|&(idx, _)| idx).collect();
        weights.extend(from);
        weights.sort_unstable();
        weights.dedup();
        self.from = weights
            .into_iter()
            .filter_map(|idx| {
                let weight = self.weight(idx, from, now);
                (weight > 0.005).then_some((idx, weight))
            })
            .collect();
        self.to = to;
        self.start = Some(now);
    }

    pub(crate) fn weight(&self, idx: usize, selected: Option<usize>, now: Instant) -> f32 {
        let Some(start) = self.start else {
            return if selected == Some(idx) { 1.0 } else { 0.0 };
        };
        let t = progress(start, now, SELECTION_TIME);
        let from = self
            .from
            .iter()
            .find(|&&(i, _)| i == idx)
            .map_or(0.0, |&(_, w)| w);
        let to = if self.to == Some(idx) { 1.0 } else { 0.0 };
        from + (to - from) * t
    }

    pub(crate) fn update(&self, hwnd: HWND) {
        if self.start.is_some() {
            unsafe {
                SetTimer(hwnd, SELECTION_TIMER, 15, None);
            }
        }
    }

    pub(crate) fn tick(&mut self, hwnd: HWND) {
        if self
            .start
            .is_none_or(|start| start.elapsed() >= SELECTION_TIME)
        {
            *self = Self::default();
            unsafe {
                KillTimer(hwnd, SELECTION_TIMER);
            }
        }
    }
}

#[test]
fn rapid_selection_changes_continue_from_the_current_frame() {
    let mut effect = SelectionFeedback::default();
    let now = Instant::now();
    effect.retarget(Some(0), Some(1), now);
    let mid = now + Duration::from_millis(45);
    let a = effect.weight(0, Some(1), mid);
    let b = effect.weight(1, Some(1), mid);
    effect.retarget(Some(1), Some(2), mid);
    assert_eq!(effect.weight(0, Some(2), mid), a);
    assert_eq!(effect.weight(1, Some(2), mid), b);
    assert_eq!(effect.weight(2, Some(2), mid), 0.0);
    assert_eq!(effect.weight(2, Some(2), mid + SELECTION_TIME), 1.0);
}
