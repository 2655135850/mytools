use std::{ptr, slice, thread, time::Duration};
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

pub(crate) const TEXT: u32 = 13;
pub(crate) const FILES: u32 = 15;
pub(crate) const DIB: u32 = 8;
pub(crate) const DIBV5: u32 = 17;

fn png_formats() -> [u32; 2] {
    use windows_sys::core::w;
    static PNG: std::sync::OnceLock<[u32; 2]> = std::sync::OnceLock::new();
    *PNG.get_or_init(|| unsafe {
        [
            RegisterClipboardFormatW(w!("PNG")),
            RegisterClipboardFormatW(w!("image/png")),
        ]
    })
}

/// 尊重密码管理器及系统剪贴板历史排除标志。调用方已打开剪贴板。
pub(crate) fn excluded() -> bool {
    use windows_sys::core::w;
    unsafe {
        for name in [
            w!("ExcludeClipboardContentFromMonitorProcessing"),
            w!("Clipboard Viewer Ignore"),
        ] {
            let format = RegisterClipboardFormatW(name);
            if format != 0 && IsClipboardFormatAvailable(format) != 0 {
                return true;
            }
        }
        let flag = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
        if flag == 0 || IsClipboardFormatAvailable(flag) == 0 {
            return false;
        }
        let block = GetClipboardData(flag);
        if block.is_null() || GlobalSize(block) < 4 {
            return true;
        }
        let p = GlobalLock(block).cast::<u32>();
        if p.is_null() {
            return true;
        }
        let skip = ptr::read_unaligned(p) == 0;
        GlobalUnlock(block);
        skip
    }
}

pub(crate) fn sensitive_text(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
        .any(|word| word.len() >= 16 && word.starts_with("sk-"))
}

pub fn has_text() -> bool {
    unsafe { IsClipboardFormatAvailable(TEXT) != 0 }
}

pub(crate) fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(FILES) != 0 }
}

pub(crate) fn may_have_image() -> bool {
    has_image() || has_files()
}

fn has_image() -> bool {
    [DIB, DIBV5]
        .into_iter()
        .chain(png_formats())
        .any(|f| f != 0 && unsafe { IsClipboardFormatAvailable(f) != 0 })
}

struct Open;

impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

/// 延迟渲染可能阻塞，仅读取后台线程所需的格式，释放剪贴板后再解码。
fn read<T>(get: impl FnOnce() -> Option<T>) -> Option<T> {
    for attempt in 0..6 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(12));
        }
        if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
            let _guard = Open;
            return if excluded() { None } else { get() };
        }
    }
    None
}

fn block(formats: &[u32], limit: usize) -> Option<(u32, Vec<u8>)> {
    for &format in formats {
        unsafe {
            if format == 0 || IsClipboardFormatAvailable(format) == 0 {
                continue;
            }
            let handle = GetClipboardData(format);
            if handle.is_null() {
                continue;
            }
            let size = GlobalSize(handle);
            if size == 0 || size > limit {
                continue;
            }
            let p = GlobalLock(handle).cast::<u8>();
            if p.is_null() {
                continue;
            }
            let data = slice::from_raw_parts(p, size).to_vec();
            GlobalUnlock(handle);
            return Some((format, data));
        }
    }
    None
}

pub(crate) fn history_block(limit: usize) -> Option<(u32, Vec<u8>)> {
    let [png, mime] = png_formats();
    read(|| block(&[FILES, DIB, DIBV5, png, mime, TEXT], limit))
}

pub(crate) enum Content {
    Text(String),
    Image(u32, Vec<u8>),
    File(std::path::PathBuf),
}

fn copied_file() -> Option<std::path::PathBuf> {
    use windows_sys::Win32::UI::Shell::DragQueryFileW;
    unsafe {
        let files = GetClipboardData(FILES);
        if files.is_null() || DragQueryFileW(files, u32::MAX, ptr::null_mut(), 0) != 1 {
            return None;
        }
        let len = DragQueryFileW(files, 0, ptr::null_mut(), 0);
        if !(1..=32767).contains(&len) {
            return None;
        }
        let mut buf = vec![0; len as usize + 1];
        if DragQueryFileW(files, 0, buf.as_mut_ptr(), len + 1) != len {
            return None;
        }
        Some(String::from_utf16(&buf[..len as usize]).ok()?.into())
    }
}

pub(crate) fn snapshot(text: bool, image: bool, folder: bool) -> Option<Content> {
    if !(text && has_text() || image && may_have_image() || folder && has_files()) {
        return None;
    }
    read(|| {
        // 浏览器复制图片时可能同时附带网址，优先保留用户看到的图像。
        if image && has_image() {
            let [png, mime] = png_formats();
            return block(&[png, mime, DIB, DIBV5], 96 * 1024 * 1024 + 124)
                .map(|(format, bytes)| Content::Image(format, bytes));
        }
        if (image || folder)
            && has_files()
            && let Some(file) = copied_file()
        {
            return Some(Content::File(file));
        }
        if text && has_text() {
            return unsafe { read_unicode_block(GetClipboardData(TEXT)) }.map(Content::Text);
        }
        None
    })
}

/// 调用方在读取期间持有剪贴板或自行管理内存块的生命周期。
unsafe fn read_unicode_block(block: HGLOBAL) -> Option<String> {
    if block.is_null() {
        return None;
    }
    // 读取长度受实际分配大小和 Windows 路径上限约束，拒绝截断后的内容。
    let units = unsafe { GlobalSize(block) / size_of::<u16>() }.min(32768);
    let data = unsafe { GlobalLock(block) }.cast::<u16>();
    if data.is_null() {
        return None;
    }
    let wide = unsafe { slice::from_raw_parts(data, units) };
    let text = wide
        .iter()
        .position(|&u| u == 0)
        .and_then(|end| String::from_utf16(&wide[..end]).ok());
    unsafe { GlobalUnlock(block) };
    text
}

pub(crate) fn write_clipboard(
    hwnd: HWND,
    format: u32,
    size: usize,
    fill: impl FnOnce(&mut [u8]),
) -> Result<(), String> {
    if hwnd.is_null() {
        return Err("缺少剪贴板所属窗口".into());
    }
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size);
        if block.is_null() {
            return Err("分配剪贴板内存失败".into());
        }
        let data = GlobalLock(block);
        if data.is_null() {
            GlobalFree(block);
            return Err("锁定剪贴板内存失败".into());
        }
        fill(slice::from_raw_parts_mut(data.cast(), size));
        GlobalUnlock(block);
        if OpenClipboard(hwnd) == 0 {
            GlobalFree(block);
            return Err("剪贴板正被其他程序占用，请重试".into());
        }
        let published = EmptyClipboard() != 0 && !SetClipboardData(format, block).is_null();
        CloseClipboard();
        // SetClipboardData 成功后由系统接管 HGLOBAL。
        if !published {
            GlobalFree(block);
            return Err("写入剪贴板失败".into());
        }
    }
    Ok(())
}

pub fn copy_text(hwnd: HWND, text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    write_clipboard(hwnd, TEXT, wide.len() * 2, |dest| unsafe {
        ptr::copy_nonoverlapping(wide.as_ptr().cast(), dest.as_mut_ptr(), dest.len());
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bounded_unicode_without_touching_the_system_clipboard() {
        let path = r#" "C:\示例 目录\子目录" "#;
        let wide: Vec<u16> = path.encode_utf16().chain([0, 1, 2]).collect();
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, 65536);
            assert!(!block.is_null());
            let data = GlobalLock(block).cast::<u16>();
            assert!(!data.is_null());
            ptr::write_bytes(data, 1, 32768);
            GlobalUnlock(block);
            assert!(read_unicode_block(block).is_none());
            let data = GlobalLock(block).cast::<u16>();
            assert!(!data.is_null());
            ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len());
            GlobalUnlock(block);
            let decoded = read_unicode_block(block);
            GlobalFree(block);
            assert_eq!(decoded.as_deref(), Some(path));
        }
    }
}
