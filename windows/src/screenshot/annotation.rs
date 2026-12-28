//! 文字标注使用原生输入法。预览、贴图和导出共用原图分辨率的透明字形。
use super::{
    output::Image,
    overlay::{cleanup_surface, create_dib_surface},
    palette::Style,
};
use crate::app::{
    theme::{draw_text, rgb},
    ui::{module_handle, set_window_text},
};
use std::{ptr, slice};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETSEL},
            Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN},
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub(super) const INPUT: i32 = 812;
pub(super) const FINISH: u32 = WM_APP + 91;
pub(super) const INPUT_BG: u32 = rgb(45, 48, 53);

pub(super) fn input_colors(dc: HDC) -> LRESULT {
    unsafe {
        SetTextColor(dc, super::toolbar::BAR_TEXT);
        SetBkColor(dc, INPUT_BG);
        SetDCBrushColor(dc, INPUT_BG);
        GetStockObject(DC_BRUSH) as isize
    }
}

unsafe extern "system" fn edit_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        if msg == WM_KEYDOWN
            && (matches!(wp as u16, VK_RETURN | VK_ESCAPE)
                || (wp == 0x53 && GetKeyState(VK_CONTROL as i32) < 0))
        {
            PostMessageW(GetParent(h), FINISH, wp, h as isize);
            return 0;
        }
        if msg == WM_CHAR && matches!(wp as u16, VK_RETURN | VK_ESCAPE) {
            return 0;
        }
        if msg == WM_KEYDOWN && wp == 0x41 && GetKeyState(VK_CONTROL as i32) < 0 {
            SendMessageW(h, EM_SETSEL, 0, -1);
            return 0;
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}

pub(super) fn show_input(parent: HWND, area: RECT, font: HFONT, initial: &str) -> bool {
    unsafe {
        let h = CreateWindowExW(
            0,
            w!("EDIT"),
            ptr::null(),
            WS_CHILD | ES_AUTOHSCROLL as u32,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            parent,
            INPUT as HMENU,
            module_handle(),
            ptr::null(),
        );
        if h.is_null() {
            return false;
        }
        if SetWindowSubclass(h, Some(edit_proc), 1, 0) == 0 {
            DestroyWindow(h);
            return false;
        }
        SendMessageW(h, WM_SETFONT, font as usize, 0);
        SendMessageW(h, EM_SETLIMITTEXT, 256, 0);
        SendMessageW(h, EM_SETCUEBANNER, 1, w!("输入文字，Enter 完成") as isize);
        set_window_text(h, initial);
        SendMessageW(h, EM_SETSEL, 0, -1);
        ShowWindow(h, SW_SHOW);
        SetFocus(h);
        true
    }
}

pub(super) struct Label {
    pub text: String,
    pub width: i32,
    pub height: i32,
    pub clipped: bool,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}

impl Drop for Label {
    fn drop(&mut self) {
        unsafe { cleanup_surface(self.dc, self.bitmap, self.old) }
    }
}

impl Label {
    pub fn new(text: &str, style: Style, px: i32, max_width: i32, max_height: i32) -> Option<Self> {
        if text.trim().is_empty() || max_width < 1 || max_height < 1 {
            return None;
        }
        unsafe {
            let font = CreateFontIndirectW(&style.font(px));
            if font.is_null() {
                return None;
            }
            let dc = GetDC(ptr::null_mut());
            if dc.is_null() {
                DeleteObject(font);
                return None;
            }
            let old_font = SelectObject(dc, font);
            let mut area: RECT = std::mem::zeroed();
            let wide: Vec<_> = text.encode_utf16().collect();
            DrawTextW(
                dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut area,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            let limit = max_width.min(16384);
            let wrap = area.right > limit;
            let flags = if wrap { DT_WORDBREAK } else { DT_SINGLELINE };
            if wrap {
                area.right = limit;
                area.bottom = 0;
                DrawTextW(
                    dc,
                    wide.as_ptr(),
                    wide.len() as i32,
                    &mut area,
                    DT_CALCRECT | flags | DT_NOPREFIX,
                );
            }
            SelectObject(dc, old_font);
            ReleaseDC(ptr::null_mut(), dc);
            let width = if wrap {
                limit
            } else {
                (area.right + 2).clamp(1, limit)
            };
            // 限制缩略长图上单个标注的位图大小，避免一次粘贴分配整张长图。
            let height = area
                .bottom
                .clamp(1, max_height.min(4 * 1024 * 1024 / width));
            let Some((dc, bitmap, old, bits)) = create_dib_surface(ptr::null_mut(), width, height)
            else {
                DeleteObject(font);
                return None;
            };
            let label = Self {
                text: text.into(),
                width,
                height,
                clipped: area.right > width || area.bottom > height,
                dc,
                bitmap,
                old,
                bits,
            };
            PatBlt(dc, 0, 0, width, height, BLACKNESS);
            SetBkMode(dc, TRANSPARENT as i32);
            area.right = width;
            area.bottom = height;
            draw_text(dc, text, area, font, rgb(255, 255, 255), flags);
            DeleteObject(font);
            GdiFlush();
            // 灰度抗锯齿覆盖率转预乘 BGRA，避免深浅背景切换时出现色边。
            let [r, g, b, _] = style.color.to_le_bytes();
            for pixel in slice::from_raw_parts_mut(bits, (width * height * 4) as usize)
                .as_chunks_mut::<4>()
                .0
            {
                let a = pixel[1];
                let mix = |c: u8| ((c as u16 * a as u16 + 127) / 255) as u8;
                pixel.copy_from_slice(&[mix(b), mix(g), mix(r), a]);
            }
            Some(label)
        }
    }
    pub fn paint(&self, dc: HDC, rect: RECT) {
        unsafe {
            GdiAlphaBlend(
                dc,
                rect.left,
                rect.top,
                rect.right - rect.left + 1,
                rect.bottom - rect.top + 1,
                self.dc,
                0,
                0,
                self.width,
                self.height,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            );
        }
    }
    pub fn apply(&self, image: &mut Image, x: i32, y: i32) {
        if x < 0
            || y < 0
            || x + self.width > image.width
            || y + self.height > image.height
            || image.validate().is_err()
        {
            return;
        }
        // 位图由当前标注持有，初始化完成后只读。
        let bytes =
            unsafe { slice::from_raw_parts(self.bits, (self.width * self.height * 4) as usize) };
        for (i, row) in bytes.chunks_exact(self.width as usize * 4).enumerate() {
            let start = ((y as usize + i) * image.width as usize + x as usize) * 4;
            for (src, dst) in row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(image.pixels[start..].as_chunks_mut::<4>().0)
            {
                if src[3] == 0 {
                    continue;
                }
                for c in 0..3 {
                    dst[c] = src[c] + ((dst[c] as u16 * (255 - src[3] as u16) + 127) / 255) as u8;
                }
                dst[3] = 255;
            }
        }
    }
}
