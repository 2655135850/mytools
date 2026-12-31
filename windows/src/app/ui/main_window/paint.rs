use super::*;

use crate::app::theme::{
    draw_circle, draw_line, draw_text, fill_rect, fill_round_rect, measure_text_width, rgb,
};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_OVER, BLENDFUNCTION, BitBlt, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, GdiAlphaBlend, GetDC, HFONT, ReleaseDC, SRCCOPY,
};

use super::super::workbench_style::*;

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
            ((1.0 - amount).powf(2.0) * 255.0).round() as u8,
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
        fill_rect(dc, rect(0, 0, l.w, s(HEADER_H)), PAPER);
        draw_line(dc, 0, s(HEADER_H) - 1, l.w, s(HEADER_H) - 1, LINE);

        let search = l.search();
        if self.page == Page::Overview {
            tool_tile(dc, "app", tile_rect(s(20), s(16), s(29)), true);
            self.label(
                dc,
                "PanTools",
                rect(s(58), s(12), search.left - s(8), s(50)),
                self.fonts.title,
                INK,
                DT_LEFT,
            );
        } else {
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
        }
        search_well(dc, search, l.dpi, self.fonts.caption);
        if !self.query.is_empty() {
            let r = l.clear();
            fill_round_rect(
                dc,
                r,
                s(7),
                self.feedback(Target::Clear, SEARCH, HOVER, PRESSED, now),
                None,
            );
            self.label(dc, "×", r, self.fonts.title, MUTED, DT_CENTER);
        }
        self.focus_ring(dc, l, Target::Search, search);
        self.button(
            dc,
            l,
            l.quick(),
            Target::Quick,
            "快捷启动",
            Some(Glyph::Grid),
            false,
            now,
        );

        let top = l.h - s(FOOTER_H);
        draw_line(dc, 0, top, l.w, top, LINE);
        self.button(
            dc,
            l,
            l.core(),
            Target::Core,
            "App 本体设置",
            Some(Glyph::Gear),
            false,
            now,
        );
        let hint = if self.quick_hotkey.is_empty() {
            "Ctrl+F 搜索".to_owned()
        } else {
            format!("{} 快捷启动", self.quick_hotkey)
        };
        self.label(
            dc,
            &hint,
            rect(l.core().right + s(10), top, l.w - s(20), l.h),
            self.fonts.badge,
            MUTED,
            DT_RIGHT,
        );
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
        let title = if self.query.trim().is_empty() {
            "工具"
        } else {
            "搜索结果"
        };
        let count = self
            .filtered
            .iter()
            .filter(|&&i| self.all_items[i].enabled)
            .count();
        let status = format!("{} 个工具 · {} 个已启用", self.filtered.len(), count);
        let top = s(13) - scroll;
        self.label(
            dc,
            title,
            rect(p, top, w / 2, top + s(37)),
            self.fonts.title,
            INK,
            DT_LEFT,
        );
        self.label(
            dc,
            &status,
            rect(w / 2, top, w - p, top + s(37)),
            self.fonts.caption,
            MUTED,
            DT_RIGHT,
        );
        if self.filtered.is_empty() {
            self.label(
                dc,
                "没有匹配的工具",
                rect(p, s(61) - scroll, w - p, s(116) - scroll),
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
            let action = l.card_action(rc);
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
                rect(x, y, action.left - s(9), y + s(19)),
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
                rect(x, y + s(20), action.left - s(9), y + s(38)),
                self.fonts.badge,
                MUTED,
                DT_LEFT,
            );
            let caption = if item.enabled && item.can_launch {
                "打开"
            } else {
                "设置"
            };
            self.button(
                dc,
                l,
                action,
                Target::CardAction(idx),
                caption,
                None,
                false,
                now,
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
