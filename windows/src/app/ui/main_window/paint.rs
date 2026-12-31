use super::*;

use crate::app::theme::{
    draw_circle, draw_line, draw_text, fill_rect, fill_round_rect, measure_text_width, rgb,
};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_OVER, BLENDFUNCTION, BS_SOLID, BitBlt, CreateRoundRectRgn, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, Ellipse, ExtCreatePen, ExtSelectClipRgn,
    GRADIENT_FILL_RECT_H, GRADIENT_FILL_RECT_V, GRADIENT_RECT, GdiAlphaBlend, GdiGradientFill,
    GetDC, GetStockObject, HFONT, HOLLOW_BRUSH, IntersectClipRect, LOGBRUSH, PS_ENDCAP_ROUND,
    PS_GEOMETRIC, PS_JOIN_ROUND, PS_SOLID, Polyline, RGN_AND, ReleaseDC, RestoreDC, SRCCOPY,
    SaveDC, SelectObject, TRIVERTEX,
};

pub(super) const INK: u32 = rgb(35, 35, 55);
pub(super) const SEARCH: u32 = rgb(246, 244, 250);
const MUTED: u32 = rgb(98, 97, 120);
const QUIET: u32 = rgb(112, 108, 132);
const PAPER: u32 = rgb(255, 255, 255);
const CANVAS: u32 = rgb(250, 249, 253);
const SIDEBAR: u32 = rgb(243, 240, 248);
const LINE: u32 = rgb(232, 228, 240);
const BORDER: u32 = rgb(222, 216, 234);
const ACCENT: u32 = rgb(97, 76, 197);
const ACCENT_HOVER: u32 = rgb(82, 61, 179);
const ACCENT_INK: u32 = rgb(80, 61, 165);
const SELECTED: u32 = rgb(233, 227, 253);
const HOVER: u32 = rgb(240, 235, 250);
const PRESSED: u32 = rgb(226, 218, 247);
const HERO_A: u32 = rgb(245, 241, 255);
const HERO_B: u32 = rgb(232, 224, 253);
const GREEN: u32 = rgb(43, 114, 87);
const GREEN_BG: u32 = rgb(229, 243, 235);
const FLAGS: u32 = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;

pub(super) struct DisplayFont(HFONT);

impl DisplayFont {
    pub(super) fn new(dpi: u32) -> Self {
        Self(crate::app::theme::create_ui_font(scale(30, dpi), 700))
    }
}

impl Drop for DisplayFont {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}

pub(super) struct Buffers {
    frame: DoubleBuffer,
    pane: DoubleBuffer,
    incoming: DoubleBuffer,
    key: (i32, i32, i32, i32),
}

impl Buffers {
    fn new(dc: HDC, l: Layout, key: (i32, i32, i32, i32)) -> Option<Self> {
        Some(Self {
            frame: DoubleBuffer::new(dc, l.w, l.h)?,
            pane: DoubleBuffer::new(dc, l.pane_width(), l.pane_height())?,
            incoming: DoubleBuffer::new(dc, l.pane_width(), l.pane_height())?,
            key,
        })
    }
}

fn blend_color(a: u32, b: u32, t: f32) -> u32 {
    let channel = |shift| {
        let from = ((a >> shift) & 255u32) as f32;
        let to = ((b >> shift) & 255u32) as f32;
        ((from + (to - from) * t).round() as u32) << shift
    };
    channel(0) | channel(8) | channel(16)
}

fn clip(dc: HDC, rc: RECT, draw: impl FnOnce()) {
    unsafe {
        let saved = SaveDC(dc);
        if saved != 0 {
            IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
            draw();
            RestoreDC(dc, saved);
        }
    }
}

fn gradient(dc: HDC, rc: RECT, radius: i32, from: u32, to: u32, vertical: bool) {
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

fn inset(r: RECT, by: i32) -> RECT {
    rect(r.left + by, r.top + by, r.right - by, r.bottom - by)
}

pub(in crate::app::ui) fn draw_focus_outline(dc: HDC, rc: RECT, dpi: u32, color: u32) {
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

fn layer(dst: HDC, src: HDC, w: i32, h: i32, x: i32, opacity: u8) {
    unsafe {
        if opacity == 255 {
            BitBlt(dst, x, 0, w, h, src, 0, 0, SRCCOPY);
        } else if opacity != 0 {
            GdiAlphaBlend(
                dst,
                x,
                0,
                w,
                h,
                src,
                0,
                0,
                w,
                h,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: opacity,
                    AlphaFormat: 0,
                },
            );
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

pub(in crate::app::ui) fn tool_tile(dc: HDC, id: &str, rc: RECT, enabled: bool) {
    let (hi, lo, glyph) = icon_spec(id);
    let tone = |color| {
        if enabled {
            color
        } else {
            blend_color(color, rgb(125, 120, 144), 0.71)
        }
    };
    let radius = (width(rc) * 27 / 100).max(2);
    let shadow = offset(rc, 0, (width(rc) / 16).max(1));
    fill_round_rect(
        dc,
        shadow,
        radius,
        blend_color(tone(lo), CANVAS, 0.79),
        None,
    );
    gradient(dc, rc, radius, tone(hi), tone(lo), true);
    draw_glyph(dc, glyph, inset(rc, width(rc) / 6), PAPER);
}

#[derive(Clone, Copy)]
enum Glyph {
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
    Arrow,
    Back,
}

fn draw_glyph(dc: HDC, glyph: Glyph, rc: RECT, color: u32) {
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
            Glyph::Arrow => line(&[(9, 5), (16, 12), (9, 19)]),
            Glyph::Back => line(&[(14, 5), (7, 12), (14, 19)]),
        }
        SelectObject(dc, prev_pen);
        SelectObject(dc, prev_brush);
        DeleteObject(pen);
    }
}

fn tile_rect(x: i32, y: i32, size: i32) -> RECT {
    rect(x, y, x + size, y + size)
}

impl MainWindowState {
    pub(super) fn paint(&mut self, dc: HDC, now: Instant) {
        let l = self.layout();
        let key = (l.w, l.h, l.pane_width(), l.pane_height());
        let Some(buffers) = self
            .buffers
            .take()
            .filter(|b| b.key == key)
            .or_else(|| Buffers::new(dc, l, key))
        else {
            self.paint_chrome(dc, l, now);
            return;
        };
        self.paint_chrome(buffers.frame.hdc, l, now);
        self.paint_composite(buffers.pane.hdc, buffers.incoming.hdc, l, now);
        let vp = l.pane();
        if width(vp) > 0 && height(vp) > 0 {
            unsafe {
                BitBlt(
                    buffers.frame.hdc,
                    vp.left,
                    vp.top,
                    width(vp),
                    height(vp),
                    buffers.pane.hdc,
                    0,
                    0,
                    SRCCOPY,
                );
            }
        }
        unsafe {
            BitBlt(dc, 0, 0, l.w, l.h, buffers.frame.hdc, 0, 0, SRCCOPY);
        }
        self.buffers = Some(buffers);
    }

    pub(super) fn capture_pane(&self, l: Layout, now: Instant) -> Option<DoubleBuffer> {
        if l.pane_width() <= 0 || l.pane_height() <= 0 {
            return None;
        }
        let dc = unsafe { GetDC(self.hwnd) };
        if dc.is_null() {
            return None;
        }
        let snapshot = DoubleBuffer::new(dc, l.pane_width(), l.pane_height());
        unsafe { ReleaseDC(self.hwnd, dc) };
        if let Some(ref snapshot) = snapshot {
            if let Some(buffers) = &self.buffers {
                self.paint_composite(snapshot.hdc, buffers.incoming.hdc, l, now);
            } else if self.transition.is_some() {
                if let Some(incoming) =
                    DoubleBuffer::new(snapshot.hdc, l.pane_width(), l.pane_height())
                {
                    self.paint_composite(snapshot.hdc, incoming.hdc, l, now);
                } else {
                    self.paint_pane(snapshot.hdc, l, now);
                }
            } else {
                self.paint_pane(snapshot.hdc, l, now);
            }
        }
        snapshot
    }

    fn paint_composite(&self, dc: HDC, incoming: HDC, l: Layout, now: Instant) {
        let Some(t) = &self.transition else {
            self.paint_pane(dc, l, now);
            return;
        };
        let amount = ease(fraction(t.start, now, PAGE_TIME));
        if amount >= 1.0 {
            self.paint_pane(dc, l, now);
            return;
        }
        // 快速改选时直接取当前合成帧。每次转场最多持有一张上一帧位图。
        self.paint_pane(incoming, l, now);
        fill_rect(dc, rect(0, 0, l.pane_width(), l.pane_height()), CANVAS);
        let outgoing_x = -(l.s(11) as f32 * amount * t.direction as f32).round() as i32;
        let incoming_x = (l.s(22) as f32 * (1.0 - amount) * t.direction as f32).round() as i32;
        layer(
            dc,
            t.outgoing.hdc,
            l.pane_width(),
            l.pane_height(),
            outgoing_x,
            ((1.0 - amount).powf(1.55) * 255.0).round() as u8,
        );
        layer(
            dc,
            incoming,
            l.pane_width(),
            l.pane_height(),
            incoming_x,
            (amount * 255.0).round() as u8,
        );
    }

    fn label(&self, dc: HDC, text: &str, r: RECT, font: HFONT, color: u32, align: u32) {
        if width(r) > 0 && height(r) > 0 {
            draw_text(dc, text, r, font, color, align | FLAGS);
        }
    }

    fn focus_ring(&self, dc: HDC, l: Layout, target: Target, rc: RECT) {
        if self.keyboard && self.focus == target && matches_focus(self.hwnd, self.search_edit) {
            draw_focus_outline(dc, rc, l.dpi, ACCENT);
        }
    }

    fn feedback(&self, target: Target, normal: u32, hover: u32, pressed: u32, now: Instant) -> u32 {
        if self.pressed == Some(target) && self.hover == Some(target) {
            pressed
        } else {
            blend_color(normal, hover, self.hover_amount(target, now))
        }
    }

    fn paint_chrome(&self, dc: HDC, l: Layout, now: Instant) {
        let s = |p| l.s(p);
        fill_rect(dc, rect(0, 0, l.w, l.h), CANVAS);
        fill_rect(dc, rect(0, 0, l.sidebar, l.h), SIDEBAR);
        draw_line(dc, l.sidebar - 1, 0, l.sidebar - 1, l.h, BORDER);
        tool_tile(dc, "app", tile_rect(s(19), s(21), s(39)), true);
        self.label(
            dc,
            "PanTools",
            rect(s(69), s(19), l.sidebar - s(10), s(44)),
            self.fonts.title,
            INK,
            DT_LEFT,
        );
        self.label(
            dc,
            "桌面工具箱",
            rect(s(69), s(43), l.sidebar - s(10), s(63)),
            self.fonts.badge,
            MUTED,
            DT_LEFT,
        );
        self.label(
            dc,
            "工具",
            rect(s(23), s(137), l.sidebar - s(12), s(161)),
            self.fonts.badge,
            MUTED,
            DT_LEFT,
        );
        let indicator_y = self
            .indicator
            .as_ref()
            .map_or_else(
                || self.selection_y(self.page, l),
                |t| t.sample(now, NAV_TIME),
            )
            .round() as i32;
        let indicator = rect(s(12), indicator_y, l.sidebar - s(12), indicator_y + s(40));
        let nav = l.nav_viewport();
        // 顶栏和底部设置固定，长列表及其选中反馈都裁切在侧栏内。
        clip(
            dc,
            rect(0, l.home().top - s(3), l.sidebar - 1, nav.bottom),
            || {
                let draw_indicator = || {
                    fill_round_rect(dc, indicator, s(9), SELECTED, None);
                    fill_round_rect(
                        dc,
                        rect(
                            indicator.left + s(4),
                            indicator.top + s(11),
                            indicator.left + s(7),
                            indicator.bottom - s(11),
                        ),
                        s(2),
                        ACCENT,
                        None,
                    );
                };
                if self.page == Page::Overview
                    || (indicator.top < nav.top && self.indicator.is_some())
                {
                    draw_indicator();
                } else {
                    clip(dc, nav, draw_indicator);
                }
                self.nav_item(dc, l, l.home(), Target::Home, None, now);
                clip(dc, nav, || {
                    for (pos, &idx) in self.filtered.iter().enumerate() {
                        let row = l.nav_row(pos, self.nav_scroll);
                        if row.bottom > nav.top && row.top < nav.bottom {
                            self.nav_item(
                                dc,
                                l,
                                row,
                                Target::Nav(idx),
                                self.all_items.get(idx),
                                now,
                            );
                        }
                    }
                });
            },
        );
        self.scrollbar(
            dc,
            l,
            l.sidebar - s(6),
            nav.top,
            height(nav),
            self.nav_scroll,
            self.nav_max(l),
        );
        draw_line(
            dc,
            s(16),
            l.h - s(63),
            l.sidebar - s(16),
            l.h - s(63),
            BORDER,
        );
        self.nav_item(dc, l, l.core(), Target::Core, None, now);

        fill_rect(dc, rect(l.sidebar, 0, l.w, s(HEADER_H)), PAPER);
        draw_line(dc, l.sidebar, s(HEADER_H) - 1, l.w, s(HEADER_H) - 1, LINE);
        let search = l.search();
        let quick = l.quick();
        if let Some(item) = self.item(self.page) {
            self.button(
                dc,
                l,
                l.back(),
                Target::Back,
                "返回",
                Some(Glyph::Back),
                false,
                now,
            );
            let left = l.back().right + s(9);
            self.label(
                dc,
                item.name,
                rect(left, s(12), search.left - s(9), s(50)),
                self.fonts.body_bold,
                INK,
                DT_LEFT,
            );
        } else {
            self.label(
                dc,
                "工作台",
                rect(l.sidebar + s(23), s(12), search.left - s(8), s(50)),
                self.fonts.body_bold,
                INK,
                DT_LEFT,
            );
        }
        fill_round_rect(
            dc,
            search,
            s(9),
            SEARCH,
            Some(self.feedback(Target::Search, BORDER, ACCENT, ACCENT, now)),
        );
        draw_glyph(
            dc,
            Glyph::Search,
            tile_rect(search.left + s(9), search.top + s(10), s(15)),
            QUIET,
        );
        if !self.query.is_empty() {
            let r = l.clear();
            let color = self.feedback(Target::Clear, SEARCH, HOVER, PRESSED, now);
            fill_round_rect(dc, r, s(7), color, None);
            self.label(dc, "×", r, self.fonts.title, MUTED, DT_CENTER);
        }
        self.focus_ring(dc, l, Target::Search, search);
        self.button(
            dc,
            l,
            quick,
            Target::Quick,
            "快捷启动",
            Some(Glyph::Grid),
            false,
            now,
        );

        let top = l.h - s(FOOTER_H);
        draw_line(dc, l.sidebar, top, l.w, top, LINE);
        let hint = if self.quick_hotkey.is_empty() {
            "Ctrl+F 搜索工具".to_owned()
        } else {
            format!("{}  快捷启动", self.quick_hotkey)
        };
        self.label(
            dc,
            &hint,
            rect(l.sidebar + s(18), top, l.w - s(19), l.h),
            self.fonts.badge,
            MUTED,
            DT_RIGHT,
        );
    }

    fn nav_item(
        &self,
        dc: HDC,
        l: Layout,
        rc: RECT,
        target: Target,
        item: Option<&ToolRowItem>,
        now: Instant,
    ) {
        let s = |p| l.s(p);
        let is_current = match target {
            Target::Home => self.page == Page::Overview,
            Target::Nav(i) => self.page == Page::Tool(i),
            _ => false,
        };
        let amount = self.hover_amount(target, now);
        if self.pressed == Some(target) && self.hover == Some(target) {
            fill_round_rect(dc, inset(rc, s(1)), s(8), PRESSED, None);
        } else if amount > 0.0 && !is_current {
            fill_round_rect(
                dc,
                rc,
                s(9),
                blend_color(SIDEBAR, rgb(235, 229, 246), amount),
                None,
            );
        }
        let x = rc.left + s(12);
        let y = rc.top + (height(rc) - s(24)) / 2;
        let color = if is_current { ACCENT_INK } else { INK };
        let label = match item {
            Some(item) => {
                tool_tile(dc, item.id, tile_rect(x, y, s(24)), item.enabled);
                if !item.enabled {
                    draw_circle(
                        dc,
                        rc.right - s(13),
                        rc.top + height(rc) / 2,
                        s(2).max(2),
                        QUIET,
                    );
                }
                item.name
            }
            None => {
                let (glyph, text) = if target == Target::Core {
                    (Glyph::Gear, "App 本体设置")
                } else {
                    (Glyph::Grid, "概览")
                };
                draw_glyph(
                    dc,
                    glyph,
                    tile_rect(x + s(3), y + s(3), s(18)),
                    if is_current { color } else { MUTED },
                );
                text
            }
        };
        self.label(
            dc,
            label,
            rect(
                x + s(34),
                rc.top,
                rc.right
                    - s(if item.is_some_and(|i| !i.enabled) {
                        20
                    } else {
                        8
                    }),
                rc.bottom,
            ),
            if is_current {
                self.fonts.body_bold
            } else {
                self.fonts.body
            },
            color,
            DT_LEFT,
        );
        self.focus_ring(dc, l, target, rc);
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        dc: HDC,
        l: Layout,
        r: RECT,
        target: Target,
        text: &str,
        glyph: Option<Glyph>,
        primary: bool,
        now: Instant,
    ) {
        let s = |p| l.s(p);
        let r = if self.pressed == Some(target) && self.hover == Some(target) {
            inset(r, s(1))
        } else {
            r
        };
        let (base, hover, down, fg) = if primary {
            (ACCENT, ACCENT_HOVER, ACCENT_INK, PAPER)
        } else {
            (PAPER, HOVER, PRESSED, INK)
        };
        fill_round_rect(
            dc,
            r,
            s(9),
            self.feedback(target, base, hover, down, now),
            (!primary).then_some(BORDER),
        );
        if let Some(glyph) = glyph {
            let ico = tile_rect(r.left + s(10), (r.top + r.bottom - s(16)) / 2, s(16));
            draw_glyph(dc, glyph, ico, MUTED);
            self.label(
                dc,
                text,
                rect(ico.right + s(6), r.top, r.right - s(6), r.bottom),
                self.fonts.body_bold,
                fg,
                DT_LEFT,
            );
        } else {
            self.label(
                dc,
                text,
                inset(r, s(3)),
                self.fonts.body_bold,
                fg,
                DT_CENTER,
            );
        }
        self.focus_ring(dc, l, target, r);
    }

    fn paint_pane(&self, dc: HDC, l: Layout, now: Instant) {
        let area = rect(0, 0, l.pane_width(), l.pane_height());
        fill_rect(dc, area, CANVAS);
        let scroll = self.page_scroll();
        match self.item(self.page) {
            Some(item) => self.paint_detail(dc, l, item, scroll, now),
            None => self.paint_overview(dc, l, scroll, now),
        }
        self.scrollbar(
            dc,
            l,
            area.right - l.s(7),
            0,
            area.bottom,
            scroll,
            l.page_scroll_max(self.page, self.filtered.len()),
        );
    }

    fn paint_overview(&self, dc: HDC, l: Layout, scroll: i32, now: Instant) {
        let s = |p| l.s(p);
        let w = l.pane_width();
        let p = l.page_padding();
        let hero = rect(p, s(26) - scroll, w - p, s(193) - scroll);
        fill_round_rect(dc, hero, s(18), HERO_A, Some(rgb(228, 219, 248)));
        gradient(dc, inset(hero, 1), s(17), HERO_A, HERO_B, false);
        let left = hero.left + s(23);
        let art_w = (width(hero) / 3).clamp(s(96), s(264));
        let text_right = hero.right - art_w - s(8);
        self.label(
            dc,
            "工具工作台",
            rect(left, hero.top + s(30), text_right, hero.top + s(81)),
            self.display.0,
            INK,
            DT_LEFT,
        );
        let count = self.all_items.iter().filter(|i| i.enabled).count();
        let subtitle = format!("{} 个内置工具，{} 个已启用", self.all_items.len(), count);
        self.label(
            dc,
            &subtitle,
            rect(left, hero.top + s(86), text_right, hero.top + s(112)),
            self.fonts.body,
            MUTED,
            DT_LEFT,
        );

        let art_x = hero.right - art_w / 2;
        let art_y = hero.top + height(hero) / 2 - s(1);
        let radius = (art_w / 3).min(s(65));
        draw_circle(dc, art_x, art_y, radius, rgb(223, 213, 250));
        draw_circle(dc, art_x, art_y, radius - s(6), rgb(237, 230, 254));
        draw_circle(
            dc,
            art_x,
            art_y,
            (radius - s(13)).max(1),
            rgb(228, 218, 252),
        );
        let tile = (art_w / 3).clamp(s(31), s(56));
        tool_tile(
            dc,
            "file_search",
            tile_rect(art_x - tile * 5 / 4, art_y - tile / 3, tile * 3 / 4),
            true,
        );
        tool_tile(
            dc,
            "app",
            tile_rect(art_x - tile * 3 / 5, art_y - tile * 3 / 4, tile),
            true,
        );
        tool_tile(
            dc,
            "todo",
            tile_rect(art_x + tile / 4, art_y + tile / 5, tile * 4 / 5),
            true,
        );

        let title = if self.query.trim().is_empty() {
            "全部工具"
        } else {
            "搜索结果"
        };
        self.label(
            dc,
            title,
            rect(p, s(208) - scroll, w - p, s(248) - scroll),
            self.fonts.title,
            INK,
            DT_LEFT,
        );
        if self.filtered.is_empty() {
            self.label(
                dc,
                "没有匹配的工具",
                rect(p, s(259) - scroll, w - p, s(314) - scroll),
                self.fonts.body,
                MUTED,
                DT_CENTER,
            );
        }
        for (pos, &idx) in self.filtered.iter().enumerate() {
            let rc = l.card(pos, scroll);
            if rc.bottom <= 0 || rc.top >= l.pane_height() {
                continue;
            }
            let item = &self.all_items[idx];
            let target = Target::Card(idx);
            let rc = if self.pressed == Some(target) && self.hover == Some(target) {
                inset(rc, s(1))
            } else {
                rc
            };
            fill_round_rect(
                dc,
                rc,
                s(12),
                self.feedback(target, PAPER, HOVER, PRESSED, now),
                Some(LINE),
            );
            let ico = tile_rect(rc.left + s(11), rc.top + (height(rc) - s(36)) / 2, s(36));
            tool_tile(dc, item.id, ico, item.enabled);
            let x = ico.right + s(10);
            let y = rc.top + s(12);
            self.label(
                dc,
                item.name,
                rect(x, y, rc.right - s(27), y + s(19)),
                self.fonts.body_bold,
                INK,
                DT_LEFT,
            );
            self.label(
                dc,
                if item.enabled {
                    item.description
                } else {
                    "已停用"
                },
                rect(x, y + s(20), rc.right - s(27), y + s(38)),
                self.fonts.badge,
                MUTED,
                DT_LEFT,
            );
            draw_glyph(
                dc,
                Glyph::Arrow,
                tile_rect(rc.right - s(22), (rc.top + rc.bottom - s(13)) / 2, s(13)),
                QUIET,
            );
            self.focus_ring(dc, l, target, rc);
        }
    }

    fn paint_detail(&self, dc: HDC, l: Layout, item: &ToolRowItem, scroll: i32, now: Instant) {
        let s = |p| l.s(p);
        let p = l.page_padding();
        let w = l.pane_width();
        tool_tile(
            dc,
            item.id,
            tile_rect(p, s(25) - scroll, s(54)),
            item.enabled,
        );
        self.label(
            dc,
            item.name,
            rect(p + s(69), s(23) - scroll, w - p, s(59) - scroll),
            self.display.0,
            INK,
            DT_LEFT,
        );
        self.label(
            dc,
            item.description,
            rect(p + s(69), s(64) - scroll, w - p, s(83) - scroll),
            self.fonts.caption,
            MUTED,
            DT_LEFT,
        );

        let summary = rect(p, s(103) - scroll, w - p, s(234) - scroll);
        fill_round_rect(dc, summary, s(15), HERO_A, Some(rgb(228, 219, 248)));
        gradient(dc, inset(summary, 1), s(14), HERO_A, HERO_B, false);
        let x = p + s(20);
        let state = if item.enabled {
            "已启用"
        } else {
            "已停用"
        };
        let pill = rect(x, s(122) - scroll, x + s(73), s(147) - scroll);
        let (bg, fg) = if item.enabled {
            (GREEN_BG, GREEN)
        } else {
            (SEARCH, MUTED)
        };
        fill_round_rect(dc, pill, s(12), bg, None);
        draw_circle(dc, x + s(12), pill.top + height(pill) / 2, s(3), fg);
        self.label(
            dc,
            state,
            rect(x + s(21), pill.top, pill.right, pill.bottom),
            self.fonts.caption,
            fg,
            DT_LEFT,
        );
        let summary_text = match (item.enabled, item.id) {
            (false, _) => "可在工具设置中重新启用",
            (true, "mouse_actions") => "在目标窗口中使用触发键，可对当前选区执行操作",
            (true, "ai") => "可从截图、鼠标菜单或待办编辑器调用",
            (true, "lan_transfer") => "打开接收窗口后，局域网内的设备可以发现本机",
            _ => "",
        };
        self.label(
            dc,
            summary_text,
            rect(x, s(148) - scroll, summary.right - s(14), s(175) - scroll),
            self.fonts.body,
            MUTED,
            DT_LEFT,
        );
        self.button(
            dc,
            l,
            l.settings(scroll),
            Target::Settings,
            "工具设置",
            None,
            !item.can_launch || !item.enabled,
            now,
        );
        if item.can_launch && item.enabled {
            let label = if item.id == "lan_transfer" {
                "打开接收"
            } else {
                "打开工具"
            };
            self.button(
                dc,
                l,
                l.launch(scroll),
                Target::Launch,
                label,
                None,
                true,
                now,
            );
        }

        let panel = rect(
            p,
            s(252) - scroll,
            w - p,
            s(if item.can_launch { 350 } else { 302 }) - scroll,
        );
        fill_round_rect(dc, panel, s(12), PAPER, Some(LINE));
        let hotkey = if item.hotkey.is_empty() {
            "未设置"
        } else {
            &item.hotkey
        };
        self.detail_row(dc, l, panel, 0, "启动触发键", hotkey);
        if item.can_launch {
            let y = panel.top + s(49);
            draw_line(dc, panel.left + s(15), y, panel.right - s(15), y, LINE);
            let value = if item.enabled && item.quick_launch {
                "已加入"
            } else if item.quick_launch {
                "工具停用时隐藏"
            } else {
                "未加入"
            };
            self.detail_row(dc, l, panel, s(49), "快捷启动菜单", value);
        }
    }

    fn detail_row(&self, dc: HDC, l: Layout, panel: RECT, dy: i32, label: &str, value: &str) {
        let s = |p| l.s(p);
        let y = panel.top + dy;
        let split = panel.left + width(panel) * 2 / 5;
        self.label(
            dc,
            label,
            rect(panel.left + s(16), y, split, y + s(49)),
            self.fonts.body_bold,
            INK,
            DT_LEFT,
        );
        let value_width = (measure_text_width(dc, value, self.fonts.caption) + s(20))
            .min(panel.right - split - s(20));
        let value_rc = rect(
            panel.right - s(16) - value_width,
            y + s(11),
            panel.right - s(16),
            y + s(38),
        );
        if value_width > 0 {
            fill_round_rect(dc, value_rc, s(6), SEARCH, Some(LINE));
            self.label(
                dc,
                value,
                inset(value_rc, s(4)),
                self.fonts.caption,
                MUTED,
                DT_CENTER,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn scrollbar(
        &self,
        dc: HDC,
        l: Layout,
        x: i32,
        top: i32,
        viewport: i32,
        scroll: i32,
        max: i32,
    ) {
        if max <= 0 || viewport <= l.s(40) {
            return;
        }
        let available = viewport - l.s(12);
        let thumb = ((viewport * available) / (viewport + max)).max(l.s(22));
        let y = top + l.s(6) + (available - thumb) * scroll / max;
        fill_round_rect(dc, rect(x, y, x + l.s(3), y + thumb), l.s(2), BORDER, None);
    }
}

fn matches_focus(hwnd: HWND, edit: HWND) -> bool {
    let focus = unsafe { GetFocus() };
    focus == hwnd || focus == edit
}
