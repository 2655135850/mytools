//! 仅由系统合成侧栏背后的模糊。GDI 前景和 DWM 窗口预览保持清晰。
use super::layout::{height, width};
use crate::app::theme::{fill_rect, rgb};
use std::{mem::zeroed, ptr};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{LibraryLoader::*, Registry::*},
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

// 动态查询可选的窗口合成接口，避免旧系统因缺少导出而无法启动。
fn blur(hwnd: HWND, on: bool) -> bool {
    const WCA_ACCENT_POLICY: i32 = 19;
    const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
    #[repr(C)]
    struct Attribute {
        key: i32,
        policy: *const u32,
        bytes: usize,
    }
    unsafe {
        let Some(f) = GetProcAddress(
            GetModuleHandleW(w!("user32.dll")),
            c"SetWindowCompositionAttribute".as_ptr().cast(),
        ) else {
            return false;
        };
        let set: unsafe extern "system" fn(HWND, *const Attribute) -> BOOL = std::mem::transmute(f);
        let policy = [if on { ACCENT_ENABLE_BLURBEHIND } else { 0 }, 0, 0, 0];
        let data = Attribute {
            key: WCA_ACCENT_POLICY,
            policy: policy.as_ptr(),
            bytes: size_of_val(&policy),
        };
        set(hwnd, &data) != 0
    }
}

pub(super) struct Glass(HWND);
impl Glass {
    pub fn new(hwnd: HWND) -> Option<Self> {
        unsafe {
            if BufferedPaintInit() < 0 {
                return None;
            }
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            if !blur(hwnd, true) || DwmExtendFrameIntoClientArea(hwnd, &margins) < 0 {
                blur(hwnd, false);
                BufferedPaintUnInit();
                return None;
            }
            Some(Self(hwnd))
        }
    }

    pub fn paint(&self, dc: HDC, r: RECT, light: bool, draw: impl FnOnce(HDC)) -> bool {
        let (w, h) = (width(r), height(r));
        if w <= 0 || h <= 0 {
            return false;
        }
        unsafe {
            let mut canvas = ptr::null_mut();
            let params = BP_PAINTPARAMS {
                cbSize: size_of::<BP_PAINTPARAMS>() as u32,
                dwFlags: BPPF_NOCLIP,
                ..zeroed()
            };
            let buffer = BeginBufferedPaint(dc, &r, BPBF_TOPDOWNDIB, &params, &mut canvas);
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
            // 文字先在相近的底色上抗锯齿。仅替换留白，图标和标题不参与整体淡化。
            let matte = if light {
                rgb(227, 234, 241)
            } else {
                rgb(68, 79, 93)
            };
            fill_rect(canvas, r, matte);
            SetBkMode(canvas, TRANSPARENT as i32);
            draw(canvas);
            GdiFlush();
            let key = matte.swap_bytes() >> 8;
            for y in 0..h as usize {
                let row = std::slice::from_raw_parts_mut(
                    bits.cast::<u32>().add(y * stride as usize),
                    w as usize,
                );
                tint(row, key, light);
            }
            EndBufferedPaint(buffer, TRUE) >= 0
        }
    }
}
impl Drop for Glass {
    fn drop(&mut self) {
        unsafe {
            blur(self.0, false);
            DwmExtendFrameIntoClientArea(self.0, &zeroed());
            BufferedPaintUnInit();
        }
    }
}

// 预乘 BGRA。两套主题都让约 94% 的模糊背景透过，只用最右侧 1 像素分隔工作区。
fn tint(row: &mut [u32], key: u32, light: bool) {
    let base = if light { 0x0f0e0f0f } else { 0x0f030406 };
    for pixel in row.iter_mut() {
        *pixel = if *pixel & 0xffffff == key {
            base
        } else {
            *pixel | 0xff000000
        };
    }
    if let Some(edge) = row.last_mut()
        && *edge == base
    {
        *edge = if light { 0x2406080b } else { 0x38353638 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_tints_only_background_and_preserves_opaque_foreground() {
        for light in [false, true] {
            let key = 0x334455;
            let mut row = [key, 0, 0x00ffffff, 0x1280ff01, key, key];
            tint(&mut row, key, light);
            assert_eq!(&row[1..4], &[0xff000000, 0xffffffff, 0xff80ff01]);
            assert_eq!(row[0], row[4]);
            assert_eq!(row[0] >> 24, 15);
            assert_ne!(row[0], row[5]);
            for bg in [row[0], row[5]] {
                let [b, g, r, a] = bg.to_le_bytes();
                assert!((1..64).contains(&a));
                assert!(b <= a && g <= a && r <= a);
            }
        }
    }
}
