//! 文件搜索使用独立的窗口图标。标题栏与剪贴板沿用同一套字号、边距和浅色分隔线。
use crate::app::theme::*;
use std::path::Path;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{DT_END_ELLIPSIS, DT_LEFT, DT_PATH_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, HDC},
    UI::WindowsAndMessaging::*,
};

pub(super) const HEIGHT: i32 = 48;
pub(super) const CLEAR_FOLDER: u32 = 1;
const COMMANDS: [u32; 3] = [SC_MINIMIZE, SC_MAXIMIZE, SC_CLOSE];

// 以 32 为设计尺寸，在每个目标像素内采样 4×4 次，边缘按预乘透明度写入图标。
fn icon(size: i32) -> HICON {
    let mut pixels = Vec::with_capacity((size * size) as usize);
    let unit = 8.0 / size as f32;
    for y in 0..size {
        for x in 0..size {
            let mut sum = [0u32; 4];
            for j in 0..4 {
                for i in 0..4 {
                    let x = ((4 * x + i) as f32 + 0.5) * unit;
                    let y = ((4 * y + j) as f32 + 0.5) * unit;
                    let circle = (x - 19.).hypot(y - 18.);
                    let t = ((x + y - 37.) * 0.5).clamp(5., 10.);
                    let handle = (x - 19. - t).hypot(y - 18. - t);
                    let round = |l: f32, top: f32, r: f32, b: f32, radius: f32| {
                        (x - x.clamp(l + radius, r - radius))
                            .hypot(y - y.clamp(top + radius, b - radius))
                            <= radius
                    };
                    let rgb = if circle < 5.0 {
                        [235, 247, 255]
                    } else if circle < 7.7 || handle < 2.0 {
                        [32, 87, 179]
                    } else if circle < 8.6 || handle < 2.8 {
                        [255, 255, 255]
                    } else if round(1., 10., 29., 26., 3.) {
                        [255, (216. - (y - 10.) * 2.5) as u32, 79]
                    } else if round(1., 4., 14., 16., 3.) || round(1., 7., 29., 23., 3.) {
                        [234, 145, 28]
                    } else {
                        continue;
                    };
                    sum[0] += rgb[2];
                    sum[1] += rgb[1];
                    sum[2] += rgb[0];
                    sum[3] += 255;
                }
            }
            pixels.push(u32::from_le_bytes(sum.map(|c| ((c + 8) / 16) as u8)));
        }
    }
    icon_from_pixels(size as usize, &pixels)
}

pub(crate) struct SearchIcon {
    handle: HICON,
    size: i32,
}

impl SearchIcon {
    pub fn new(size: i32) -> Self {
        Self {
            handle: icon(size),
            size,
        }
    }

    pub fn draw(&self, dc: HDC, x: i32, y: i32) {
        unsafe {
            DrawIconEx(
                dc,
                x,
                y,
                self.handle,
                self.size,
                self.size,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            );
        }
    }
}

impl Drop for SearchIcon {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                DestroyIcon(self.handle);
            }
        }
    }
}

pub(super) struct Caption {
    icons: [SearchIcon; 3],
    dpi: u32,
    pub hot: Option<u32>,
    pub pressed: Option<u32>,
}

impl Caption {
    pub fn attach(hwnd: HWND, dpi: u32) -> Self {
        let icons = [16, 24, 32].map(|size| SearchIcon::new(scale(size, dpi)));
        // 使用窗口级图标，重建窗口或跨屏时不会留下指向过期句柄的窗口类。
        unsafe {
            SendMessageW(
                hwnd,
                WM_SETICON,
                ICON_SMALL as usize,
                icons[0].handle as isize,
            );
            SendMessageW(
                hwnd,
                WM_SETICON,
                ICON_BIG as usize,
                icons[2].handle as isize,
            );
        }
        Self {
            dpi,
            icons,
            hot: None,
            pressed: None,
        }
    }

    fn folder_tag(&self, w: i32) -> RECT {
        let s = |n| scale(n, self.dpi);
        RECT {
            left: s(232),
            right: (w - s(146)).min(s(740)),
            top: s(9),
            bottom: s(39),
        }
    }

    fn buttons(&self, w: i32, scoped: bool) -> impl Iterator<Item = (u32, RECT)> + '_ {
        let s = |n| scale(n, self.dpi);
        let tag = self.folder_tag(w);
        COMMANDS
            .into_iter()
            .enumerate()
            .map(move |(i, cmd)| {
                let right = w - s(10 + (2 - i as i32) * 39);
                (
                    cmd,
                    RECT {
                        left: right - s(36),
                        right,
                        top: s(9),
                        bottom: s(39),
                    },
                )
            })
            .chain(scoped.then_some((
                CLEAR_FOLDER,
                RECT {
                    left: tag.right - s(30),
                    ..tag
                },
            )))
    }

    pub fn button(&self, w: i32, pt: POINT, scoped: bool) -> Option<u32> {
        self.buttons(w, scoped)
            .find(|(_, r)| pt_in_rect(*r, pt.x, pt.y))
            .map(|(cmd, _)| cmd)
    }

    pub fn hit(&self, area: RECT, pt: POINT, maximized: bool, scoped: bool) -> u32 {
        if !maximized {
            let edge = scale(5, self.dpi);
            let left = pt.x < edge;
            let right = pt.x >= area.right - edge;
            if pt.y < edge {
                return if left {
                    HTTOPLEFT
                } else if right {
                    HTTOPRIGHT
                } else {
                    HTTOP
                };
            }
            if pt.y >= area.bottom - edge {
                return if left {
                    HTBOTTOMLEFT
                } else if right {
                    HTBOTTOMRIGHT
                } else {
                    HTBOTTOM
                };
            }
            if left {
                return HTLEFT;
            }
            if right {
                return HTRIGHT;
            }
        }
        if pt.y < scale(HEIGHT, self.dpi) && self.button(area.right, pt, scoped).is_none() {
            HTCAPTION
        } else {
            HTCLIENT
        }
    }

    pub fn draw(
        &self,
        dc: HDC,
        w: i32,
        fonts: &FontSet,
        count: Option<usize>,
        folder: Option<&Path>,
        maximized: bool,
    ) {
        let s = |n| scale(n, self.dpi);
        let h = s(HEIGHT);
        self.icons[1].draw(dc, s(16), (h - self.icons[1].size) / 2);
        let flags = DT_LEFT | DT_SINGLELINE | DT_VCENTER;
        let title = RECT {
            left: s(48),
            top: 0,
            right: s(122),
            bottom: h,
        };
        draw_text(dc, "文件搜索", title, fonts.title, TEXT_PRIMARY, flags);
        if let Some(n) = count {
            let mut number = n.to_string();
            for pos in (1..number.len()).rev().skip(2).step_by(3) {
                number.insert(pos, ',');
            }
            draw_text(
                dc,
                &format!("{number} 项"),
                RECT {
                    left: s(125),
                    right: if folder.is_some() { s(228) } else { w - s(138) },
                    ..title
                },
                fonts.caption,
                TEXT_SECONDARY,
                flags,
            );
        }
        if let Some(path) = folder {
            let r = self.folder_tag(w);
            fill_round_rect(dc, r, s(7), rgb(232, 241, 255), None);
            let ink = rgb(27, 72, 143);
            draw_text(
                dc,
                "范围",
                RECT {
                    left: r.left + s(10),
                    ..r
                },
                fonts.caption,
                ink,
                flags,
            );
            draw_text(
                dc,
                &path.to_string_lossy(),
                RECT {
                    left: r.left + s(44),
                    right: r.right - s(32),
                    ..r
                },
                fonts.caption,
                ink,
                flags | DT_PATH_ELLIPSIS | DT_END_ELLIPSIS,
            );
        }
        for (cmd, r) in self.buttons(w, folder.is_some()) {
            let hover = self.hot == Some(cmd);
            if hover {
                let bg = if cmd == SC_CLOSE {
                    BG_DANGER
                } else if self.pressed == Some(cmd) {
                    BG_SELECTED
                } else {
                    BG_HOVER
                };
                fill_round_rect(dc, r, s(6), bg, None);
            }
            let color = if hover && cmd == SC_CLOSE {
                TEXT_DANGER
            } else {
                TEXT_SECONDARY
            };
            let x = (r.left + r.right) / 2;
            let y = (r.top + r.bottom) / 2;
            let d = s(5);
            let line = |x1, y1, x2, y2| draw_line(dc, x1, y1, x2, y2, color);
            let square = |x, y, d| {
                line(x - d, y - d, x + d, y - d);
                line(x + d, y - d, x + d, y + d);
                line(x + d, y + d, x - d, y + d);
                line(x - d, y + d, x - d, y - d);
            };
            match cmd {
                SC_CLOSE | CLEAR_FOLDER => {
                    line(x - d, y - d, x + d + 1, y + d + 1);
                    line(x - d, y + d, x + d + 1, y - d - 1);
                }
                SC_MAXIMIZE if maximized => {
                    square(x - s(1), y + s(1), s(4));
                    line(x - s(3), y - s(5), x + d, y - s(5));
                    line(x + d, y - s(5), x + d, y + s(3));
                }
                SC_MAXIMIZE => square(x, y, d),
                _ => line(x - d, y, x + d + 1, y),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caption_controls_do_not_intercept_drag_or_resize() {
        for dpi in [96, 120, 144, 192] {
            let s = |n| scale(n, dpi);
            let caption = Caption {
                dpi,
                icons: std::array::from_fn(|_| SearchIcon {
                    handle: std::ptr::null_mut(),
                    size: 0,
                }),
                hot: None,
                pressed: None,
            };
            let area = RECT {
                left: 0,
                top: 0,
                right: s(710),
                bottom: s(335),
            };
            let hit = |x, y, max| caption.hit(area, POINT { x: s(x), y: s(y) }, max, false);
            assert_eq!(hit(320, 22, false), HTCAPTION);
            assert_eq!(hit(320, 60, false), HTCLIENT);
            assert_eq!(hit(1, 1, false), HTTOPLEFT);
            assert_eq!(hit(709, 334, false), HTBOTTOMRIGHT);
            assert_eq!(hit(709, 334, true), HTCLIENT);
            let tag = caption.folder_tag(area.right);
            let x = POINT {
                x: tag.right - s(15),
                y: s(24),
            };
            assert_eq!(caption.hit(area, x, false, false), HTCAPTION);
            assert_eq!(caption.button(area.right, x, true), Some(CLEAR_FOLDER));
            assert_eq!(
                caption.hit(
                    area,
                    POINT {
                        x: tag.left + s(12),
                        y: x.y
                    },
                    false,
                    true
                ),
                HTCAPTION
            );
            for (cmd, r) in caption.buttons(area.right, true) {
                let pt = POINT {
                    x: (r.left + r.right) / 2,
                    y: (r.top + r.bottom) / 2,
                };
                assert_eq!(caption.hit(area, pt, false, true), HTCLIENT);
                assert_eq!(caption.button(area.right, pt, true), Some(cmd));
            }
        }
    }
}
