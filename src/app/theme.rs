use std::ptr;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT,
    DT_NOPREFIX, DT_SINGLELINE, DeleteDC, DeleteObject, DrawTextW, Ellipse, FF_SWISS, FillRect,
    GetStockObject, HBITMAP, HDC, HFONT, LineTo, MoveToEx, NULL_PEN, OUT_DEFAULT_PRECIS,
    PS_SOLID, RoundRect, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// 将 RGB 转为 Win32 COLORREF (0x00BBGGRR)。
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub const BG_WINDOW: u32 = rgb(248, 249, 250);
pub const BG_SURFACE: u32 = rgb(255, 255, 255);
pub const BG_HOVER: u32 = rgb(241, 243, 245);
pub const BG_SELECTED: u32 = rgb(233, 236, 239);
pub const BG_BADGE: u32 = rgb(241, 243, 245);
pub const BG_DANGER: u32 = rgb(254, 242, 242);

pub const BORDER_LIGHT: u32 = rgb(229, 231, 235);
pub const BORDER_STRONG: u32 = rgb(209, 213, 219);
pub const BORDER_FOCUS: u32 = rgb(24, 24, 27);

pub const TEXT_PRIMARY: u32 = rgb(24, 24, 27);
pub const TEXT_SECONDARY: u32 = rgb(107, 114, 128);
pub const TEXT_MUTED: u32 = rgb(156, 163, 175);
pub const TEXT_DANGER: u32 = rgb(185, 28, 28);

pub const ACCENT: u32 = rgb(24, 24, 27);
pub const ACCENT_HOVER: u32 = rgb(39, 39, 42);
pub const ACCENT_TEXT: u32 = rgb(255, 255, 255);

pub const STATUS_ON: u32 = rgb(16, 185, 129);
pub const STATUS_OFF: u32 = rgb(209, 213, 219);
pub const TOGGLE_OFF: u32 = rgb(209, 213, 219);
pub const SCROLLBAR_THUMB: u32 = rgb(203, 213, 225);

/// 将逻辑像素按窗口 DPI 缩放为物理像素。
pub fn scale(logical_px: i32, dpi: u32) -> i32 {
    (logical_px * dpi as i32 + 48) / 96
}

/// 窗口按当前 DPI 缓存的字体集合，Drop 时自动释放 GDI 句柄。
pub struct FontSet {
    pub title: HFONT,
    pub body: HFONT,
    pub body_bold: HFONT,
    pub caption: HFONT,
    pub badge: HFONT,
}

impl FontSet {
    pub fn new(dpi: u32) -> Self {
        Self {
            title: create_ui_font(scale(16, dpi), 600),
            body: create_ui_font(scale(14, dpi), 400),
            body_bold: create_ui_font(scale(14, dpi), 600),
            caption: create_ui_font(scale(12, dpi), 400),
            badge: create_ui_font(scale(11, dpi), 500),
        }
    }
}

impl Drop for FontSet {
    fn drop(&mut self) {
        // SAFETY: 所有字体均由本结构体通过 CreateFontW 创建且未在其他地方释放。
        unsafe {
            for f in [self.title, self.body, self.body_bold, self.caption, self.badge] {
                if !f.is_null() {
                    DeleteObject(f as _);
                }
            }
        }
    }
}

fn create_ui_font(pixel_height: i32, weight: i32) -> HFONT {
    let mut face = [0u16; 32];
    for (dst, src) in face.iter_mut().zip("Microsoft YaHei UI".encode_utf16()) {
        *dst = src;
    }

    // SAFETY: 传入静态合法字体名称与参数，由调用方在 Drop 中释放。
    unsafe {
        CreateFontW(
            -pixel_height.max(10),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            (DEFAULT_PITCH | FF_SWISS) as u32,
            face.as_ptr(),
        )
    }
}

/// 离屏双缓冲绘图画布，消除滚动与悬停闪烁。
pub struct DoubleBuffer {
    pub hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: *mut core::ffi::c_void,
    width: i32,
    height: i32,
}

impl DoubleBuffer {
    pub fn new(target_hdc: HDC, width: i32, height: i32) -> Option<Self> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: 基于有效的目标设备上下文创建兼容内存 DC 与位图。
        unsafe {
            let mem_dc = CreateCompatibleDC(target_hdc);
            if mem_dc.is_null() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(target_hdc, w, h);
            if bitmap.is_null() {
                DeleteDC(mem_dc);
                return None;
            }
            let old_bitmap = SelectObject(mem_dc, bitmap as _);
            SetBkMode(mem_dc, TRANSPARENT as i32);
            Some(Self {
                hdc: mem_dc,
                bitmap,
                old_bitmap,
                width: w,
                height: h,
            })
        }
    }

    pub fn present(self, target_hdc: HDC) {
        // SAFETY: 源与目标 DC 均有效，完成后在 Drop 中还原并销毁资源。
        unsafe {
            BitBlt(
                target_hdc,
                0,
                0,
                self.width,
                self.height,
                self.hdc,
                0,
                0,
                SRCCOPY,
            );
        }
    }
}

impl Drop for DoubleBuffer {
    fn drop(&mut self) {
        // SAFETY: 先恢复旧位图再销毁兼容位图与内存 DC，避免 GDI 泄漏。
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            DeleteObject(self.bitmap as _);
            DeleteDC(self.hdc);
        }
    }
}

pub fn fill_rect(hdc: HDC, rect: RECT, color: u32) {
    // SAFETY: 临时画刷在 FillRect 完成后立即释放。
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(hdc, &rect, brush);
        DeleteObject(brush as _);
    }
}

pub fn fill_round_rect(
    hdc: HDC,
    rect: RECT,
    radius: i32,
    fill_color: u32,
    border_color: Option<u32>,
) {
    // SAFETY: 临时画笔与画刷使用后立即还原旧对象并释放。
    unsafe {
        let brush = CreateSolidBrush(fill_color);
        let old_brush = SelectObject(hdc, brush as _);
        let (pen, owns_pen) = match border_color {
            Some(c) => (CreatePen(PS_SOLID as i32, 1, c) as *mut core::ffi::c_void, true),
            None => (GetStockObject(NULL_PEN as i32), false),
        };
        let old_pen = SelectObject(hdc, pen);
        let dia = (radius * 2).max(2);
        RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, dia, dia);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        if owns_pen {
            DeleteObject(pen);
        }
        DeleteObject(brush as _);
    }
}

pub fn draw_line(hdc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, color: u32) {
    // SAFETY: 临时画笔绘制后立即恢复旧对象并销毁。
    unsafe {
        let pen = CreatePen(PS_SOLID as i32, 1, color);
        let old_pen = SelectObject(hdc, pen as _);
        MoveToEx(hdc, x1, y1, ptr::null_mut());
        LineTo(hdc, x2, y2);
        SelectObject(hdc, old_pen);
        DeleteObject(pen as _);
    }
}

pub fn draw_circle(hdc: HDC, cx: i32, cy: i32, radius: i32, color: u32) {
    // SAFETY: 绘制实心圆后立即还原并释放 GDI 对象。
    unsafe {
        let brush = CreateSolidBrush(color);
        let old_brush = SelectObject(hdc, brush as _);
        let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN as i32));
        Ellipse(hdc, cx - radius, cy - radius, cx + radius + 1, cy + radius + 1);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(brush as _);
    }
}

pub fn draw_text(hdc: HDC, text: &str, mut rect: RECT, font: HFONT, color: u32, flags: u32) {
    // 空 Vec 的占位地址不可交给 DrawTextW。
    if text.is_empty() {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: 选入有效字体、绘制宽字符串后立即恢复原字体。
    unsafe {
        let old_font = SelectObject(hdc, font as _);
        SetTextColor(hdc, color);
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rect,
            flags | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
}

pub fn measure_text_width(hdc: HDC, text: &str, font: HFONT) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: 使用 DT_CALCRECT 仅计算文本宽度。
    unsafe {
        let old_font = SelectObject(hdc, font as _);
        DrawTextW(
            hdc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rect,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(hdc, old_font);
    }
    rect.right - rect.left
}

/// 绘制极简圆角滑动开关。
pub fn draw_toggle(hdc: HDC, rect: RECT, on: bool, dpi: u32) {
    let h = (rect.bottom - rect.top).max(12);
    let track_color = if on { ACCENT } else { TOGGLE_OFF };
    fill_round_rect(hdc, rect, h / 2, track_color, None);

    let pad = scale(3, dpi).max(2);
    let knob_d = (h - pad * 2).max(6);
    let knob_x = if on {
        rect.right - pad - knob_d
    } else {
        rect.left + pad
    };
    let knob_y = rect.top + pad;
    let knob_rect = RECT {
        left: knob_x,
        top: knob_y,
        right: knob_x + knob_d,
        bottom: knob_y + knob_d,
    };
    fill_round_rect(hdc, knob_rect, knob_d / 2, BG_SURFACE, None);
}

/// 在内存中直接合成 32x32 极简图标，无需任何外部 `.ico` 文件依赖。
pub fn create_app_icon() -> HICON {
    const SIZE: usize = 32;
    let mut pixels = vec![0u32; SIZE * SIZE];

    for y in 0..SIZE {
        for x in 0..SIZE {
            // 深炭黑圆角底板（四象限极简工具箱网格意象）
            let fx = x as f32 + 0.5 - 16.0;
            let fy = y as f32 + 0.5 - 16.0;
            let half = 13.5_f32;
            let radius = 6.5_f32;
            let qx = fx.abs() - (half - radius);
            let qy = fy.abs() - (half - radius);
            let dist = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - radius;

            if dist <= 0.6 {
                let alpha = if dist <= -0.5 {
                    255u32
                } else {
                    (((0.6 - dist) / 1.1).clamp(0.0, 1.0) * 255.0) as u32
                };

                // 中心 2x2 极简白色几何块，代表一体化多模块工具集
                let in_tl = (8..=14).contains(&x) && (8..=14).contains(&y);
                let in_tr = (17..=23).contains(&x) && (8..=14).contains(&y);
                let in_bl = (8..=14).contains(&x) && (17..=23).contains(&y);
                let in_br = (17..=23).contains(&x) && (17..=23).contains(&y);

                let (r, g, b) = if in_tl || in_bl || in_br {
                    (250u32, 250u32, 250u32)
                } else if in_tr {
                    // 右上角微点缀翠绿，呼应极简状态点
                    (52u32, 211u32, 153u32)
                } else {
                    (24u32, 24u32, 27u32)
                };

                // BGRA（顶行优先）
                pixels[y * SIZE + x] = (alpha << 24) | (r << 16) | (g << 8) | b;
            }
        }
    }

    icon_from_pixels(SIZE, &pixels)
}

/// 从自顶向下的方形 BGRA 像素创建图标。调用方负责 DestroyIcon。
pub(crate) fn icon_from_pixels(size: usize, pixels: &[u32]) -> HICON {
    if size == 0 || size > i32::MAX as usize || pixels.len() != size * size {
        return ptr::null_mut();
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    };

    // SAFETY: 创建临时 32 位 DIB 与掩码位图合成 HICON，随后立即释放位图句柄。
    unsafe {
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let color_bmp = CreateDIBSection(
            ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            ptr::null_mut(),
            0,
        );
        if color_bmp.is_null() || bits.is_null() {
            return ptr::null_mut();
        }
        ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, pixels.len());

        let mask_bmp = CreateBitmap(size as i32, size as i32, 1, 1, ptr::null());
        if mask_bmp.is_null() {
            DeleteObject(color_bmp as _);
            return ptr::null_mut();
        }
        let icon_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&icon_info);

        DeleteObject(color_bmp as _);
        DeleteObject(mask_bmp as _);
        hicon
    }
}

pub fn pt_in_rect(rect: RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}
