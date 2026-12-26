//! 快捷启动行图标。复用工具窗口的图标，其余按窗口 DPI 就地绘制。
use crate::app::theme::{draw_circle, fill_rect, fill_round_rect, rgb, scale};
use crate::file_search::SearchIcon;
use std::{cell::OnceCell, ptr};
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::Gdi::HDC,
    UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON},
};

pub(super) const SIZE: i32 = 28;

#[derive(Default)]
pub(super) struct QuickIcons {
    search: OnceCell<SearchIcon>,
    todo: OnceCell<HICON>,
}

impl Drop for QuickIcons {
    fn drop(&mut self) {
        if let Some(icon) = self.todo.take().filter(|h| !h.is_null()) {
            unsafe { DestroyIcon(icon) };
        }
    }
}

impl QuickIcons {
    pub(super) fn draw(&self, dc: HDC, id: &str, x: i32, y: i32, dpi: u32) {
        let s = |v| scale(v, dpi);
        let size = s(SIZE);
        let block = |l, t, r, b, radius, color| {
            let rect = RECT {
                left: x + s(l),
                top: y + s(t),
                right: x + s(r),
                bottom: y + s(b),
            };
            if radius == 0 {
                fill_rect(dc, rect, color);
            } else {
                fill_round_rect(dc, rect, s(radius), color, None);
            }
        };
        let white = rgb(255, 255, 255);
        match id {
            "screenshot" => {
                let blue = rgb(38, 112, 221);
                block(8, 3, 20, 11, 3, blue);
                block(1, 7, 27, 25, 4, blue);
                draw_circle(dc, x + s(14), y + s(15), s(6), white);
                draw_circle(dc, x + s(14), y + s(15), s(4), rgb(20, 77, 168));
                block(22, 10, 24, 12, 0, white);
            }
            "clipboard_history" => {
                let violet = rgb(116, 87, 203);
                block(3, 3, 25, 27, 4, violet);
                block(6, 6, 22, 24, 2, white);
                block(9, 1, 19, 8, 2, rgb(81, 55, 156));
                block(12, 3, 16, 5, 0, white);
                for (top, right) in [(11, 20), (15, 20), (19, 16)] {
                    block(9, top, right, top + 2, 0, violet);
                }
            }
            "file_search" => self
                .search
                .get_or_init(|| SearchIcon::new(size))
                .draw(dc, x, y),
            "memory_cleaner" => {
                for left in [2, 6, 10, 16, 20, 24] {
                    block(left, 18, left + 2, 22, 0, rgb(219, 151, 33));
                }
                block(0, 5, 28, 20, 3, rgb(18, 151, 159));
                for left in [3, 11, 19] {
                    block(left, 8, left + 6, 17, 1, rgb(16, 65, 84));
                    block(left + 1, 9, left + 5, 10, 0, rgb(121, 204, 207));
                }
            }
            "todo" => {
                let icon = *self.todo.get_or_init(|| crate::todo::create_icon(size));
                unsafe { DrawIconEx(dc, x, y, icon, size, size, 0, ptr::null_mut(), DI_NORMAL) };
            }
            _ => {
                for left in [3, 15] {
                    for top in [3, 15] {
                        block(left, top, left + 10, top + 10, 3, rgb(95, 110, 137));
                    }
                }
            }
        }
    }
}
