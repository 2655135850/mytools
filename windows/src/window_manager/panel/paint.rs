//! 侧栏绘制：毛玻璃背景、预览卡片、悬停控件与滚动条，状态和动画仍由上层 Panel 维护。
use super::*;

impl Panel {
    pub(super) fn paint(&mut self, h: HWND, dc: HDC) {
        let mut client: RECT = unsafe { zeroed() };
        unsafe {
            GetClientRect(h, &mut client);
        }
        if let Some(glass) = &self.glass {
            if glass.paint(dc, client, self.palette.light, |canvas| {
                self.paint_content(canvas, client)
            }) {
                return;
            }
            self.glass = None;
        }
        let buffer = DoubleBuffer::new(dc, width(client), height(client));
        let canvas = buffer.as_ref().map_or(dc, |b| b.hdc);
        self.palette.background(canvas, client);
        self.paint_content(canvas, client);
        if let Some(b) = buffer {
            b.present(dc)
        }
    }
    fn paint_content(&self, canvas: HDC, mut client: RECT) {
        let style = &self.palette;
        if self.extent <= self.s(GRIP) {
            let color = if self.returning.is_some() {
                style.ink
            } else {
                style.muted
            };
            fill_round_rect(canvas, self.grip(), self.s(2), color, None);
            return;
        }
        unsafe {
            SaveDC(canvas);
            SetViewportOrgEx(canvas, self.extent - width(self.area), 0, ptr::null_mut());
        }
        client.right = width(self.area);
        let v = self.viewport();
        let flags = DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
        let caption = |text: &str, bounds: RECT, font, color, format| {
            if self.glass.is_some() {
                let shade = if style.light {
                    rgb(248, 250, 255)
                } else {
                    rgb(36, 44, 55)
                };
                let shadow = RECT {
                    top: bounds.top + self.s(1),
                    bottom: bounds.bottom + self.s(1),
                    ..bounds
                };
                draw_text(canvas, text, shadow, font, shade, format);
            }
            draw_text(canvas, text, bounds, font, color, format);
        };
        if self.focus_failed.is_some() {
            let header = RECT {
                left: 0,
                top: 0,
                right: width(client),
                bottom: self.s(20),
            };
            caption(
                "请从任务栏激活",
                header,
                self.fonts.caption,
                TEXT_DANGER,
                flags | DT_CENTER,
            );
        }
        if self.cards.is_empty() {
            caption(
                "暂无其他窗口",
                self.row(0),
                self.fonts.caption,
                style.muted,
                flags | DT_CENTER,
            );
        }
        unsafe {
            SaveDC(canvas);
            IntersectClipRect(canvas, v.left, v.top, v.right, v.bottom);
        }
        for (i, c) in self.cards.iter().enumerate() {
            let row = self.row(i);
            if row.top >= v.bottom || row.bottom <= v.top {
                continue;
            }
            let hot = self.hover == Some(i);
            let tone = (row.top + row.bottom) as f32 / (height(client) * 2).max(1) as f32;
            let pulse = self
                .returning
                .as_ref()
                .filter(|r| r.id == c.id)
                .map_or(0., |r| 1. - r.progress(Instant::now()));
            let emphasis = c.emphasis.max(pulse);
            let frame = expand(c.preview, self.s(if self.glass.is_some() { 2 } else { 4 }));
            if width(frame) > 0 && height(frame) > 0 {
                style.preview(
                    canvas,
                    frame,
                    self.glass.is_none().then_some(tone),
                    emphasis,
                    self.dpi,
                );
            }
            if c.thumb.is_none()
                && let Some(icon) = &c.icon
            {
                let side = self.s(32).min(height(frame) - self.s(6));
                if side > 0 {
                    icon.draw(
                        canvas,
                        (frame.left + frame.right - side) / 2,
                        (frame.top + frame.bottom - side) / 2,
                        side,
                    );
                }
            }
            let close = self.close_box(row);
            let icon_size = self.s(20);
            let left = row.left + self.s(7);
            let right = if hot {
                close.left
            } else {
                row.right - self.s(7)
            };
            let gap = self.s(6);
            let label_width = measure_text_width(canvas, &c.text, self.fonts.caption);
            let start = left + ((right - left - label_width - icon_size - gap) / 2).max(0);
            if let Some(icon) = &c.icon {
                icon.draw(
                    canvas,
                    start,
                    close.top + (height(close) - icon_size) / 2,
                    icon_size,
                );
            }
            let label = RECT {
                left: start + icon_size + gap,
                right,
                top: close.top,
                bottom: close.bottom,
            };
            caption(&c.text, label, self.fonts.caption, style.ink, flags);
            if hot {
                let cx = (close.left + close.right) / 2;
                let cy = (close.top + close.bottom) / 2;
                draw_circle(canvas, cx, cy, self.s(8), rgb(228, 83, 78));
                draw_text(
                    canvas,
                    "×",
                    close,
                    self.fonts.body_bold,
                    BG_SURFACE,
                    flags | DT_CENTER,
                );
            }
        }
        unsafe {
            RestoreDC(canvas, -1);
        }
        if self.limit() > 0 {
            let bar = (height(v) * self.rows / self.cards.len() as i32).max(self.s(12));
            let top = v.top + (height(v) - bar) * self.offset / self.limit();
            let track = RECT {
                left: v.right + self.s(2),
                right: v.right + self.s(5),
                top,
                bottom: top + bar,
            };
            fill_round_rect(canvas, track, self.s(2), style.scroll, None);
            let first = self.offset / self.step() + 1;
            let range = format!(
                "{}–{}  /  {}",
                first,
                first + self.rows - 1,
                self.cards.len()
            );
            let footer = RECT {
                left: 0,
                top: v.bottom,
                right: width(client),
                bottom: v.bottom + self.s(20),
            };
            caption(
                &range,
                footer,
                self.fonts.badge,
                style.muted,
                flags | DT_CENTER,
            );
        }

        unsafe {
            RestoreDC(canvas, -1);
        }
    }
}
