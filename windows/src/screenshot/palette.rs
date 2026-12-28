//! 选区、长图、贴图共用的标注样式和浮动面板。
use super::{
    annotation,
    detect::{contains_point, rect_width},
    toolbar::{Action, BAR_BG, BAR_TEXT, paint_button},
};
use crate::app::theme::{FontSet, draw_circle, draw_text, fill_rect, fill_round_rect, rgb, scale};
use std::{cell::Cell, mem::zeroed};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::Controls::Dialogs::*,
};

pub(super) const COLORS: [u32; 13] = [
    rgb(230, 65, 48),
    rgb(255, 148, 47),
    rgb(255, 213, 58),
    rgb(59, 201, 123),
    rgb(46, 185, 240),
    rgb(66, 118, 255),
    rgb(185, 112, 246),
    rgb(249, 103, 164),
    rgb(33, 176, 169),
    rgb(143, 96, 68),
    rgb(146, 154, 167),
    rgb(255, 255, 255),
    rgb(0, 0, 0),
];
const WIDTHS: [i32; 7] = [1, 2, 3, 5, 8, 12, 16];
thread_local! {
    static CUSTOM: Cell<[u32;16]> = const { Cell::new([0xffffff;16]) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Style {
    pub color: u32,
    pub width: i32,
    pub filled: bool,
    pub points: i32,
    face: [u16; 32],
    weight: i32,
    italic: bool,
    underline: bool,
}
impl Default for Style {
    fn default() -> Self {
        let mut face = [0; 32];
        for (c, u) in face.iter_mut().zip("Microsoft YaHei UI".encode_utf16()) {
            *c = u;
        }
        Self {
            color: COLORS[0],
            width: 3,
            filled: false,
            points: 18,
            face,
            weight: 400,
            italic: false,
            underline: false,
        }
    }
}
impl Style {
    pub fn pixels(self, dpi: u32) -> i32 {
        ((self.points * dpi as i32 + 36) / 72).max(1)
    }
    pub fn font(self, pixels: i32) -> LOGFONTW {
        LOGFONTW {
            lfHeight: -pixels,
            lfFaceName: self.face,
            lfWeight: self.weight,
            lfItalic: self.italic as u8,
            lfUnderline: self.underline as u8,
            lfQuality: ANTIALIASED_QUALITY,
            lfCharSet: DEFAULT_CHARSET,
            ..unsafe { zeroed() }
        }
    }
    fn name(self) -> String {
        let n = self
            .face
            .iter()
            .position(|v| *v == 0)
            .unwrap_or(self.face.len());
        let name = String::from_utf16_lossy(&self.face[..n]);
        if name == "Microsoft YaHei UI" {
            "微软雅黑 UI".into()
        } else {
            name
        }
    }
    // 通用对话框运行嵌套消息循环。只传样式副本，不在等待期间持有窗口状态的借用。
    pub fn change(mut self, owner: HWND, action: Action, dpi: u32) -> Option<Self> {
        match action {
            Action::Color(color) => self.color = color,
            Action::Width(w) => {
                self.width = w;
                self.filled = false;
            }
            Action::Fill(filled) => self.filled = filled,
            Action::Size(pt) => self.points = pt.clamp(6, 96),
            Action::Bold => self.weight = if self.weight >= 600 { 400 } else { 700 },
            Action::Italic => self.italic = !self.italic,
            Action::Underline => self.underline = !self.underline,
            Action::CustomColor => unsafe {
                let mut custom = CUSTOM.get();
                let mut cc = CHOOSECOLORW {
                    lStructSize: size_of::<CHOOSECOLORW>() as u32,
                    hwndOwner: owner,
                    rgbResult: self.color,
                    lpCustColors: custom.as_mut_ptr(),
                    Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
                    ..zeroed()
                };
                if ChooseColorW(&mut cc) == 0 {
                    return None;
                }
                CUSTOM.set(custom);
                self.color = cc.rgbResult;
            },
            Action::Font => unsafe {
                let mut font = self.font(self.pixels(dpi));
                let mut chooser = CHOOSEFONTW {
                    lStructSize: size_of::<CHOOSEFONTW>() as u32,
                    hwndOwner: owner,
                    lpLogFont: &mut font,
                    iPointSize: self.points * 10,
                    Flags: CF_SCREENFONTS
                        | CF_INITTOLOGFONTSTRUCT
                        | CF_FORCEFONTEXIST
                        | CF_NOVERTFONTS
                        | CF_SCALABLEONLY
                        | CF_LIMITSIZE,
                    nSizeMin: 6,
                    nSizeMax: 96,
                    ..zeroed()
                };
                if ChooseFontW(&mut chooser) == 0 {
                    return None;
                }
                self.face = font.lfFaceName;
                self.weight = font.lfWeight;
                self.italic = font.lfItalic != 0;
                self.points = ((chooser.iPointSize + 5) / 10).clamp(6, 96);
            },
            _ => return None,
        }
        Some(self)
    }
}
pub(super) struct Palette {
    pub bounds: RECT,
    pub options: Vec<(Action, RECT)>,
    pub input: Option<RECT>,
}

impl Palette {
    pub fn height(dpi: u32, editing: bool) -> i32 {
        scale(if editing { 110 } else { 75 }, dpi)
    }
    pub fn width(dpi: u32, available: i32) -> i32 {
        scale(402, dpi).min(available)
    }
    pub fn new(bounds: RECT, dpi: u32, tool: Action, editing: bool, style: Style) -> Self {
        let s = |n| scale(n, dpi);
        let x = |n: i32| bounds.left + n * rect_width(bounds) / 402;
        let y = |n| bounds.top + s(n);
        let mut options = Vec::with_capacity(24);
        let mut push = |a, l, t, r, b| {
            options.push((
                a,
                RECT {
                    left: x(l),
                    top: y(t),
                    right: x(r),
                    bottom: y(b),
                },
            ))
        };
        for (i, c) in COLORS.iter().enumerate() {
            let left = 7 + i as i32 * 24;
            push(Action::Color(*c), left, 4, left + 24, 32);
        }
        push(Action::CustomColor, 322, 4, 395, 32);
        if tool == Action::Text {
            push(Action::Font, 7, 40, 141, 69);
            push(Action::Size(style.points - 1), 146, 40, 173, 69);
            push(Action::Font, 173, 40, 225, 69);
            push(Action::Size(style.points + 1), 225, 40, 252, 69);
            push(Action::Bold, 259, 40, 301, 69);
            push(Action::Italic, 301, 40, 343, 69);
            push(Action::Underline, 343, 40, 395, 69);
        } else {
            let span = if tool == Action::Box { 244 } else { 344 };
            for (i, w) in WIDTHS.iter().enumerate() {
                let l = 51 + span * i as i32 / 7;
                let r = 51 + span * (i as i32 + 1) / 7;
                push(Action::Width(*w), l, 40, r, 69);
            }
            if tool == Action::Box {
                push(Action::Fill(false), 301, 40, 348, 69);
                push(Action::Fill(true), 348, 40, 395, 69);
            }
        }
        let input = editing.then(|| {
            push(Action::Cancel, 296, 75, 345, 104);
            push(Action::Confirm, 345, 75, 395, 104);
            RECT {
                left: x(14),
                right: x(285),
                top: y(80),
                bottom: y(101),
            }
        });
        Self {
            bounds,
            options,
            input,
        }
    }
    pub fn hit(&self, p: POINT) -> Option<Action> {
        self.options
            .iter()
            .find(|(_, r)| contains_point(*r, p.x, p.y))
            .map(|item| item.0)
    }
    pub fn paint(&self, dc: HDC, fonts: &FontSet, dpi: u32, style: Style) {
        let s = |n| scale(n, dpi);
        let bounds = self.bounds;
        let flags = DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
        fill_round_rect(dc, bounds, s(8), BAR_BG, Some(rgb(86, 89, 93)));
        fill_rect(
            dc,
            RECT {
                left: bounds.left + s(9),
                right: bounds.right - s(9),
                top: bounds.top + s(36),
                bottom: bounds.top + s(36) + 1,
            },
            rgb(66, 69, 74),
        );
        if let Some(input) = self.input {
            fill_round_rect(
                dc,
                RECT {
                    left: input.left - s(6),
                    top: input.top - s(5),
                    right: input.right + s(6),
                    bottom: input.bottom + s(3),
                },
                s(5),
                annotation::INPUT_BG,
                Some(rgb(88, 185, 245)),
            );
        }
        let mut font_button = true;
        for &(action, r) in &self.options {
            let cx = (r.left + r.right) / 2;
            let cy = (r.top + r.bottom) / 2;
            let (text, active) = match action {
                Action::Color(c) => {
                    let radius = s(8).min((rect_width(r) / 2 - s(3)).max(1));
                    if style.color == c {
                        draw_circle(dc, cx, cy, radius + s(3), BAR_TEXT);
                        draw_circle(dc, cx, cy, radius + s(2), BAR_BG);
                    } else if c == 0 {
                        draw_circle(dc, cx, cy, radius + 1, rgb(115, 120, 130));
                    }
                    draw_circle(dc, cx, cy, radius, c);
                    continue;
                }
                Action::CustomColor => {
                    fill_round_rect(
                        dc,
                        r,
                        s(5),
                        rgb(49, 53, 59),
                        Some(if COLORS.contains(&style.color) {
                            rgb(74, 78, 85)
                        } else {
                            BAR_TEXT
                        }),
                    );
                    draw_circle(dc, r.left + s(12), cy, s(6), style.color);
                    draw_text(
                        dc,
                        "自定义",
                        RECT {
                            left: r.left + s(20),
                            ..r
                        },
                        fonts.caption,
                        BAR_TEXT,
                        flags,
                    );
                    continue;
                }
                Action::Font => {
                    let name = if font_button {
                        format!("{}  ▾", style.name())
                    } else {
                        format!("{} pt", style.points)
                    };
                    font_button = false;
                    fill_round_rect(dc, r, s(5), rgb(49, 53, 59), None);
                    draw_text(
                        dc,
                        &name,
                        RECT {
                            left: r.left + s(3),
                            right: r.right - s(3),
                            ..r
                        },
                        fonts.caption,
                        BAR_TEXT,
                        flags,
                    );
                    continue;
                }
                Action::Size(n) => (if n > style.points { "＋" } else { "−" }, false),
                Action::Bold => ("加粗", style.weight >= 600),
                Action::Italic => ("斜体", style.italic),
                Action::Underline => ("下划线", style.underline),
                Action::Width(w) => {
                    if w == WIDTHS[0] {
                        draw_text(
                            dc,
                            "粗细",
                            RECT {
                                left: bounds.left + s(4),
                                right: r.left,
                                ..r
                            },
                            fonts.caption,
                            rgb(194, 198, 206),
                            flags,
                        );
                    }
                    if style.width == w && !style.filled {
                        fill_round_rect(dc, r, s(5), rgb(26, 105, 146), None);
                    }
                    let h = s(w).max(1);
                    let half = rect_width(r) * 3 / 10;
                    fill_round_rect(
                        dc,
                        RECT {
                            left: cx - half,
                            top: cy - h / 2,
                            right: cx + half,
                            bottom: cy - h / 2 + h,
                        },
                        h / 2,
                        BAR_TEXT,
                        None,
                    );
                    continue;
                }
                Action::Fill(on) => (if on { "填充" } else { "描边" }, style.filled == on),
                Action::Cancel => ("取消", false),
                Action::Confirm => ("完成", true),
                _ => continue,
            };
            paint_button(dc, fonts, dpi, text, r, active, false);
        }
    }
}
