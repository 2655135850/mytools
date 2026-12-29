//! 透明桌面合成画布：不绘制整条侧栏底板或模糊框，空白像素保持 0x00000000 完全透出原生桌面，
//! 悬浮卡片、圆角阴影、图标角标与胶囊标签通过 32 位预乘 ARGB 抗锯齿直接合成到桌面。
use super::layout::{height, width};
use std::{mem::zeroed, ptr};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::Registry::*,
        UI::{Accessibility::*, Controls::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub(super) fn enabled() -> bool {
    unsafe {
        let mut hc: HIGHCONTRASTW = zeroed();
        hc.cbSize = size_of_val(&hc) as u32;
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            ptr::from_mut(&mut hc).cast(),
            0,
        ) != 0
            && hc.dwFlags & HCF_HIGHCONTRASTON != 0
        {
            return false;
        }
        let mut value = 1u32;
        let mut len = size_of_val(&value) as u32;
        let result = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            ptr::from_mut(&mut value).cast(),
            &mut len,
        );
        result == ERROR_FILE_NOT_FOUND || (result == ERROR_SUCCESS && value != 0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb(color: u32, a: u8) -> Self {
        Self {
            r: (color & 0xff) as u8,
            g: ((color >> 8) & 0xff) as u8,
            b: ((color >> 16) & 0xff) as u8,
            a,
        }
    }
}

#[inline]
fn blend_premul(dst: &mut u32, src: Rgba, coverage: f32) {
    let sa = (src.a as f32 * coverage.clamp(0.0, 1.0)).round() as u32;
    if sa == 0 {
        return;
    }
    if sa >= 255 {
        *dst = 0xff00_0000 | ((src.r as u32) << 16) | ((src.g as u32) << 8) | (src.b as u32);
        return;
    }
    let sr = (src.r as u32 * sa + 127) / 255;
    let sg = (src.g as u32 * sa + 127) / 255;
    let sb = (src.b as u32 * sa + 127) / 255;
    let d = *dst;
    let db = d & 0xff;
    let dg = (d >> 8) & 0xff;
    let dr = (d >> 16) & 0xff;
    let da = (d >> 24) & 0xff;
    let inv = 255 - sa;
    let ob = sb + (db * inv + 127) / 255;
    let og = sg + (dg * inv + 127) / 255;
    let or = sr + (dr * inv + 127) / 255;
    let oa = sa + (da * inv + 127) / 255;
    *dst = (oa << 24) | (or << 16) | (og << 8) | ob;
}

#[inline]
fn blend_premul_pixel(dst: &mut u32, src_premul: u32) {
    let sa = (src_premul >> 24) & 0xff;
    if sa == 0 {
        return;
    }
    if sa >= 255 {
        *dst = src_premul;
        return;
    }
    let d = *dst;
    let inv = 255 - sa;
    let ob = ((src_premul & 0xff) + (((d & 0xff) * inv + 127) / 255)).min(255);
    let og = (((src_premul >> 8) & 0xff) + ((((d >> 8) & 0xff) * inv + 127) / 255)).min(255);
    let or = (((src_premul >> 16) & 0xff) + ((((d >> 16) & 0xff) * inv + 127) / 255)).min(255);
    let oa = (sa + ((((d >> 24) & 0xff) * inv + 127) / 255)).min(255);
    *dst = (oa << 24) | (or << 16) | (og << 8) | ob;
}

#[inline]
fn sd_round_box(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let w = (x1 - x0).max(0.0);
    let h = (y1 - y0).max(0.0);
    let r = r.clamp(0.0, 0.5 * w.min(h));
    let cx = 0.5 * (x0 + x1);
    let cy = 0.5 * (y0 + y1);
    let dx = (px - cx).abs() - (0.5 * w - r);
    let dy = (py - cy).abs() - (0.5 * h - r);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
}

#[inline]
fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (vx, vy) = (bx - ax, by - ay);
    let (wx, wy) = (px - ax, py - ay);
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (wx - t * vx).hypot(wy - t * vy)
}

/// 32 位预乘 ARGB 绘图画布，统一支持 DWM 透明桌面合成与无透明回退双缓冲。
pub(super) struct Canvas<'a> {
    bits: &'a mut [u32],
    stride: usize,
    w: i32,
    h: i32,
    origin_x: i32,
    clip: RECT,
}

impl<'a> Canvas<'a> {
    pub fn new(bits: &'a mut [u32], stride: usize, w: i32, h: i32) -> Self {
        Self {
            bits,
            stride,
            w,
            h,
            origin_x: 0,
            clip: RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
        }
    }

    pub fn clear_transparent(&mut self) {
        for y in 0..self.h.max(0) as usize {
            let row = &mut self.bits[y * self.stride..y * self.stride + self.w as usize];
            row.fill(0);
        }
    }

    pub fn fill_vertical_gradient(&mut self, top: u32, bottom: u32) {
        let top = Rgba::from_rgb(top, 255);
        let bottom = Rgba::from_rgb(bottom, 255);
        let denom = (self.h - 1).max(1) as f32;
        for y in 0..self.h.max(0) {
            let t = y as f32 / denom;
            let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u32;
            let pixel = 0xff00_0000
                | (lerp(top.r, bottom.r) << 16)
                | (lerp(top.g, bottom.g) << 8)
                | lerp(top.b, bottom.b);
            let start = y as usize * self.stride;
            self.bits[start..start + self.w as usize].fill(pixel);
        }
    }

    pub fn set_origin_x(&mut self, origin_x: i32) {
        self.origin_x = origin_x;
    }

    pub fn with_clip(&mut self, local_clip: RECT, f: impl FnOnce(&mut Self)) {
        let prev = self.clip;
        let shifted = self.shift(local_clip);
        self.clip = RECT {
            left: prev.left.max(shifted.left),
            top: prev.top.max(shifted.top),
            right: prev.right.min(shifted.right),
            bottom: prev.bottom.min(shifted.bottom),
        };
        if self.clip.left < self.clip.right && self.clip.top < self.clip.bottom {
            f(self);
        }
        self.clip = prev;
    }

    fn shift(&self, r: RECT) -> RECT {
        RECT {
            left: r.left + self.origin_x,
            top: r.top,
            right: r.right + self.origin_x,
            bottom: r.bottom,
        }
    }

    fn bounds(&self, r: RECT, pad: i32) -> Option<(i32, i32, i32, i32)> {
        let x0 = (r.left - pad).max(self.clip.left).max(0);
        let y0 = (r.top - pad).max(self.clip.top).max(0);
        let x1 = (r.right + pad).min(self.clip.right).min(self.w);
        let y1 = (r.bottom + pad).min(self.clip.bottom).min(self.h);
        (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
    }

    /// 在悬浮卡片或胶囊周围投射柔和的平滑阴影，直接与桌面背景混合。
    pub fn shadow_round_rect(
        &mut self,
        rect: RECT,
        radius: f32,
        spread: f32,
        offset_y: f32,
        color: Rgba,
    ) {
        if color.a == 0 || spread <= 0.5 || width(rect) <= 0 || height(rect) <= 0 {
            return;
        }
        let r = self.shift(rect);
        let pad = (spread.ceil() as i32) + (offset_y.abs().ceil() as i32) + 2;
        let Some((x0, y0, x1, y1)) = self.bounds(r, pad) else {
            return;
        };
        let (fx0, fy0, fx1, fy1) = (
            r.left as f32,
            r.top as f32 + offset_y,
            r.right as f32,
            r.bottom as f32 + offset_y,
        );
        for py in y0..y1 {
            let row = &mut self.bits[py as usize * self.stride..];
            let cy = py as f32 + 0.5;
            for px in x0..x1 {
                let d = sd_round_box(px as f32 + 0.5, cy, fx0, fy0, fx1, fy1, radius);
                if d < spread {
                    let t = (1.0 - (d.max(0.0) / spread)).clamp(0.0, 1.0);
                    let falloff = t * t * (3.0 - 2.0 * t);
                    blend_premul(&mut row[px as usize], color, falloff);
                }
            }
        }
    }

    /// 抗锯齿圆角矩形，支持半透明磨砂底色与 1px 高光细描边无接缝合成。
    pub fn fill_round_rect(
        &mut self,
        rect: RECT,
        radius: f32,
        fill: Rgba,
        border: Option<(f32, Rgba)>,
    ) {
        if width(rect) <= 0 || height(rect) <= 0 {
            return;
        }
        let r = self.shift(rect);
        let Some((x0, y0, x1, y1)) = self.bounds(r, 2) else {
            return;
        };
        let (fx0, fy0, fx1, fy1) = (
            r.left as f32,
            r.top as f32,
            r.right as f32,
            r.bottom as f32,
        );
        for py in y0..y1 {
            let row = &mut self.bits[py as usize * self.stride..];
            let cy = py as f32 + 0.5;
            for px in x0..x1 {
                let d = sd_round_box(px as f32 + 0.5, cy, fx0, fy0, fx1, fy1, radius);
                let outer = (0.5 - d).clamp(0.0, 1.0);
                if outer <= 0.0 {
                    continue;
                }
                if let Some((bw, bcol)) = border
                    && bw > 0.0
                {
                    let inner = (0.5 - (d + bw)).clamp(0.0, 1.0);
                    let ring = (outer - inner).max(0.0);
                    if inner > 0.0 {
                        blend_premul(&mut row[px as usize], fill, inner);
                    }
                    if ring > 0.0 {
                        blend_premul(&mut row[px as usize], bcol, ring);
                    }
                } else {
                    blend_premul(&mut row[px as usize], fill, outer);
                }
            }
        }
    }

    /// 抗锯齿圆形关闭按钮与矢量 `×` 号。
    pub fn draw_close_button(&mut self, cx: i32, cy: i32, radius: f32, fill: Rgba, cross: Rgba) {
        let box_rc = RECT {
            left: cx - radius.ceil() as i32 - 4,
            top: cy - radius.ceil() as i32 - 4,
            right: cx + radius.ceil() as i32 + 4,
            bottom: cy + radius.ceil() as i32 + 4,
        };
        self.shadow_round_rect(
            RECT {
                left: cx - radius as i32,
                top: cy - radius as i32,
                right: cx + radius as i32,
                bottom: cy + radius as i32,
            },
            radius,
            (radius * 0.45).max(2.0),
            1.0,
            Rgba::new(0, 0, 0, 68),
        );
        let r = self.shift(box_rc);
        let Some((x0, y0, x1, y1)) = self.bounds(r, 0) else {
            return;
        };
        let fcx = (cx + self.origin_x) as f32 + 0.5;
        let fcy = cy as f32 + 0.5;
        let arm = (radius * 0.36).max(2.4);
        let stroke = (radius * 0.095).clamp(0.72, 1.25);
        for py in y0..y1 {
            let row = &mut self.bits[py as usize * self.stride..];
            let fy = py as f32 + 0.5;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let dc = (fx - fcx).hypot(fy - fcy) - radius;
                let circle_cov = (0.5 - dc).clamp(0.0, 1.0);
                if circle_cov <= 0.0 {
                    continue;
                }
                blend_premul(&mut row[px as usize], fill, circle_cov);
                let d1 = dist_segment(fx, fy, fcx - arm, fcy - arm, fcx + arm, fcy + arm);
                let d2 = dist_segment(fx, fy, fcx - arm, fcy + arm, fcx + arm, fcy - arm);
                let cross_cov = (0.5 - (d1.min(d2) - stroke)).clamp(0.0, 1.0) * circle_cov;
                if cross_cov > 0.0 {
                    blend_premul(&mut row[px as usize], cross, cross_cov);
                }
            }
        }
    }

    /// 将预提取的 32 位预乘图标位图按裁切区域合成到画布。
    pub fn draw_icon(&mut self, x: i32, y: i32, size: i32, pixels: &[u32]) {
        if size <= 0 || pixels.len() != (size as usize) * (size as usize) {
            return;
        }
        let dst_rc = self.shift(RECT {
            left: x,
            top: y,
            right: x + size,
            bottom: y + size,
        });
        let Some((x0, y0, x1, y1)) = self.bounds(dst_rc, 0) else {
            return;
        };
        for py in y0..y1 {
            let sy = (py - dst_rc.top) as usize;
            let src_row = &pixels[sy * size as usize..];
            let dst_row = &mut self.bits[py as usize * self.stride..];
            for px in x0..x1 {
                let sx = (px - dst_rc.left) as usize;
                blend_premul_pixel(&mut dst_row[px as usize], src_row[sx]);
            }
        }
    }

    /// 在独立离屏 DIB 上光栅化字形覆盖率，再按目标颜色 Alpha 合成，避免 GDI 写零 Alpha 或留下抠色毛边。
    pub fn draw_text(
        &mut self,
        text: &str,
        rect: RECT,
        font: HFONT,
        color: Rgba,
        center: bool,
    ) {
        let rw = width(rect);
        let rh = height(rect);
        if text.is_empty() || color.a == 0 || rw <= 0 || rh <= 0 {
            return;
        }
        let dst_rc = self.shift(rect);
        let Some((x0, y0, x1, y1)) = self.bounds(dst_rc, 0) else {
            return;
        };
        let Some(mut scratch) = OffscreenDib::new(rw, rh) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut local = RECT {
            left: 0,
            top: 0,
            right: rw,
            bottom: rh,
        };
        let flags = DT_VCENTER
            | DT_SINGLELINE
            | DT_END_ELLIPSIS
            | DT_NOPREFIX
            | if center { DT_CENTER } else { DT_LEFT };
        unsafe {
            let old_font = SelectObject(scratch.dc, font as _);
            SetBkMode(scratch.dc, TRANSPARENT as i32);
            SetTextColor(scratch.dc, 0x00ff_ffff);
            DrawTextW(
                scratch.dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut local,
                flags,
            );
            SelectObject(scratch.dc, old_font);
            GdiFlush();
        }
        let mask = scratch.pixels();
        for py in y0..y1 {
            let sy = (py - dst_rc.top) as usize;
            let src_row = &mask[sy * rw as usize..];
            let dst_row = &mut self.bits[py as usize * self.stride..];
            for px in x0..x1 {
                let m = src_row[(px - dst_rc.left) as usize];
                if m & 0x00ff_ffff == 0 {
                    continue;
                }
                let b = m & 0xff;
                let g = (m >> 8) & 0xff;
                let r = (m >> 16) & 0xff;
                let cov = ((r + g * 2 + b + 2) >> 2) as f32 / 255.0;
                blend_premul(&mut dst_row[px as usize], color, cov);
            }
        }
    }
}

/// 离屏 32 位自顶向下 DIB，供无透明模式整帧输出以及文字/图标 Alpha 提取共用。
pub(super) struct OffscreenDib {
    pub dc: HDC,
    bmp: HBITMAP,
    old: *mut core::ffi::c_void,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl OffscreenDib {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        if w <= 0 || h <= 0 {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..unsafe { zeroed() }
            },
            bmiColors: [unsafe { zeroed() }],
        };
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bits: *mut core::ffi::c_void = ptr::null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp as _);
            Some(Self {
                dc,
                bmp,
                old,
                bits: bits.cast(),
                w,
                h,
            })
        }
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w as usize) * (self.h as usize)) }
    }

    pub fn present(&self, target: HDC) {
        unsafe {
            BitBlt(target, 0, 0, self.w, self.h, self.dc, 0, 0, SRCCOPY);
        }
    }
}

impl Drop for OffscreenDib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp as _);
            DeleteDC(self.dc);
        }
    }
}

pub(super) struct Glass(HWND);

impl Glass {
    pub fn new(hwnd: HWND) -> Option<Self> {
        unsafe {
            if BufferedPaintInit() < 0 {
                return None;
            }
            // 移除系统外框线，确保无底板悬浮卡片四周完全融入桌面。
            let border = DWMWA_COLOR_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as _,
                ptr::from_ref(&border).cast(),
                size_of_val(&border) as _,
            );
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            if DwmExtendFrameIntoClientArea(hwnd, &margins) < 0 {
                BufferedPaintUnInit();
                return None;
            }
            Some(Self(hwnd))
        }
    }

    pub fn paint(&self, dc: HDC, r: RECT, draw: impl FnOnce(&mut Canvas<'_>)) -> bool {
        let (w, h) = (width(r), height(r));
        if w <= 0 || h <= 0 {
            return false;
        }
        unsafe {
            let mut mem_dc = ptr::null_mut();
            let params = BP_PAINTPARAMS {
                cbSize: size_of::<BP_PAINTPARAMS>() as u32,
                dwFlags: BPPF_NOCLIP,
                ..zeroed()
            };
            let buffer = BeginBufferedPaint(dc, &r, BPBF_TOPDOWNDIB, &params, &mut mem_dc);
            if buffer == 0 {
                return false;
            }
            let mut bits = ptr::null_mut();
            let mut stride = 0;
            if GetBufferedPaintBits(buffer, &mut bits, &mut stride) < 0
                || bits.is_null()
                || stride < w
            {
                EndBufferedPaint(buffer, FALSE);
                return false;
            }
            let total = (stride as usize) * (h as usize);
            let slice = std::slice::from_raw_parts_mut(bits.cast::<u32>(), total);
            let mut canvas = Canvas::new(slice, stride as usize, w, h);
            canvas.clear_transparent();
            draw(&mut canvas);
            EndBufferedPaint(buffer, TRUE) >= 0
        }
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        unsafe {
            DwmExtendFrameIntoClientArea(self.0, &zeroed());
            BufferedPaintUnInit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_canvas_keeps_desktop_clear_and_premultiplies_cards() {
        let mut buf = vec![0u32; 80 * 60];
        let mut c = Canvas::new(&mut buf, 80, 80, 60);
        c.clear_transparent();
        let card = RECT {
            left: 16,
            top: 12,
            right: 64,
            bottom: 44,
        };
        c.shadow_round_rect(card, 8.0, 6.0, 2.0, Rgba::new(0, 0, 0, 60));
        c.fill_round_rect(
            card,
            8.0,
            Rgba::new(28, 31, 40, 190),
            Some((1.0, Rgba::new(255, 255, 255, 50))),
        );
        // 远离卡片的桌面区域保持完全透明 (0x00000000)。
        assert_eq!(buf[0], 0);
        assert_eq!(buf[59 * 80 + 79], 0);
        // 卡片中心与圆角抗锯齿边缘均满足预乘 ARGB 约束 (B,G,R <= A)。
        let center = buf[28 * 80 + 40];
        assert!((center >> 24) >= 188);
        for &px in &buf {
            let [b, g, r, a] = px.to_le_bytes();
            assert!(b <= a && g <= a && r <= a);
        }
    }
}
