use super::ocr_image::TextCrop;
pub(crate) use super::output::Image;
use crate::app::clipboard::copy_text;
use crate::app::ui::{module_handle, show_info_message};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};
use windows_sys::core::{GUID, w};

/// 本机 OCR 直接返回文字，AI 返回独立请求体，避免等待网络期间一直借用原图。
pub trait ImageRecognizer<T = String> {
    fn recognize(&self, image: &Image) -> Result<T, String>;
}

/// 自动识别原文语言，目标使用 BCP 47 语言标签或 auto 智能互译。
pub trait ImageTranslator<T = String> {
    fn translate(&self, image: &Image, target_language: &str) -> Result<T, String>;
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

pub(crate) struct WindowsOcr;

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
    _inspectable: [usize; 6],
    lines: ObjectGetter,
}
#[repr(C)]
struct OcrLines {
    _inspectable: [usize; 6],
    at: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
    size: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
}
#[repr(C)]
struct OcrLine {
    _inspectable_words: [usize; 7],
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
    // 中文引擎在汉字和全角标点之间加空格，保留英文单词之间的空格。
    let han = |c: char| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}');
    let mut output = String::with_capacity(raw.len());
    let mut chars = raw.trim().chars().peekable();
    let chinese = |c: char| han(c) || "，。、！？：；（）《》“”".contains(c);
    let mut previous = false;
    while let Some(c) = chars.next() {
        if c == ' ' && previous && chars.peek().copied().is_some_and(chinese) {
            continue;
        }
        output.push(c);
        previous = chinese(c);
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

fn read_line(
    engine: &Com<Ocr>,
    image: &Image,
    font_height: i32,
    max: i32,
) -> Result<String, String> {
    if let Some(marked) = marked_line(image, font_height, max) {
        let raw = read_bitmap(engine, &marked)?;
        if let Some(text) = between_markers(&raw) {
            return Ok(text.to_owned());
        }
    }
    read_bitmap(engine, image)
}

fn read_selection(engine: &Com<Ocr>, image: &Image, max: i32) -> Result<String, String> {
    // 限制重采样的尺寸和像素数，过大的画面直接交给系统。
    if image.pixels.len() > 4 * 2048 * 1024 {
        return read_bitmap(engine, image);
    }
    let Some(crop) = TextCrop::from_image(image) else {
        return Ok(String::new());
    };
    recognize_crop(engine, image, &crop, max)
}

fn recognize_crop(
    engine: &Com<Ocr>,
    image: &Image,
    crop: &TextCrop,
    max: i32,
) -> Result<String, String> {
    let available = (max as usize).saturating_sub(48) / crop.width.max(crop.height);
    if available == 0 || !(5..=42).contains(&crop.line_height) {
        return read_bitmap(engine, image);
    }
    let mut scale = match crop.line_height {
        5..=17 => 3,
        18..=26 => 2,
        _ => 1,
    }
    .min(available);
    while scale > 1 && crop.width * crop.height * scale * scale > 4 * 1024 * 1024 {
        scale -= 1;
    }
    let order = (scale == 3).then(|| crop.subpixel_order(image)).flatten();
    if order.is_none() && crop.line_height >= 11 {
        scale = scale.min(2);
    }
    let recognize = |factor: usize, channels: Option<[usize; 3]>| {
        let pad = if crop.single_line { factor * 3 } else { 24 };
        let enhanced = match channels {
            Some(order) => crop.subpixels(image, order, pad),
            None => crop.enlarge(factor, pad),
        };
        if crop.single_line {
            read_line(engine, &enhanced, ((crop.height - 1) * factor) as i32, max)
        } else {
            read_bitmap(engine, &enhanced)
        }
    };

    let mut best = recognize(scale, order)?;
    if !crop.single_line {
        return read_block(engine, image, crop, max, best);
    }
    if crop.width > 600 || crop.line_height > 24 {
        return if best.is_empty() {
            read_bitmap(engine, image)
        } else {
            Ok(best)
        };
    }
    // 仅在界面短行上核对字形。其他字体即使无法复现，也不按字数盲目偏向较长的一次。
    if crop.ui_match(&best) {
        return Ok(best);
    }
    // 识别器偶尔将紧邻的数字断开，仅在合并后的整行与像素吻合时去掉空格。
    if best
        .as_bytes()
        .windows(3)
        .any(|v| v[0].is_ascii_digit() && v[1] == b' ' && v[2].is_ascii_digit())
    {
        let bytes = best.as_bytes();
        let joined: String = best
            .char_indices()
            .filter_map(|(i, c)| {
                let gap = c == ' '
                    && i > 0
                    && bytes[i - 1].is_ascii_digit()
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit);
                (!gap).then_some(c)
            })
            .collect();
        if crop.ui_match(&joined) {
            return Ok(joined);
        }
    }
    let retry = if scale == 3 {
        2
    } else if scale == 2 && available >= 3 {
        3
    } else {
        1
    };
    let other = recognize(retry, None)?;
    if other != best && crop.ui_match(&other) {
        return Ok(other);
    }
    if best.is_empty() {
        best = other;
    }
    if best.is_empty() && scale > 1 && retry != 1 {
        best = recognize(1, None)?;
    }
    if best.chars().any(|c| c.is_ascii_alphanumeric()) && available >= 2 {
        // 中文定位字对英文和数字有时反而造成干扰，使用纯灰度行交叉核对。
        let plain = read_bitmap(engine, &crop.enlarge(2, 24))?;
        if plain != best && crop.ui_match(&plain) {
            return Ok(plain);
        }
    }
    if image.width >= 32 && image.height >= 32 {
        let plain = read_bitmap(engine, image)?;
        if best.is_empty() || (plain != best && crop.ui_match(&plain)) {
            return Ok(plain);
        }
    }
    Ok(crop.numeric_tail(&best).unwrap_or(best))
}

fn read_block(
    engine: &Com<Ocr>,
    image: &Image,
    crop: &TextCrop,
    max: i32,
    best: String,
) -> Result<String, String> {
    let count = crop.bands.len();
    let short = (2..=5).contains(&count)
        && image.width <= 640
        && crop.bands.iter().all(|r| (5..=24).contains(&r.len()));
    let enhanced: Vec<_> = best.lines().collect();
    let incomplete = enhanced.len() < count;
    if !incomplete && (!short || crop.line_height < 14) {
        return Ok(best);
    }
    let original = read_bitmap(engine, image)?;
    let raw: Vec<_> = original.lines().collect();
    // 简短列表可能只返回其中一行。按原图的空行拆分，全部有结果才替换整段。
    if short && (incomplete || (original != best && raw.len() == count && enhanced.len() == count))
    {
        let stride = image.width as usize * 4;
        let mut lines = Vec::with_capacity(count);
        for (i, band) in crop.bands.iter().enumerate() {
            let top = band.start.saturating_sub(2);
            let bottom = (band.end + 2).min(image.height as usize);
            let row = Image {
                width: image.width,
                height: (bottom - top) as i32,
                pixels: image.pixels[top * stride..bottom * stride].to_vec(),
            };
            let Some(line) = TextCrop::from_image(&row).filter(|c| c.single_line) else {
                break;
            };
            let word = if raw.len() == count && line.ui_match(raw[i]) {
                raw[i].to_owned()
            } else if incomplete {
                // 已确认只剩一个文字带，不会再次分行。
                recognize_crop(engine, &row, &line, max)?
            } else {
                enhanced[i].to_owned()
            };
            if word.is_empty() {
                break;
            }
            lines.push(word);
        }
        if lines.len() == count {
            return Ok(lines.join("\r\n"));
        }
    }
    Ok(if raw.len() > enhanced.len() {
        original
    } else {
        best
    })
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
        // OcrResult.Text 会把相邻行连在一起，逐行读取以保留段落边界。
        let lines = Com::<OcrLines>::receive("读取文字行失败", |out| {
            (result.vt().lines)(result.raw(), out)
        })?;
        let mut count = 0;
        check((lines.vt().size)(lines.raw(), &mut count), "读取行数失败")?;
        let mut output = String::new();
        for i in 0..count {
            let line = Com::<OcrLine>::receive("读取文字行失败", |out| {
                (lines.vt().at)(lines.raw(), i, out)
            })?;
            let mut text = HString(ptr::null_mut());
            check(
                (line.vt().text)(line.raw(), &mut text.0),
                "读取识别文字失败",
            )?;
            let mut length = 0;
            let chars = WindowsGetStringRawBuffer(text.0, &mut length);
            if length == 0 || chars.is_null() {
                continue;
            }
            let raw = String::from_utf16_lossy(std::slice::from_raw_parts(chars, length as usize));
            let cleaned = clean_text(&raw);
            if !cleaned.is_empty() {
                if !output.is_empty() {
                    output.push_str("\r\n");
                }
                output.push_str(&cleaned);
            }
        }
        Ok(output)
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
    fn light_and_dark_ui_text_are_checked_against_the_actual_glyphs() {
        for dark in [false, true] {
            let img = sample("复制路径", 112, dark);
            let crop = TextCrop::from_image(&img).unwrap();
            assert!(crop.ui_match("复制路径"));
            assert!(!crop.ui_match("复制名称"));
            assert!(!crop.ui_match("复制径"));
        }
        assert_eq!(clean_text(" 文 件 ， 保 存 ！ "), "文件，保存！");
        assert_eq!(
            clean_text("版本 1.2 和 Hello World"),
            "版本 1.2 和 Hello World"
        );
    }

    #[test]
    #[ignore = "实调简体中文 Windows OCR，需安装简体中文语言包"]
    fn windows_ocr_restores_low_contrast_small_lines_and_line_breaks() {
        for (dpi, dark, low) in [(96, true, true), (112, false, false)] {
            let words = ["快捷启动", "文件搜索", "复制路径"];
            let lines = words.map(|text| sample(text, dpi, dark));
            let width = lines.iter().map(|line| line.width).max().unwrap() + 32;
            let height = lines.iter().map(|line| line.height).sum::<i32>() + 32;
            let mut pixels = lines[0].pixels[..4].repeat((width * height) as usize);
            let mut y = 16;
            for line in lines {
                for row in line.pixels.chunks_exact((line.width * 4) as usize) {
                    let start = ((y * width + 16) * 4) as usize;
                    pixels[start..start + row.len()].copy_from_slice(row);
                    y += 1;
                }
            }
            if low {
                for px in pixels.as_chunks_mut::<4>().0 {
                    for v in &mut px[..3] {
                        *v = 88 + *v / 4;
                    }
                }
            }
            let img = Image {
                width,
                height,
                pixels,
            };
            let crop = TextCrop::from_image(&img).unwrap();
            assert_eq!(crop.bands.len(), 3);
            assert_eq!(WindowsOcr.recognize(&img).unwrap(), words.join("\r\n"));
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
