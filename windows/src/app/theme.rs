use std::ptr;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DC_BRUSH, DC_PEN, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CALCRECT, DT_NOPREFIX,
    DT_SINGLELINE, DeleteDC, DeleteObject, DrawTextW, Ellipse, FF_SWISS, FillRect, GetStockObject,
    HBITMAP, HDC, HFONT, LineTo, MoveToEx, NULL_PEN, OUT_DEFAULT_PRECIS, RoundRect, SRCCOPY,
    SelectObject, SetBkMode, SetDCBrushColor, SetDCPenColor, SetTextColor, TRANSPARENT,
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
    // 系统画刷和画笔由 GDI 管理，绘制后恢复调用方的颜色和选中对象。
    unsafe {
        let old_color = SetDCBrushColor(hdc, color);
        FillRect(hdc, &rect, GetStockObject(DC_BRUSH));
        SetDCBrushColor(hdc, old_color);
    }
}

pub fn fill_round_rect(
    hdc: HDC,
    rect: RECT,
    radius: i32,
    fill_color: u32,
    border_color: Option<u32>,
) {
    unsafe {
        let old_brush = SelectObject(hdc, GetStockObject(DC_BRUSH));
        let old_fill = SetDCBrushColor(hdc, fill_color);
        let pen = if border_color.is_some() {
            DC_PEN
        } else {
            NULL_PEN
        };
        let old_pen = SelectObject(hdc, GetStockObject(pen));
        let old_border = border_color.map(|color| SetDCPenColor(hdc, color));
        let dia = (radius * 2).max(2);
        RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, dia, dia);
        if let Some(color) = old_border {
            SetDCPenColor(hdc, color);
        }
        SetDCBrushColor(hdc, old_fill);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
    }
}

pub fn draw_line(hdc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, color: u32) {
    unsafe {
        let old_pen = SelectObject(hdc, GetStockObject(DC_PEN));
        let old_color = SetDCPenColor(hdc, color);
        MoveToEx(hdc, x1, y1, ptr::null_mut());
        LineTo(hdc, x2, y2);
        SetDCPenColor(hdc, old_color);
        SelectObject(hdc, old_pen);
    }
}

pub fn draw_circle(hdc: HDC, cx: i32, cy: i32, radius: i32, color: u32) {
    unsafe {
        let old_brush = SelectObject(hdc, GetStockObject(DC_BRUSH));
        let old_color = SetDCBrushColor(hdc, color);
        let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
        Ellipse(
            hdc,
            cx - radius,
            cy - radius,
            cx + radius + 1,
            cy + radius + 1,
        );
        SetDCBrushColor(hdc, old_color);
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
    }
}

#[test]
fn drawing_restores_the_callers_brush_pen_and_colors() {
    use windows_sys::Win32::Graphics::Gdi::{
        GetCurrentObject, GetDC, GetDCBrushColor, GetDCPenColor, GetPixel, OBJ_BRUSH, OBJ_PEN,
        ReleaseDC,
    };
    unsafe {
        let screen = GetDC(ptr::null_mut());
        let buffer = DoubleBuffer::new(screen, 32, 32).unwrap();
        ReleaseDC(ptr::null_mut(), screen);
        let dc = buffer.hdc;
        SetDCBrushColor(dc, rgb(14, 24, 34));
        SetDCPenColor(dc, rgb(45, 55, 65));
        let state = || {
            (
                GetCurrentObject(dc, OBJ_BRUSH as u32),
                GetCurrentObject(dc, OBJ_PEN as u32),
                GetDCBrushColor(dc),
                GetDCPenColor(dc),
            )
        };
        let before = state();
        let rect = RECT {
            left: 0,
            top: 0,
            right: 32,
            bottom: 32,
        };
        fill_rect(dc, rect, BG_WINDOW);
        assert_eq!(GetPixel(dc, 16, 16), BG_WINDOW);
        assert_eq!(state(), before);
        for edge in [None, Some(BORDER_FOCUS)] {
            fill_round_rect(dc, rect, 5, BG_SELECTED, edge);
            assert_eq!(GetPixel(dc, 16, 16), BG_SELECTED);
            assert_eq!(state(), before);
        }
        draw_circle(dc, 16, 16, 5, STATUS_ON);
        assert_eq!(GetPixel(dc, 16, 16), STATUS_ON);
        assert_eq!(state(), before);
        draw_line(dc, 0, 16, 31, 16, ACCENT);
        assert_eq!(GetPixel(dc, 16, 16), ACCENT);
        assert_eq!(state(), before);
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

/// 托盘和设置窗口从 EXE 的第一个图标组读取原生 32 像素图标。
pub fn create_app_icon() -> HICON {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IMAGE_ICON, LoadImageW};
    // 不使用 LR_SHARED，退出时由宿主统一释放。
    unsafe { LoadImageW(super::ui::module_handle(), 1u16 as _, IMAGE_ICON, 32, 32, 0) }
}

#[test]
fn app_icon_loads_from_the_executable() {
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    let icon = create_app_icon();
    assert!(!icon.is_null(), "未能从 EXE 加载图标资源");
    assert_ne!(unsafe { DestroyIcon(icon) }, 0);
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
