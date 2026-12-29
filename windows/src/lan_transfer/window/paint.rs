//! 收发窗口的绘制：文件列表、设备列表、按钮与分页，点击区域写回 Window::hits。
use super::*;

struct Canvas<'a> {
    dc: HDC,
    dpi: u32,
    fonts: &'a FontSet,
    hits: Vec<(RECT, Action)>,
}
impl Canvas<'_> {
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        let s = |v| scale(v, self.dpi);
        RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        }
    }
    fn label(&self, x: i32, y: i32, width: i32, text: &str, font: HFONT, color: u32) {
        draw_text(
            self.dc,
            text,
            self.rect(x, y, width, 30),
            font,
            color,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
    fn button_face(&mut self, r: RECT, a: Action, primary: bool) -> u32 {
        fill_round_rect(
            self.dc,
            r,
            scale(7, self.dpi),
            if primary { BLUE } else { BG_HOVER },
            None,
        );
        self.hits.push((r, a));
        if primary { ACCENT_TEXT } else { TEXT_PRIMARY }
    }
    fn pin(&mut self, pinned: bool) {
        let ink = self.button_face(self.rect(498, 9, 34, 32), Action::Pin, pinned);
        let radius = scale(2, self.dpi);
        fill_round_rect(self.dc, self.rect(509, 16, 12, 3), radius, ink, None);
        fill_rect(self.dc, self.rect(511, 19, 8, 6), ink);
        fill_round_rect(self.dc, self.rect(507, 25, 16, 3), radius, ink, None);
        fill_rect(self.dc, self.rect(514, 28, 2, 6), ink);
    }
    fn button(&mut self, x: i32, y: i32, width: i32, text: &str, a: Action, primary: bool) {
        let r = self.rect(x, y, width, 32);
        let ink = self.button_face(r, a, primary);
        draw_text(
            self.dc,
            text,
            r,
            self.fonts.body_bold,
            ink,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
    }
}
pub(super) fn category(item: &files::Item) -> (&'static str, u32, u32) {
    let kind = item.category();
    let (bg, ink) = match kind {
        "图片" | "视频" | "音频" => (rgb(242, 238, 255), rgb(112, 77, 174)),
        "表格" | "文字" => (rgb(226, 246, 239), rgb(12, 113, 87)),
        "压缩包" => (rgb(255, 242, 219), rgb(151, 87, 15)),
        _ => (rgb(231, 241, 255), BLUE),
    };
    (kind, bg, ink)
}

impl Canvas<'_> {
    fn check(&self, x: i32, y: i32, checked: bool, mixed: bool, disabled: bool) {
        let color = if disabled { TEXT_MUTED } else { BLUE };
        let r = self.rect(x, y, 15, 15);
        let active = checked || mixed;
        fill_round_rect(
            self.dc,
            r,
            scale(4, self.dpi),
            if active { color } else { BG_SURFACE },
            Some(if active { color } else { TEXT_MUTED }),
        );
        if mixed {
            fill_rect(self.dc, self.rect(x + 3, y + 7, 9, 2), BG_SURFACE);
        } else if checked {
            let s = |n| scale(n, self.dpi);
            for d in 0..s(2) {
                draw_line(
                    self.dc,
                    s(x + 3),
                    s(y + 7) + d,
                    s(x + 6),
                    s(y + 10) + d,
                    BG_SURFACE,
                );
                draw_line(
                    self.dc,
                    s(x + 6),
                    s(y + 10) + d,
                    s(x + 12),
                    s(y + 4) + d,
                    BG_SURFACE,
                );
            }
        }
    }
    fn pager(&mut self, x: i32, y: i32, page: usize, last: usize, files: bool) {
        let prev = if files {
            Action::FilePage(false)
        } else {
            Action::Previous
        };
        let next = if files {
            Action::FilePage(true)
        } else {
            Action::Next
        };
        self.button(x, y, 29, "‹", prev, false);
        draw_text(
            self.dc,
            &format!("{}/{}", page + 1, last + 1),
            self.rect(x + 29, y, 77, 32),
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        self.button(x + 106, y, 29, "›", next, false);
    }
}

impl Window {
    fn paint_files(&self, c: &mut Canvas<'_>) {
        let f = &self.fonts;
        let dc = c.dc;
        let n = self.batch.items.len();
        let (selected, total) = self.batch.selection();
        let locked = self.locked();
        let heading = if self.adding {
            "正在读取…".into()
        } else if n == 0 {
            "发送内容".into()
        } else {
            format!("发送内容  {selected}/{n}  ·  {}", files::size(total))
        };
        c.label(22, 104, 181, &heading, f.body_bold, TEXT_PRIMARY);
        if self.last_file_page() > 0 {
            c.pager(205, 103, self.file_page, self.last_file_page(), true);
        }
        if n > COMPACT {
            c.button(
                346,
                103,
                58,
                if self.expanded { "收起" } else { "展开" },
                Action::Expand,
                false,
            );
        }
        if locked {
            draw_text(
                dc,
                if self.adding {
                    "正在添加"
                } else {
                    "发送中 · 清单已锁定"
                },
                c.rect(410, 103, 164, 32),
                f.caption,
                TEXT_SECONDARY,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );
        } else {
            c.button(412, 103, 61, "粘贴", Action::Paste, false);
            if selected > 0 {
                c.button(481, 103, 93, "移除已选", Action::Remove(None), false);
            } else {
                draw_text(
                    dc,
                    "移除已选",
                    c.rect(481, 103, 93, 32),
                    f.body,
                    TEXT_MUTED,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }
        fill_round_rect(
            dc,
            c.rect(22, 140, 552, 25),
            scale(5, self.dpi),
            BG_HOVER,
            None,
        );
        c.check(
            31,
            145,
            n > 0 && selected == n,
            selected > 0 && selected < n,
            locked || n == 0,
        );
        if n > 0 && !locked {
            c.hits
                .push((c.rect(22, 140, 37, 25), Action::ToggleAllItems));
        }
        c.label(74, 137, 60, "类型", f.caption, TEXT_SECONDARY);
        c.label(133, 137, 255, "名称 / 内容", f.caption, TEXT_SECONDARY);
        c.label(483, 137, 45, "大小", f.caption, TEXT_SECONDARY);
        c.label(539, 137, 35, "移除", f.caption, TEXT_SECONDARY);
        if n == 0 {
            draw_text(
                dc,
                "拖入文件或文件夹，也可粘贴文字、图片",
                c.rect(22, LIST_TOP, 552, ITEM_HEIGHT),
                f.body,
                TEXT_SECONDARY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
        let first = self.file_page * self.file_capacity();
        for (i, item) in self
            .batch
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(self.file_capacity())
        {
            let y = LIST_TOP + (i - first) as i32 * ITEM_HEIGHT;
            let (tag, bg, ink) = category(item);
            c.check(31, y + 12, item.checked, false, locked);
            let badge = c.rect(60, y + 9, 53, 22);
            fill_round_rect(dc, badge, scale(6, self.dpi), bg, None);
            draw_text(
                dc,
                tag,
                badge,
                f.caption,
                ink,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
            );
            let flags = DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
            let name = item.meta.file_name.rsplit('/').next().unwrap_or_default();
            let color = if item.checked {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            };
            draw_text(
                dc,
                name,
                c.rect(133, y + 1, 281, 21),
                f.body_bold,
                color,
                flags,
            );
            let details = if matches!(item.data, files::Data::File(_)) {
                flags | DT_PATH_ELLIPSIS
            } else {
                flags
            };
            draw_text(
                dc,
                &item.detail,
                c.rect(133, y + 21, 281, 17),
                f.caption,
                TEXT_SECONDARY,
                details,
            );
            draw_text(
                dc,
                &files::size(item.meta.size),
                c.rect(418, y, 90, ITEM_HEIGHT),
                f.body,
                color,
                flags | DT_RIGHT,
            );
            if !locked {
                c.hits
                    .push((c.rect(22, y, 501, ITEM_HEIGHT), Action::ToggleItem(i)));
                c.button(535, y + 4, 32, "×", Action::Remove(Some(i)), false);
            }
            fill_rect(dc, c.rect(22, y + ITEM_HEIGHT - 1, 552, 1), BORDER_LIGHT);
        }
    }

    fn paint_devices(&self, c: &mut Canvas<'_>) {
        let f = &self.fonts;
        let dc = c.dc;
        let top = self.devices_top();
        let count = self.rows.iter().filter(|r| r.checked).count();
        c.label(
            22,
            top,
            151,
            &format!("目标 IP  {count}/{}", self.rows.len()),
            f.body_bold,
            TEXT_PRIMARY,
        );
        if self.last() > 0 {
            c.pager(156, top, self.page, self.last(), false);
        }
        c.button(306, top, 67, "全选", Action::Select(true), false);
        c.button(381, top, 77, "取消选择", Action::Select(false), false);
        c.button(466, top, 108, "刷新扫描", Action::Scan, false);
        fill_round_rect(
            dc,
            c.rect(22, top + 38, 433, 45),
            scale(6, self.dpi),
            BG_SURFACE,
            Some(BORDER_STRONG),
        );
        c.button(465, top + 44, 109, "加入 IP", Action::Add, true);
        let start = self.page * self.target_capacity();
        if self.rows.is_empty() {
            c.label(
                22,
                top + 87,
                548,
                "暂无设备，可手动输入 IP。多个地址用空格、逗号、分号或换行分隔。",
                f.caption,
                TEXT_SECONDARY,
            );
        }
        for (i, r) in self
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(self.target_capacity())
        {
            let y = top + 87 + ((i - start) as i32) * 33;
            let rect = c.rect(22, y, 204, 32);
            if r.checked {
                fill_round_rect(dc, rect, scale(5, self.dpi), rgb(237, 245, 255), None)
            }
            c.hits.push((rect, Action::Check(i)));
            c.check(31, y + 8, r.checked, false, false);
            c.label(
                51,
                y,
                176,
                &r.peer.addr.to_string(),
                f.body_bold,
                TEXT_PRIMARY,
            );
            c.label(
                234,
                y,
                48,
                if r.peer.https { "HTTPS" } else { "HTTP" },
                f.badge,
                if r.peer.https {
                    TEXT_SECONDARY
                } else {
                    TEXT_DANGER
                },
            );
            c.label(
                285,
                y,
                213,
                &r.status,
                f.body,
                if r.retry || r.confirm_change {
                    TEXT_DANGER
                } else {
                    TEXT_SECONDARY
                },
            );
            if r.cancel.is_some() {
                c.button(503, y, 71, "取消", Action::Cancel(Some(i)), false)
            } else if r.retry {
                c.button(503, y, 71, "重试", Action::Run(Some(i)), false)
            }
        }
        c.button(22, 468, 118, "全部取消", Action::Cancel(None), false);
        c.button(
            352,
            468,
            222,
            &format!("发送 {} 项到 {count} 个 IP", self.batch.selection().0),
            Action::Run(None),
            true,
        );
    }
}
impl Window {
    pub(super) fn paint(&mut self, dc: HDC) {
        let f = &self.fonts;
        let mut c = Canvas {
            dc,
            dpi: self.dpi,
            fonts: f,
            hits: vec![],
        };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
        }
        fill_rect(dc, c.rect(0, 0, W, H), BORDER_STRONG);
        fill_rect(dc, c.rect(1, 1, W - 2, H - 2), BG_SURFACE);
        let title = if self.receive {
            "局域网接收"
        } else {
            "局域网发送"
        };
        c.label(22, 10, 120, title, f.title, TEXT_PRIMARY);
        let ok = self.ready && self.error.is_empty();
        let status = if !self.ready {
            "服务未就绪"
        } else if !ok {
            "组播不可用"
        } else if !self.receive {
            "正在发现设备"
        } else if self.cfg.auto {
            "可被扫描 · 自动接收"
        } else {
            "接收服务已开启 · 可被扫描"
        };
        draw_circle(
            dc,
            scale(151, self.dpi),
            scale(25, self.dpi),
            scale(4, self.dpi),
            if ok { STATUS_ON } else { STATUS_OFF },
        );
        c.label(164, 10, 260, status, f.caption, TEXT_SECONDARY);
        c.label(
            433,
            10,
            60,
            if self.cfg.https { "HTTPS" } else { "HTTP" },
            f.caption,
            if self.cfg.https {
                TEXT_SECONDARY
            } else {
                TEXT_DANGER
            },
        );
        c.pin(self.pinned);
        c.button(540, 9, 34, "×", Action::Close, false);
        fill_round_rect(
            dc,
            c.rect(21, 50, 554, 46),
            scale(8, self.dpi),
            rgb(237, 245, 255),
            None,
        );
        c.label(33, 58, 65, "本机 IP", f.body_bold, BLUE);
        c.label(102, 58, 275, &self.endpoint(), f.title, BLUE);
        c.hits.push((c.rect(22, 50, 355, 46), Action::CopyIp));
        if self.ips.len() > 1 {
            c.button(
                380,
                57,
                104,
                &format!("网卡 {}/{} ›", self.index + 1, self.ips.len()),
                Action::NextIp,
                false,
            )
        }
        c.button(494, 57, 70, "复制", Action::CopyIp, false);
        let start = self.page * self.target_capacity();
        if self.receive {
            c.label(
                22,
                109,
                442,
                &format!("保存到  {}", self.cfg.dir.display()),
                f.body,
                TEXT_SECONDARY,
            );
            c.button(470, 108, 104, "打开目录", Action::Folder, false);
            if let Some(o) = &self.offer {
                c.label(
                    22,
                    151,
                    550,
                    &format!(
                        "来自 {}   ·   {}   ·   {}",
                        o.ip,
                        if o.text.is_some() {
                            "文本".into()
                        } else {
                            format!("{} 个文件", o.files.len())
                        },
                        files::size(o.total)
                    ),
                    f.title,
                    TEXT_PRIMARY,
                );
                if let Some(text) = &o.text {
                    draw_text(
                        dc,
                        text,
                        c.rect(25, 195, 545, 176),
                        f.body,
                        TEXT_PRIMARY,
                        DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
                    );
                } else {
                    for (i, name) in o.files.iter().skip(start).take(PAGE).enumerate() {
                        c.label(28, 187 + i as i32 * 39, 535, name, f.body, TEXT_PRIMARY)
                    }
                }
                c.button(
                    22,
                    384,
                    84,
                    "接收",
                    Action::Answer(o.id.clone(), true, false),
                    true,
                );
                c.button(
                    116,
                    384,
                    84,
                    "拒绝",
                    Action::Answer(o.id.clone(), false, false),
                    false,
                );
                if o.text.is_some() {
                    c.button(
                        210,
                        384,
                        115,
                        "接收并复制",
                        Action::Answer(o.id.clone(), true, true),
                        false,
                    )
                }
            } else {
                c.label(
                    22,
                    151,
                    360,
                    &format!("本次接收  ·  {} 项", self.history.len()),
                    f.body_bold,
                    TEXT_PRIMARY,
                );
                if self.history.is_empty() {
                    c.label(
                        22,
                        225,
                        545,
                        "等待对方发送，可将上方 IP 和端口提供给对方。",
                        f.body,
                        TEXT_SECONDARY,
                    )
                }
                for (i, r) in self.history.iter().enumerate().rev().skip(start).take(PAGE) {
                    let y = 186 + ((self.history.len() - 1 - i) - start) as i32 * 39;
                    c.label(22, y, 135, &r.ip.to_string(), f.body_bold, TEXT_PRIMARY);
                    let saved = matches!(r.content, Content::Text(_, Some(_)));
                    c.label(
                        159,
                        y,
                        if saved { 226 } else { 322 },
                        &r.label,
                        f.body,
                        TEXT_SECONDARY,
                    );
                    if saved {
                        c.button(393, y, 86, "定位文件", Action::LocateMessage(i), false);
                    }
                    match r.content {
                        Content::File(_) => {
                            c.button(488, y, 86, "定位文件", Action::Record(i), false)
                        }
                        Content::Text(..) => {
                            c.button(488, y, 86, "复制文本", Action::Record(i), false)
                        }
                        _ => {}
                    }
                }
            }
            if self.ready {
                c.button(22, 468, 184, "隐藏到后台继续接收", Action::Hide, false)
            }
            c.button(439, 468, 135, "停止接收", Action::Close, true);
        } else {
            self.paint_files(&mut c);
            if self.expanded {
                c.button(398, 468, 176, "返回选择 IP", Action::Expand, true);
            } else {
                self.paint_devices(&mut c);
            }
        }
        if self.receive && self.last() > 0 {
            c.pager(439, 385, self.page, self.last(), false);
        }
        let note = if self.note.is_empty() || !self.ready {
            &self.error
        } else {
            &self.note
        };
        c.label(
            22,
            if self.receive { 426 } else { 438 },
            552,
            note,
            f.caption,
            if self.error.is_empty() {
                TEXT_SECONDARY
            } else {
                TEXT_DANGER
            },
        );
        self.hits = c.hits;
    }
}
