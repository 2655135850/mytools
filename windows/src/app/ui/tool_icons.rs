//! 内置工具和快捷启动共用行图标。每个窗口按自身 DPI 绘制并持有图标句柄。
use crate::app::theme::{draw_circle, fill_rect, fill_round_rect, rgb, scale};
use crate::file_search::SearchIcon;
use std::{cell::OnceCell, ptr};
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::Gdi::HDC,
    UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON},
};

const SIZE: i32 = 28;

#[derive(Default)]
pub(super) struct ToolIcons {
    search: OnceCell<SearchIcon>,
    todo: OnceCell<HICON>,
}

impl Drop for ToolIcons {
    fn drop(&mut self) {
        if let Some(icon) = self.todo.take().filter(|h| !h.is_null()) {
            unsafe { DestroyIcon(icon) };
        }
    }
}

impl ToolIcons {
    pub(super) fn bounds(row: RECT, dpi: u32) -> RECT {
        let size = scale(SIZE, dpi);
        let left = row.left + scale(14, dpi);
        let top = row.top + (row.bottom - row.top - size) / 2;
        RECT {
            left,
            top,
            right: left + size,
            bottom: top + size,
        }
    }

    #[cfg(test)]
    pub(super) fn sample(dc: HDC, icon: RECT) -> Vec<u32> {
        use crate::app::theme::{BG_SELECTED, BG_SURFACE, STATUS_OFF, STATUS_ON};
        use windows_sys::Win32::Graphics::Gdi::GetPixel;

        // 忽略行背景和状态点，只比较图标本身的颜色。
        let mut pixels = Vec::new();
        for y in icon.top..icon.bottom {
            for x in icon.left..icon.right {
                let color = unsafe { GetPixel(dc, x, y) };
                if !matches!(color, BG_SURFACE | BG_SELECTED | STATUS_ON | STATUS_OFF) {
                    pixels.push(color);
                }
            }
        }
        pixels
    }

    pub(super) fn draw(&self, dc: HDC, id: &str, row: RECT, dpi: u32) -> RECT {
        let bounds = Self::bounds(row, dpi);
        let (x, y) = (bounds.left, bounds.top);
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
            "mouse_actions" => {
                let slate = rgb(52, 73, 105);
                block(4, 1, 24, 27, 10, slate);
                block(6, 3, 22, 25, 8, rgb(223, 235, 252));
                block(13, 2, 15, 14, 0, slate);
                block(5, 13, 23, 15, 0, slate);
                block(11, 5, 17, 12, 3, slate);
                block(13, 6, 15, 10, 0, rgb(254, 174, 66));
                block(3, 10, 6, 17, 1, rgb(42, 117, 223));
            }
            "ai" => {
                let coral = rgb(219, 82, 70);
                block(13, 4, 15, 10, 0, coral);
                draw_circle(dc, x + s(14), y + s(3), s(2), coral);
                block(0, 13, 28, 20, 2, rgb(168, 55, 61));
                block(3, 8, 25, 25, 5, coral);
                block(6, 11, 22, 20, 4, white);
                for left in [10, 16] {
                    block(left, 13, left + 3, 18, 1, rgb(90, 44, 67));
                }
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
            "window_manager" => {
                let blue = rgb(57, 94, 201);
                block(0, 3, 28, 25, 4, blue);
                block(9, 6, 25, 22, 2, white);
                for y in [6, 12, 18] {
                    block(3, y, 7, y + 4, 1, rgb(140, 237, 225));
                }
            }
            "lan_transfer" => {
                let blue = rgb(39, 107, 194);
                block(13, 8, 15, 16, 0, blue);
                block(5, 14, 23, 16, 0, blue);
                block(8, 1, 20, 10, 3, blue);
                block(11, 4, 17, 7, 1, white);
                for left in [0, 16] {
                    block(left + 5, 15, left + 7, 20, 0, blue);
                    block(left, 18, left + 12, 27, 3, rgb(11, 149, 131));
                    block(left + 3, 21, left + 9, 24, 1, white);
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
        bounds
    }
}
