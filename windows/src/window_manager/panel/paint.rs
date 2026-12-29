//! 台前调度（Stage Manager）风格绘制：无整栏背景框，悬浮缩略图卡片 + 左下角应用图标角标 + 底部胶囊标题。
use super::{
    glass::{Canvas, OffscreenDib, Rgba},
    super::style::text_width,
    *,
};

impl Panel {
    pub(super) fn paint(&mut self, h: HWND, dc: HDC) {
        let mut client: RECT = unsafe { zeroed() };
        unsafe {
            GetClientRect(h, &mut client);
        }
        if let Some(glass) = &self.glass {
            if glass.paint(dc, client, |canvas| self.paint_content(canvas, client)) {
                return;
            }
            self.glass = None;
        }
        let (w, h_px) = (width(client), height(client));
        if let Some(mut dib) = OffscreenDib::new(w, h_px) {
            let stride = dib.w as usize;
            let mut canvas = Canvas::new(dib.pixels(), stride, w, h_px);
            canvas.fill_vertical_gradient(self.palette.top, self.palette.bottom);
            self.paint_content(&mut canvas, client);
            dib.present(dc);
        }
    }

    fn paint_content(&self, canvas: &mut Canvas<'_>, mut client: RECT) {
        let style = &self.palette;
        if self.extent <= self.s(GRIP) {
            let grip = self.grip();
            let active = self.returning.is_some();
            let fill = if active { style.ink } else { style.muted };
            canvas.shadow_round_rect(
                grip,
                self.s(2) as f32,
                self.s(2) as f32,
                0.0,
                Rgba::new(0, 0, 0, 56),
            );
            canvas.fill_round_rect(grip, self.s(2) as f32, fill, None);
            return;
        }

        canvas.set_origin_x(self.extent - width(self.area));
        client.right = width(self.area);
        let v = self.viewport();

        let draw_notice_pill = |canvas: &mut Canvas<'_>, text: &str, center_y: i32, color: Rgba| {
            let tw = text_width(text, self.fonts.caption);
            let max_w = (width(client) - self.s(16)).max(self.s(40));
            let pw = (tw + self.s(18)).clamp(self.s(48).min(max_w), max_w);
            let ph = self.s(22);
            let left = (width(client) - pw) / 2;
            let pill = RECT {
                left,
                top: center_y - ph / 2,
                right: left + pw,
                bottom: center_y + (ph - ph / 2),
            };
            style.draw_pill(canvas, pill, 0.0, self.dpi);
            let text_rc = RECT {
                left: pill.left + self.s(8),
                right: pill.right - self.s(8),
                ..pill
            };
            canvas.draw_text(text, text_rc, self.fonts.caption, color, true);
        };

        if self.focus_failed.is_some() {
            draw_notice_pill(
                canvas,
                "请从任务栏激活",
                self.s(14),
                Rgba::from_rgb(TEXT_DANGER, 248),
            );
        }
        if self.cards.is_empty() {
            let first = self.row(0);
            draw_notice_pill(
                canvas,
                "暂无其他窗口",
                (first.top + first.bottom) / 2,
                style.muted,
            );
        }

        canvas.with_clip(v, |canvas| {
            for (i, c) in self.cards.iter().enumerate() {
                let row = self.row(i);
                if row.top >= v.bottom || row.bottom <= v.top {
                    continue;
                }
                let hot = self.hover == Some(i);
                let pulse = self
                    .returning
                    .as_ref()
                    .filter(|r| r.id == c.id)
                    .map_or(0.0, |r| 1.0 - r.progress(Instant::now()));
                let emphasis = c.emphasis.max(pulse);

                // 1. 悬浮缩略图卡片底衬与柔和投影（空白区域完全透出桌面）。
                let frame = expand(c.preview, self.s(3));
                if width(frame) > 0 && height(frame) > 0 {
                    style.draw_card_stage(canvas, frame, emphasis, self.dpi);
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
                            true,
                        );
                    }
                }

                // 2. 左下角应用图标角标（紧贴卡片外沿叠放，严格避开 DWM 缩略图目标区）。
                if let Some(icon) = &c.icon {
                    let badge_side = self.s(24);
                    let icon_side = self.s(16);
                    let badge_right = c.preview.left - self.s(1);
                    let badge_left = badge_right - badge_side;
                    if badge_left >= 0 && badge_right <= c.preview.left {
                        let badge_bottom = (frame.bottom + self.s(2)).min(row.bottom - self.s(4));
                        let badge = RECT {
                            left: badge_left,
                            top: badge_bottom - badge_side,
                            right: badge_right,
                            bottom: badge_bottom,
                        };
                        style.draw_icon_badge(canvas, badge, emphasis, self.dpi);
                        icon.draw(
                            canvas,
                            badge.left + (badge_side - icon_side) / 2,
                            badge.top + (badge_side - icon_side) / 2,
                            icon_side,
                            false,
                        );
                    }
                }

                // 3. 底部悬浮胶囊标题。
                let close = self.close_box(row);
                let pill_h = self.s(20);
                let pill_top = close.top + (height(close) - pill_h) / 2;
                let avail_left = row.left + self.s(6);
                let avail_right = if hot {
                    close.left - self.s(3)
                } else {
                    row.right - self.s(6)
                };
                let max_w = (avail_right - avail_left).max(self.s(24));
                let tw = text_width(&c.text, self.fonts.caption);
                let pill_w = (tw + self.s(16)).clamp(self.s(38).min(max_w), max_w);
                let anchor = (c.preview.left + c.preview.right) / 2;
                let pill_left =
                    (anchor - pill_w / 2).clamp(avail_left, (avail_right - pill_w).max(avail_left));
                let pill = RECT {
                    left: pill_left,
                    top: pill_top,
                    right: pill_left + pill_w,
                    bottom: pill_top + pill_h,
                };
                style.draw_pill(
                    canvas,
                    pill,
                    if hot { 1.0 } else { emphasis * 0.5 },
                    self.dpi,
                );
                let label = RECT {
                    left: pill.left + self.s(7),
                    top: pill.top,
                    right: pill.right - self.s(7),
                    bottom: pill.bottom,
                };
                canvas.draw_text(&c.text, label, self.fonts.caption, style.ink, true);

                // 4. 悬停关闭圆钮（抗锯齿圆底 + 矢量 ×）。
                if hot {
                    let cx = (close.left + close.right) / 2;
                    let cy = (close.top + close.bottom) / 2;
                    canvas.draw_close_button(
                        cx,
                        cy,
                        self.s(9) as f32,
                        Rgba::from_rgb(rgb(228, 83, 78), 255),
                        Rgba::new(255, 255, 255, 252),
                    );
                }
            }
        });

        if self.limit() > 0 {
            let bar = (height(v) * self.rows / self.cards.len() as i32).max(self.s(14));
            let top = v.top + (height(v) - bar) * self.offset / self.limit();
            let track = RECT {
                left: v.right + self.s(2),
                right: v.right + self.s(5),
                top,
                bottom: top + bar,
            };
            canvas.fill_round_rect(track, self.s(2) as f32, style.scroll, None);

            let first = self.offset / self.step() + 1;
            let range = format!(
                "{}–{} / {}",
                first,
                (first + self.rows - 1).min(self.cards.len() as i32),
                self.cards.len()
            );
            let tw = text_width(&range, self.fonts.badge);
            let pw = (tw + self.s(16)).min(width(client) - self.s(16));
            let ph = self.s(18);
            let left = (width(client) - pw) / 2;
            let pill = RECT {
                left,
                top: v.bottom + self.s(2),
                right: left + pw,
                bottom: v.bottom + self.s(2) + ph,
            };
            style.draw_pill(canvas, pill, 0.0, self.dpi);
            canvas.draw_text(&range, pill, self.fonts.badge, style.muted, true);
        }
    }
}
