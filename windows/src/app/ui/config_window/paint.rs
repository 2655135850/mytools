//! 统一配置窗口的双缓冲绘制：标题、配置行、录制状态与底部按钮。
use super::*;
use crate::app::theme::rgb;

const SHEET_BG: u32 = rgb(249, 247, 252);
const SHEET_LINE: u32 = rgb(231, 224, 240);
const SHEET_ACCENT: u32 = rgb(97, 76, 197);
const SHEET_ACCENT_HOVER: u32 = rgb(82, 61, 179);
const SHEET_HOVER: u32 = rgb(238, 231, 250);

impl ConfigWindowState {
    pub(super) fn paint(&self, hdc: HDC) {
        let (w, h) = self.client_size();
        let Some(buf) = DoubleBuffer::new(hdc, w, h) else {
            return;
        };
        let dc = buf.hdc;

        // 背景
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            SHEET_BG,
        );

        // 中部滚动设置项
        let vp = self.body_viewport();
        let (rows, content_h) = self.compute_rows();
        for row in &rows {
            if row.row_rect.bottom < vp.top || row.row_rect.top > vp.bottom {
                continue;
            }
            let spec = &self.specs[row.spec_idx];
            fill_round_rect(
                dc,
                row.row_rect,
                scale(11, self.dpi),
                BG_SURFACE,
                Some(SHEET_LINE),
            );

            let text_right = match spec.kind {
                SettingKind::Unavailable
                | SettingKind::Toggle
                | SettingKind::Hotkey { .. }
                | SettingKind::Select { .. } => {
                    row.primary_ctrl.left - scale(10, self.dpi)
                }
                SettingKind::Text { .. }
                | SettingKind::Secret
                | SettingKind::EditableSelect { .. }
                | SettingKind::ReadOnlyPath => row.row_rect.right - scale(12, self.dpi),
            };
            let text_left = row.row_rect.left + scale(14, self.dpi);

            draw_text(
                dc,
                spec.label,
                RECT {
                    left: text_left,
                    top: row.row_rect.top + scale(12, self.dpi),
                    right: text_right.max(text_left + scale(60, self.dpi)),
                    bottom: row.row_rect.top + scale(34, self.dpi),
                },
                self.fonts.body_bold,
                TEXT_PRIMARY,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            let (description, desc_color) = self
                .choices
                .get(&row.spec_idx)
                .and_then(|list| list.hint.as_ref())
                .map(|(hint, error)| {
                    (
                        hint.as_str(),
                        if *error { TEXT_DANGER } else { TEXT_SECONDARY },
                    )
                })
                .unwrap_or((spec.description, TEXT_SECONDARY));
            draw_text(
                dc,
                description,
                RECT {
                    left: text_left,
                    top: row.row_rect.top + scale(34, self.dpi),
                    right: text_right.max(text_left + scale(60, self.dpi)),
                    bottom: row.row_rect.top + scale(54, self.dpi),
                },
                self.fonts.caption,
                desc_color,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );

            // 按控件类型渲染
            let val = self.values.get(spec.key).unwrap_or(&spec.default);
            match &spec.kind {
                SettingKind::Unavailable => {
                    if let SettingValue::Text(status) = val {
                        draw_text(
                            dc, status, row.primary_ctrl, self.fonts.caption, TEXT_SECONDARY,
                            DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                SettingKind::Toggle => {
                    let on = matches!(val, SettingValue::Bool(true));
                    let r = row.primary_ctrl;
                    let hovered = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    let track = if on {
                        if hovered { SHEET_ACCENT_HOVER } else { SHEET_ACCENT }
                    } else if hovered {
                        rgb(181, 171, 199)
                    } else {
                        rgb(201, 193, 215)
                    };
                    draw_toggle(dc, r, on, self.dpi, track);
                }
                SettingKind::Hotkey { allow_mouse } => {
                    let is_recording = self.recording_key.as_deref() == Some(spec.key);
                    let hk_raw = match val {
                        SettingValue::Hotkey(s) => s.as_str(),
                        _ => "",
                    };
                    let hk_display = format_trigger_for_display(hk_raw);
                    let display = if is_recording {
                        if *allow_mouse {
                            "请按按键/侧键..."
                        } else {
                            "请按组合键..."
                        }
                    } else if hk_display.is_empty() {
                        "未设置"
                    } else {
                        hk_display.as_str()
                    };
                    let hovered = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    fill_round_rect(
                        dc,
                        row.primary_ctrl,
                        scale(6, self.dpi),
                        if hovered { BG_HOVER } else { BG_WINDOW },
                        Some(if is_recording {
                            BORDER_FOCUS
                        } else {
                            BORDER_STRONG
                        }),
                    );
                    draw_text(
                        dc,
                        display,
                        row.primary_ctrl,
                        self.fonts.caption,
                        if is_recording {
                            ACCENT
                        } else if hk_display.is_empty() {
                            TEXT_MUTED
                        } else {
                            TEXT_PRIMARY
                        },
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                    );

                    if let Some(clear_rc) = row.secondary_ctrl {
                        let clr_hover = self.hover == HoverTarget::RowSecondary(row.spec_idx);
                        fill_round_rect(
                            dc,
                            clear_rc,
                            scale(6, self.dpi),
                            if clr_hover { BG_HOVER } else { BG_WINDOW },
                            Some(BORDER_LIGHT),
                        );
                        draw_text(
                            dc,
                            "×",
                            clear_rc,
                            self.fonts.body,
                            if hk_display.is_empty() {
                                TEXT_MUTED
                            } else {
                                TEXT_SECONDARY
                            },
                            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                SettingKind::Select { options } => {
                    let value = self.selected_value(row.spec_idx);
                    let label = options
                        .iter()
                        .find(|o| o.value == value)
                        .map_or(value, |o| o.label);
                    let hovered = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    draw_select(dc, row.primary_ctrl, label, hovered, self.dpi, &self.fonts);
                }
                SettingKind::EditableSelect { .. } => {
                    if let Some(btn) = row.secondary_ctrl {
                        let pending = self
                            .choices
                            .get(&row.spec_idx)
                            .is_some_and(choices::Choices::busy);
                        let hovered = self.hover == HoverTarget::RowSecondary(row.spec_idx);
                        fill_round_rect(
                            dc,
                            btn,
                            scale(6, self.dpi),
                            if hovered && !pending {
                                BG_HOVER
                            } else {
                                BG_WINDOW
                            },
                            Some(BORDER_STRONG),
                        );
                        draw_text(
                            dc,
                            if pending { "刷新中" } else { "刷新" },
                            btn,
                            self.fonts.body,
                            if pending { TEXT_MUTED } else { TEXT_PRIMARY },
                            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                SettingKind::Text { .. } | SettingKind::Secret => {
                    fill_round_rect(
                        dc,
                        row.primary_ctrl,
                        scale(6, self.dpi),
                        BG_WINDOW,
                        Some(BORDER_STRONG),
                    );
                }
                SettingKind::ReadOnlyPath => {
                    let path_text = match val {
                        SettingValue::ReadOnlyPath(s) => s.as_str(),
                        _ => "",
                    };
                    if let Some(path_rc) = row.secondary_ctrl {
                        fill_round_rect(
                            dc,
                            path_rc,
                            scale(6, self.dpi),
                            BG_WINDOW,
                            Some(BORDER_LIGHT),
                        );
                        draw_text(
                            dc,
                            path_text,
                            RECT {
                                left: path_rc.left + scale(8, self.dpi),
                                top: path_rc.top,
                                right: path_rc.right - scale(8, self.dpi),
                                bottom: path_rc.bottom,
                            },
                            self.fonts.caption,
                            TEXT_SECONDARY,
                            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_PATH_ELLIPSIS | DT_END_ELLIPSIS,
                        );
                    }
                    let btn_hover = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    fill_round_rect(
                        dc,
                        row.primary_ctrl,
                        scale(6, self.dpi),
                        if btn_hover { BG_HOVER } else { BG_SURFACE },
                        Some(BORDER_STRONG),
                    );
                    draw_text(
                        dc,
                        "打开目录",
                        row.primary_ctrl,
                        self.fonts.caption,
                        TEXT_PRIMARY,
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                    );
                }
            }
        }

        // 极简滚动条
        let vp_h = (vp.bottom - vp.top).max(1);
        let max_scroll = (content_h - vp_h).max(0);
        if max_scroll > 0 {
            let thumb_h = ((vp_h * vp_h) / content_h.max(vp_h)).max(scale(28, self.dpi));
            let track_range = (vp_h - thumb_h).max(1);
            let thumb_y = vp.top + (self.scroll_y * track_range) / max_scroll;
            let bar_w = scale(4, self.dpi).max(3);
            fill_round_rect(
                dc,
                RECT {
                    left: w - scale(7, self.dpi),
                    top: thumb_y,
                    right: w - scale(7, self.dpi) + bar_w,
                    bottom: thumb_y + thumb_h,
                },
                bar_w / 2,
                SCROLLBAR_THUMB,
                None,
            );
        }

        // 固定顶部标题栏
        let header_h = scale(HEADER_H, self.dpi);
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: header_h,
            },
            BG_SURFACE,
        );
        draw_line(dc, 0, header_h - 1, w, header_h - 1, BORDER_LIGHT);
        draw_text(
            dc,
            &self.title,
            RECT {
                left: scale(77, self.dpi),
                top: scale(12, self.dpi),
                right: w - scale(18, self.dpi),
                bottom: scale(39, self.dpi),
            },
            self.fonts.title,
            TEXT_PRIMARY,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        draw_text(
            dc,
            &self.subtitle,
            RECT {
                left: scale(77, self.dpi),
                top: scale(40, self.dpi),
                right: w - scale(18, self.dpi),
                bottom: scale(61, self.dpi),
            },
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        let id = match &self.target {
            Some(ConfigTarget::Tool(id)) => id.as_str(),
            _ => "app",
        };
        super::super::main_window::tool_tile(
            dc, id,
            RECT {
                left: scale(19, self.dpi),
                top: scale(15, self.dpi),
                right: scale(62, self.dpi),
                bottom: scale(58, self.dpi),
            },
            true,
        );

        // 状态/告警条（如有）
        let footer_top = h - scale(FOOTER_H, self.dpi);
        if let Some((msg, is_error)) = &self.status_message {
            let banner_h = scale(26, self.dpi);
            let banner_rc = RECT {
                left: 0,
                top: footer_top - banner_h,
                right: w,
                bottom: footer_top,
            };
            fill_rect(dc, banner_rc, if *is_error { BG_DANGER } else { SHEET_HOVER });
            draw_line(dc, 0, banner_rc.top, w, banner_rc.top, BORDER_LIGHT);
            draw_text(
                dc,
                msg,
                RECT {
                    left: scale(16, self.dpi),
                    top: banner_rc.top,
                    right: w - scale(16, self.dpi),
                    bottom: banner_rc.bottom,
                },
                self.fonts.caption,
                if *is_error { TEXT_DANGER } else { TEXT_PRIMARY },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }

        // 固定底部操作栏
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: footer_top,
                right: w,
                bottom: h,
            },
            BG_SURFACE,
        );
        draw_line(dc, 0, footer_top, w, footer_top, BORDER_LIGHT);

        let (reset_rc, cancel_rc, save_rc) = self.footer_buttons();
        // 恢复默认
        if self.hover == HoverTarget::ResetBtn {
            fill_round_rect(dc, reset_rc, scale(8, self.dpi), SHEET_HOVER, None);
        }
        draw_text(
            dc,
            "恢复默认",
            reset_rc,
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        // 取消
        fill_round_rect(
            dc,
            cancel_rc,
            scale(9, self.dpi),
            if self.hover == HoverTarget::CancelBtn {
                SHEET_HOVER
            } else {
                BG_SURFACE
            },
            Some(BORDER_STRONG),
        );
        draw_text(
            dc,
            "取消",
            cancel_rc,
            self.fonts.body,
            TEXT_PRIMARY,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        // 保存
        fill_round_rect(
            dc,
            save_rc,
            scale(9, self.dpi),
            if self.hover == HoverTarget::SaveBtn {
                SHEET_ACCENT_HOVER
            } else {
                SHEET_ACCENT
            },
            None,
        );
        draw_text(
            dc,
            "保存",
            save_rc,
            self.fonts.body_bold,
            ACCENT_TEXT,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );

        if let Some(r) = self.key_target_rect(self.key_focus) {
            let visible = !matches!(self.key_focus, HoverTarget::RowPrimary(_) | HoverTarget::RowSecondary(_))
                || (r.top >= vp.top && r.bottom <= vp.bottom);
            if visible {
                super::super::main_window::draw_focus_outline(dc, r, self.dpi, SHEET_ACCENT);
            }
        }
        buf.present(hdc);
    }
}
