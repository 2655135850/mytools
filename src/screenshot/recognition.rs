pub(crate) use super::output::Image;
use crate::app::clipboard::copy_text;
use crate::app::ui::{module_handle, show_info_message};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};
use windows_sys::core::{GUID, w};

/// 识别器接收已选图像；未来在线 OCR 或 AI 提供方可以实现同一接口。
pub trait ImageRecognizer {
    fn recognize(&self, image: &Image) -> Result<String, String>;
}

/// 供后续独立 AI 模块实现；目标语言使用 BCP-47 标签。
#[allow(dead_code)]
pub trait ImageTranslator {
    fn translate(&self, image: &Image, target_language: &str) -> Result<String, String>;
}

static RECOGNIZING: AtomicBool = AtomicBool::new(false);

pub fn copy_text_async(image: Image) -> Result<(), String> {
    if RECOGNIZING.swap(true, Ordering::AcqRel) {
        return Err("正在识别上一张截图，请稍后再试".into());
    }
    struct Busy;
    impl Drop for Busy {
        fn drop(&mut self) {
            RECOGNIZING.store(false, Ordering::Release);
        }
    }
    let guard = Busy;
    std::thread::Builder::new()
        .name("screenshot-ocr".into())
        .spawn(move || {
            let _guard = guard;
            let result = WindowsOcr.recognize(&image).and_then(|text| {
                if text.is_empty() {
                    return Ok(());
                }
                // 截图覆盖层已经关闭，使用工作线程自己的消息窗口作为剪贴板所有者。
                unsafe {
                    let owner = CreateWindowExW(
                        0,
                        w!("STATIC"),
                        ptr::null(),
                        0,
                        0,
                        0,
                        0,
                        0,
                        HWND_MESSAGE,
                        ptr::null_mut(),
                        module_handle(),
                        ptr::null(),
                    );
                    if owner.is_null() {
                        return Err("无法创建剪贴板窗口".into());
                    }
                    let copied = copy_text(owner, &text);
                    DestroyWindow(owner);
                    copied
                }
            });
            if let Err(error) = result {
                show_info_message(ptr::null_mut(), "截图文字识别", &error);
            }
        })
        .map(|_| ())
        .map_err(|e| format!("无法启动文字识别：{e}"))
}

struct WindowsOcr;

type Raw = *mut c_void;
type Hr = i32;

// windows-sys 0.59 不提供这组 WinRT 投影。下列 vtable 布局对应 Windows SDK
// windows.media.ocr.h、windows.graphics.imaging.h、windows.storage.streams.h 与 asyncinfo.h。
#[link(name = "combase", kind = "raw-dylib")]
unsafe extern "system" {
    fn RoInitialize(kind: u32) -> Hr;
    fn RoUninitialize();
    fn RoGetActivationFactory(name: Raw, iid: *const GUID, factory: *mut Raw) -> Hr;
    fn WindowsCreateString(chars: *const u16, len: u32, out: *mut Raw) -> Hr;
    fn WindowsDeleteString(string: Raw) -> Hr;
    fn WindowsGetStringRawBuffer(string: Raw, len: *mut u32) -> *const u16;
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() }
    }
}

struct HString(Raw);
impl Drop for HString {
    fn drop(&mut self) {
        unsafe {
            WindowsDeleteString(self.0);
        }
    }
}

#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(Raw, *const GUID, *mut Raw) -> Hr,
    _add_ref: usize,
    release: unsafe extern "system" fn(Raw) -> u32,
}

type ObjectGetter = unsafe extern "system" fn(Raw, *mut Raw) -> Hr;
#[repr(C)]
struct OcrStatics {
    _inspectable: [usize; 6],
    max_dimension: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
    _available_supported_from_language: [usize; 3],
    from_profile: ObjectGetter,
}
#[repr(C)]
struct BufferFactory {
    _inspectable: [usize; 6],
    create: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
}
#[repr(C)]
struct Buffer {
    _inspectable_capacity_length: [usize; 8],
    set_length: unsafe extern "system" fn(Raw, u32) -> Hr,
}
#[repr(C)]
struct ByteAccess {
    _unknown: [usize; 3],
    bytes: unsafe extern "system" fn(Raw, *mut *mut u8) -> Hr,
}
#[repr(C)]
struct BitmapStatics {
    _inspectable_copy_convert_buffer: [usize; 10],
    from_buffer_with_alpha: unsafe extern "system" fn(Raw, Raw, i32, i32, i32, i32, *mut Raw) -> Hr,
}
#[repr(C)]
struct Ocr {
    _inspectable: [usize; 6],
    recognize: unsafe extern "system" fn(Raw, Raw, *mut Raw) -> Hr,
}
#[repr(C)]
struct Operation {
    _inspectable_put_get_completed: [usize; 8],
    results: ObjectGetter,
}
#[repr(C)]
struct AsyncInfo {
    _inspectable_id: [usize; 7],
    status: unsafe extern "system" fn(Raw, *mut i32) -> Hr,
    error_code: unsafe extern "system" fn(Raw, *mut Hr) -> Hr,
    cancel: unsafe extern "system" fn(Raw) -> Hr,
}
#[repr(C)]
struct OcrResult {
    _inspectable_lines_angle: [usize; 8],
    text: ObjectGetter,
}

const OCR_STATICS: GUID = GUID::from_u128(0x5bffa85a_3384_3540_9940_699120d428a8);
const BITMAP_STATICS: GUID = GUID::from_u128(0xdf0385db_672f_4a9d_806e_c2442f343e86);
const BUFFER_FACTORY: GUID = GUID::from_u128(0x71af914d_c10f_484b_bc50_14bc623b3a27);
const BYTE_ACCESS: GUID = GUID::from_u128(0x905a0fef_bc53_11df_8c49_001e4fc686da);
const ASYNC_INFO: GUID = GUID::from_u128(0x00000036_0000_0000_c000_000000000046);

struct Com<T>(*mut *const T);
impl<T> Com<T> {
    fn raw(&self) -> Raw {
        self.0.cast()
    }
    fn vt(&self) -> &T {
        unsafe { &**self.0 }
    }
    fn receive(context: &str, call: impl FnOnce(*mut Raw) -> Hr) -> Result<Self, String> {
        let mut value = ptr::null_mut();
        check(call(&mut value), context)?;
        if value.is_null() {
            return Err(context.to_owned());
        }
        Ok(Self(value.cast()))
    }
    fn query<U>(&self, id: &GUID) -> Result<Com<U>, String> {
        let base = unsafe { &**self.0.cast::<*const Unknown>() };
        Com::receive("读取系统识别接口失败", |out| unsafe {
            (base.query)(self.raw(), id, out)
        })
    }
}
impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        unsafe {
            ((**self.0.cast::<*const Unknown>()).release)(self.raw());
        }
    }
}
fn check(hr: Hr, context: &str) -> Result<(), String> {
    if hr < 0 {
        Err(format!("{context}（0x{hr:08X}）"))
    } else {
        Ok(())
    }
}

fn factory<T>(class: &str, iid: &GUID) -> Result<Com<T>, String> {
    let wide: Vec<_> = class.encode_utf16().collect();
    let mut name = HString(ptr::null_mut());
    check(
        unsafe { WindowsCreateString(wide.as_ptr(), wide.len() as u32, &mut name.0) },
        "初始化系统组件失败",
    )?;
    Com::receive(&format!("无法加载 {class}"), |out| unsafe {
        RoGetActivationFactory(name.0, iid, out)
    })
}

fn bitmap(image: &Image) -> Result<Com<Unknown>, String> {
    let size = (image.width as u32)
        .checked_mul(image.height as u32)
        .and_then(|n| n.checked_mul(4))
        .filter(|&n| n as usize == image.pixels.len())
        .ok_or("截图像素数据无效")?;
    let buffers = factory::<BufferFactory>("Windows.Storage.Streams.Buffer", &BUFFER_FACTORY)?;
    let buffer = Com::<Buffer>::receive("无法创建识别图像缓冲区", |out| unsafe {
        (buffers.vt().create)(buffers.raw(), size, out)
    })?;
    let access = buffer.query::<ByteAccess>(&BYTE_ACCESS)?;
    let mut data = ptr::null_mut();
    unsafe {
        check(
            (access.vt().bytes)(access.raw(), &mut data),
            "无法访问图像缓冲区",
        )?;
        if data.is_null() {
            return Err("图像缓冲区无效".into());
        }
        ptr::copy_nonoverlapping(image.pixels.as_ptr(), data, size as usize);
        check(
            (buffer.vt().set_length)(buffer.raw(), size),
            "设置图像长度失败",
        )?;
    }
    let bitmaps =
        factory::<BitmapStatics>("Windows.Graphics.Imaging.SoftwareBitmap", &BITMAP_STATICS)?;
    // BitmapPixelFormat.Bgra8 = 87, BitmapAlphaMode.Ignore = 2
    Com::receive("无法转换截图像素格式", |out| unsafe {
        (bitmaps.vt().from_buffer_with_alpha)(
            bitmaps.raw(),
            buffer.raw(),
            87,
            image.width,
            image.height,
            2,
            out,
        )
    })
}

/// 为小选区估计底色并增强笔画。保留灰度过渡，避免二值化抹掉细笔画。
struct TextCrop {
    gray: Vec<i32>,
    stride: usize,
    left: usize,
    top: usize,
    width: usize,
    height: usize,
    single_line: bool,
}

impl TextCrop {
    fn from_image(image: &Image) -> Option<Self> {
        let w = image.width as usize;
        let h = image.height as usize;
        let mut gray: Vec<_> = image
            .pixels
            .chunks_exact(4)
            .map(|p| (29 * p[0] as i32 + 150 * p[1] as i32 + 77 * p[2] as i32 + 128) >> 8)
            .collect();
        let mut border = Vec::with_capacity(2 * (w + h));
        border.extend_from_slice(&gray[..w]);
        border.extend_from_slice(&gray[(h - 1) * w..]);
        for row in gray.chunks_exact(w) {
            border.extend([row[0], row[w - 1]]);
        }
        let background = *border.select_nth_unstable(w + h).1;
        let light = *gray.iter().max()? - background;
        let dark = background - *gray.iter().min()?;
        let contrast = light.max(dark);
        if contrast < 5 {
            return None;
        }
        let (mut left, mut top, mut right, mut bottom) = (w, h, 0, 0);
        for (i, value) in gray.iter_mut().enumerate() {
            let ink = if light > dark {
                *value - background
            } else {
                background - *value
            };
            *value = 255 - ink.max(0) * 255 / contrast;
            if *value < 225 {
                left = left.min(i % w);
                right = right.max(i % w + 1);
                top = top.min(i / w);
                bottom = bottom.max(i / w + 1);
            }
        }
        let width = right - left;
        let height = bottom - top;
        let single_line = (5..=42).contains(&height)
            && width <= height * 10
            && !(top..bottom.saturating_sub(2))
                .any(|row| gray[row * w..(row + 3) * w].iter().all(|&v| v >= 225));
        left = left.saturating_sub(1);
        top = top.saturating_sub(1);
        Some(Self {
            gray,
            stride: w,
            left,
            top,
            width: (right + 1).min(w) - left,
            height: (bottom + 1).min(h) - top,
            single_line,
        })
    }

    fn enlarge(&self, scale: usize, pad: usize) -> Image {
        let width = self.width * scale + 2 * pad;
        let height = self.height * scale + 2 * pad;
        let mut pixels = vec![255; width * height * 4];
        // 按像素中心做双线性插值。采样限制在原始选区内。
        let span = 2 * scale;
        let weights = |pos: usize, len: usize| {
            let offset = (2 * pos + 1).saturating_sub(scale);
            let start = offset / span;
            (start, (start + 1).min(len - 1), (offset % span) as i32)
        };
        let denominator = span as i32;
        let gray = &self.gray[self.top * self.stride + self.left..];
        for y in 0..self.height * scale {
            let (a, b, sy) = weights(y, self.height);
            let row_a = &gray[a * self.stride..];
            let row_b = &gray[b * self.stride..];
            for x in 0..self.width * scale {
                let (l, r, sx) = weights(x, self.width);
                let top = row_a[l] * (denominator - sx) + row_a[r] * sx;
                let bottom = row_b[l] * (denominator - sx) + row_b[r] * sx;
                let shade =
                    ((top * (denominator - sy) + bottom * sy) / (denominator * denominator)) as u8;
                let i = ((y + pad) * width + x + pad) * 4;
                pixels[i..i + 3].fill(shade);
            }
        }
        Image {
            width: width as i32,
            height: height as i32,
            pixels,
        }
    }
}

const LEFT_MARK: &str = "测试";
const RIGHT_MARK: &str = "内容";

// 系统 OCR 容易忽略孤立的单字。仅在内存副本两侧补上同行的定位字，
// 只有同时识别到完整的左右边界才取中间结果，原截图和普通识别均不含定位字。
fn marked_line(line: &Image, font_height: i32, max: i32) -> Option<Image> {
    use super::overlay::{cleanup_surface, create_dib_surface};
    use crate::app::theme::{FontSet, draw_text, measure_text_width};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        DT_CENTER, DT_SINGLELINE, DT_VCENTER, GdiFlush, PatBlt, WHITENESS,
    };
    let font_height = font_height.clamp(22, 48);
    // caption 在 96 DPI 下高 12 像素。
    let fonts = FontSet::new((font_height * 96 / 12) as u32);
    let outer = 24;
    let height = line.height + 2 * outer;
    let marker_space = font_height * 3;
    let width = line.width + 2 * (outer + marker_space);
    if height > max || width > max {
        return None;
    }
    unsafe {
        let (dc, bmp, old, bits) = create_dib_surface(ptr::null_mut(), width, height)?;
        PatBlt(dc, 0, 0, width, height, WHITENESS);
        let x = outer + marker_space;
        line.paint(dc, x, outer, line.width, line.height);
        for (text, anchor) in [(LEFT_MARK, x), (RIGHT_MARK, x + line.width)] {
            let measured = measure_text_width(dc, text, fonts.caption);
            let left = if text == LEFT_MARK {
                anchor - 3 - measured
            } else {
                anchor + 3
            };
            draw_text(
                dc,
                text,
                RECT {
                    left,
                    top: outer,
                    right: left + measured,
                    bottom: height - outer,
                },
                fonts.caption,
                0,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
        let result = if GdiFlush() != 0 {
            let pixels = std::slice::from_raw_parts(bits, (width * height * 4) as usize).to_vec();
            Some(Image {
                width,
                height,
                pixels,
            })
        } else {
            None
        };
        cleanup_surface(dc, bmp, old);
        result
    }
}

fn clean_text(raw: &str) -> String {
    // 中文引擎在相邻汉字之间加空格，保留英文单词之间的空格。
    let han = |c: char| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}');
    let mut output = String::with_capacity(raw.len());
    let mut chars = raw.trim().chars().peekable();
    let mut last_han = false;
    while let Some(c) = chars.next() {
        if c == ' ' && last_han && chars.peek().copied().is_some_and(han) {
            continue;
        }
        output.push(c);
        last_han = han(c);
    }
    output
}

fn between_markers(raw: &str) -> Option<&str> {
    let text = raw
        .strip_prefix(LEFT_MARK)?
        .strip_suffix(RIGHT_MARK)?
        .trim();
    (!text.is_empty()).then_some(text)
}

fn read_selection(engine: &Com<Ocr>, image: &Image, max: i32) -> Result<String, String> {
    // 正常尺寸先保留原图的版面和颜色。限制重采样面积以控制长截图的内存占用。
    let try_original = image.width >= 32 && image.height >= 32;
    let small = image.pixels.len() <= 4 * 1024 * 256;
    if try_original || !small {
        let original = read_bitmap(engine, image)?;
        if !original.is_empty() || !small {
            return Ok(original);
        }
    }
    let Some(crop) = TextCrop::from_image(image) else {
        return Ok(String::new());
    };
    let available = (max as usize).saturating_sub(48) / crop.width.max(crop.height);
    if available == 0 {
        return read_bitmap(engine, image);
    }
    let scale = match crop.height {
        0..=18 => 3,
        19..=64 => 2,
        _ => 1,
    }
    .min(available);
    if crop.single_line {
        let mut best = String::new();
        // 若行宽明显大于已识别的字数，换一个倍率重试一次，减少短词漏字。
        for factor in (scale.saturating_sub(1).max(1)..=scale).rev() {
            let line = crop.enlarge(factor, factor * 3);
            let font_height = ((crop.height - 1) * factor) as i32;
            let Some(marked) = marked_line(&line, font_height, max) else {
                continue;
            };
            let text = read_bitmap(engine, &marked)?;
            let Some(result) = between_markers(&text) else {
                continue;
            };
            let count = result.chars().count();
            if count > best.chars().count() {
                best = result.to_owned();
            }
            if (count + 1) * crop.height > crop.width {
                break;
            }
        }
        if !best.is_empty() {
            return Ok(best);
        }
    }
    let enhanced = crop.enlarge(scale, 24);
    read_bitmap(engine, &enhanced)
}

impl ImageRecognizer for WindowsOcr {
    fn recognize(&self, image: &Image) -> Result<String, String> {
        unsafe {
            check(RoInitialize(1), "无法初始化系统文字识别")?; // RO_INIT_MULTITHREADED
            let _apartment = Apartment;
            let engines = factory::<OcrStatics>("Windows.Media.Ocr.OcrEngine", &OCR_STATICS)?;
            let mut max = 0;
            check(
                (engines.vt().max_dimension)(engines.raw(), &mut max),
                "读取 OCR 尺寸限制失败",
            )?;
            if image.width <= 0
                || image.height <= 0
                || image.width as u32 > max
                || image.height as u32 > max
            {
                return Err(format!("系统 OCR 单边最多支持 {max} 像素，请缩小选区"));
            }
            let engine = Com::<Ocr>::receive(
                "当前语言没有可用的 OCR 引擎，请在 Windows 语言设置中安装文字识别功能",
                |out| (engines.vt().from_profile)(engines.raw(), out),
            )?;
            image.validate()?;
            read_selection(&engine, image, max as i32)
        }
    }
}

fn read_bitmap(engine: &Com<Ocr>, image: &Image) -> Result<String, String> {
    unsafe {
        let bitmap = bitmap(image)?;
        let operation = Com::<Operation>::receive("启动系统 OCR 失败", |out| {
            (engine.vt().recognize)(engine.raw(), bitmap.raw(), out)
        })?;
        let info = operation.query::<AsyncInfo>(&ASYNC_INFO)?;
        let start = Instant::now();
        loop {
            let mut status = 0;
            check(
                (info.vt().status)(info.raw(), &mut status),
                "查询 OCR 状态失败",
            )?;
            match status {
                1 => break,
                0 if start.elapsed() < Duration::from_secs(30) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                0 => {
                    (info.vt().cancel)(info.raw());
                    return Err("文字识别超时，请缩小选区重试".into());
                }
                2 => return Ok(String::new()),
                _ => {
                    let mut error = 0;
                    check(
                        (info.vt().error_code)(info.raw(), &mut error),
                        "读取 OCR 错误失败",
                    )?;
                    return Err(format!("系统文字识别失败（0x{error:08X}）"));
                }
            }
        }
        let result = Com::<OcrResult>::receive("读取识别结果失败", |out| {
            (operation.vt().results)(operation.raw(), out)
        })?;
        let mut text = HString(ptr::null_mut());
        check(
            (result.vt().text)(result.raw(), &mut text.0),
            "读取识别文字失败",
        )?;
        let mut length = 0;
        let chars = WindowsGetStringRawBuffer(text.0, &mut length);
        if length == 0 || chars.is_null() {
            return Ok(String::new());
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(chars, length as usize));
        Ok(clean_text(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::theme::{FontSet, draw_text};
    use crate::screenshot::overlay::{cleanup_surface, create_dib_surface};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        DT_SINGLELINE, DT_VCENTER, GdiFlush, PatBlt, WHITENESS,
    };

    fn sample(text: &str, dpi: u32, dark: bool) -> Image {
        use crate::app::theme::{fill_rect, measure_text_width, rgb};
        use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC, SetBkMode, TRANSPARENT};
        let fonts = FontSet::new(dpi);
        unsafe {
            let screen = GetDC(ptr::null_mut());
            let width = measure_text_width(screen, text, fonts.caption) + 6;
            let height = crate::app::theme::scale(12, dpi) + 6;
            ReleaseDC(ptr::null_mut(), screen);
            let (dc, bmp, old, bits) = create_dib_surface(ptr::null_mut(), width, height).unwrap();
            let bounds = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let (bg, fg) = if dark {
                (rgb(22, 23, 25), rgb(185, 187, 190))
            } else {
                (rgb(255, 255, 255), rgb(21, 21, 23))
            };
            fill_rect(dc, bounds, bg);
            SetBkMode(dc, TRANSPARENT as i32);
            draw_text(
                dc,
                text,
                RECT { left: 3, ..bounds },
                fonts.caption,
                fg,
                DT_SINGLELINE | DT_VCENTER,
            );
            GdiFlush();
            let pixels = std::slice::from_raw_parts(bits, (width * height * 4) as usize).to_vec();
            cleanup_surface(dc, bmp, old);
            Image {
                width,
                height,
                pixels,
            }
        }
    }

    #[test]
    fn short_line_requires_both_markers_and_preserves_word_spaces() {
        let text = clean_text("测 试 已 实 现 内 容");
        assert_eq!(between_markers(&text), Some("已实现"));
        assert_eq!(between_markers("测试 36 ms 内容"), Some("36 ms"));
        assert_eq!(between_markers("测试内容"), None);
        assert_eq!(between_markers("测试截图"), None);
        assert_eq!(between_markers("截图内容"), None);
    }

    #[test]
    fn blank_and_multiline_selections_skip_short_line_markers() {
        let mut image = Image {
            width: 14,
            height: 18,
            pixels: vec![25; 14 * 18 * 4],
        };
        assert!(TextCrop::from_image(&image).is_none());
        for row in [2..7, 10..16] {
            for y in row {
                let offset = (y * 14 + 3) * 4;
                image.pixels[offset..offset + 28].fill(220);
            }
        }
        let crop = TextCrop::from_image(&image).unwrap();
        assert!(!crop.single_line);
        assert!(crop.enlarge(2, 24).validate().is_ok());
    }

    #[test]
    #[ignore = "实调简体中文 Windows OCR，需安装简体中文语言包"]
    fn windows_ocr_reads_tight_short_selections() {
        for (text, dpi, dark) in [
            ("已实现", 96, true),
            ("确定", 112, false),
            ("贴", 112, true),
            ("42", 96, true),
        ] {
            let image = sample(text, dpi, dark);
            assert_eq!(WindowsOcr.recognize(&image).unwrap(), text);
        }
        let mut blank = sample("空白", 96, false);
        blank.pixels.fill(255);
        assert!(WindowsOcr.recognize(&blank).unwrap().is_empty());
    }

    #[test]
    #[ignore = "实调 Windows OCR，需安装当前用户的 OCR 语言包"]
    fn windows_ocr_recognizes_rendered_digits() {
        let (width, height) = (400, 100);
        let pixels = unsafe {
            let (dc, bmp, old, bits) = create_dib_surface(ptr::null_mut(), width, height).unwrap();
            let fonts = FontSet::new(224);
            PatBlt(dc, 0, 0, width, height, WHITENESS);
            draw_text(
                dc,
                "HELLO 12345",
                RECT {
                    left: 18,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                fonts.body,
                0,
                DT_SINGLELINE | DT_VCENTER,
            );
            GdiFlush();
            let bytes = std::slice::from_raw_parts(bits, (width * height * 4) as usize).to_vec();
            cleanup_surface(dc, bmp, old);
            bytes
        };
        let result = WindowsOcr
            .recognize(&Image {
                width,
                height,
                pixels,
            })
            .unwrap();
        let compact: String = result.split_whitespace().collect();
        assert!(compact.contains("12345"), "识别结果：{result}");
    }
}
