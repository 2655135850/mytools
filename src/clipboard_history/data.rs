//! 从一次打开的剪贴板中获取一份可独立恢复的内容，不保存外部程序的句柄。
use crate::app::clipboard;
use std::{ptr, slice, thread, time::Duration};
use windows_sys::Win32::{
    Foundation::HWND,
    System::{
        DataExchange::*,
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
    },
};
use windows_sys::core::w;

const TEXT: u32 = 13;
const FILES: u32 = 15;
const DIB: u32 = 8;
const DIBV5: u32 = 17;
const MAX_ITEM: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct Entry {
    pub format: u32,
    pub bytes: Vec<u8>,
    pub kind: &'static str,
    pub preview: String,
}

impl Entry {
    /// 仅预览可验证尺寸的未压缩 RGB 位图。其他格式仍可恢复原始内容。
    pub fn bitmap(&self) -> Option<(i32, i32, u16, &[u8])> {
        let b = &self.bytes;
        if self.format != DIB || u32_at(b, 0)? != 40 || u32_at(b, 16)? != 0 || u32_at(b, 32)? != 0 {
            return None;
        }
        let width = u32_at(b, 4)? as i32;
        let height = u32_at(b, 8)? as i32;
        let bits = (u32_at(b, 12)? >> 16) as u16;
        if !(1..=65535).contains(&width)
            || !(1..=65535).contains(&height.unsigned_abs())
            || !matches!(bits, 24 | 32)
        {
            return None;
        }
        let stride = (width as usize * bits as usize).div_ceil(32) * 4;
        let len = stride.checked_mul(height.unsigned_abs() as usize)?;
        Some((width, height, bits, b.get(40..40 + len)?))
    }

    pub fn restore(&self, hwnd: HWND) -> Result<(), String> {
        // 只恢复 CF_HDROP，不重放文件剪切的移动标记。
        clipboard::write_clipboard(hwnd, self.format, self.bytes.len(), |out| {
            out.copy_from_slice(&self.bytes)
        })
    }

    fn decode(format: u32, mut bytes: Vec<u8>) -> Option<Self> {
        let (kind, preview) = match format {
            TEXT => {
                let end = bytes.as_chunks::<2>().0.iter().position(|p| *p == [0, 0])?;
                if end == 0 || end > 1024 * 1024 {
                    return None;
                }
                bytes.truncate((end + 1) * 2);
                bytes.shrink_to_fit();
                let wide = words(&bytes[..end * 2]);
                let text = String::from_utf16(&wide).ok()?;
                if clipboard::sensitive_text(&text) {
                    return None;
                }
                let summary = text
                    .split_whitespace()
                    .take(40)
                    .collect::<Vec<_>>()
                    .join(" ");
                let preview = summary.chars().take(130).collect::<String>();
                (
                    "文字",
                    if preview.is_empty() {
                        format!("空白字符 · {end}")
                    } else {
                        preview
                    },
                )
            }
            FILES => ("文件", files_summary(&bytes)?),
            DIB | DIBV5 => {
                let size = u32_at(&bytes, 0)? as usize;
                if !(40..=bytes.len()).contains(&size) {
                    return None;
                }
                let width = u32_at(&bytes, 4)? as i32;
                let height = (u32_at(&bytes, 8)? as i32).checked_abs()?;
                if width <= 0 || height == 0 {
                    return None;
                }
                (
                    "图片",
                    format!("{width} × {height}  ·  {} KB", bytes.len().div_ceil(1024)),
                )
            }
            _ if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
                ("图片", format!("PNG  ·  {} KB", bytes.len().div_ceil(1024)))
            }
            _ => return None,
        };
        Some(Self {
            format,
            bytes,
            kind,
            preview,
        })
    }
}

fn words(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| u16::from_le_bytes(*v))
        .collect()
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn files_summary(bytes: &[u8]) -> Option<String> {
    // DROPFILES.pFiles 是相对于头部的偏移。现代资源管理器使用双零终止的 UTF-16 列表。
    let offset = u32_at(bytes, 0)? as usize;
    if offset < 20 || u32_at(bytes, 16)? == 0 || bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let wide = words(bytes.get(offset..)?);
    let last = wide.windows(2).position(|w| w == [0, 0])?;
    let mut names = wide[..last].split(|&c| c == 0);
    let first = String::from_utf16(names.next()?).ok()?;
    let name = std::path::Path::new(&first).file_name()?.to_string_lossy();
    let n = 1 + names.count();
    Some(if n == 1 {
        name.into_owned()
    } else {
        format!("{name} 等 {n} 项")
    })
}

struct Open;
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

pub(super) fn capture() -> Option<Entry> {
    for attempt in 0..6 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(12))
        }
        unsafe {
            if OpenClipboard(ptr::null_mut()) == 0 {
                continue;
            }
            let _guard = Open;
            if clipboard::excluded() {
                return None;
            }
            let png = RegisterClipboardFormatW(w!("PNG"));
            for format in [FILES, TEXT, DIB, DIBV5, png] {
                if format == 0 || IsClipboardFormatAvailable(format) == 0 {
                    continue;
                }
                let handle = GetClipboardData(format);
                if handle.is_null() {
                    continue;
                }
                let size = GlobalSize(handle);
                if size == 0 || size > MAX_ITEM {
                    return None;
                }
                let p = GlobalLock(handle).cast::<u8>();
                if p.is_null() {
                    continue;
                }
                let data = slice::from_raw_parts(p, size).to_vec();
                GlobalUnlock(handle);
                drop(_guard);
                return Entry::decode(format, data);
            }
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
    #[test]
    fn text_keeps_line_breaks_and_skips_keys() {
        let entry = Entry::decode(TEXT, wide("中\r\n文\0extra")).unwrap();
        assert_eq!(entry.bytes, wide("中\r\n文\0"));
        assert_eq!(entry.preview, "中 文");
        assert!(Entry::decode(TEXT, wide("sk-example-data-not-a-secret\0")).is_none());
        assert!(Entry::decode(TEXT, wide("missing terminator")).is_none());
    }
    #[test]
    fn file_list_and_image_previews_are_bounded() {
        let mut header = vec![0; 20];
        header[0] = 20;
        header[16] = 1;
        header.extend(wide("C:\\文档.txt\0C:\\图.png\0\0"));
        assert_eq!(files_summary(&header).as_deref(), Some("文档.txt 等 2 项"));
        header[0] = 255;
        assert!(files_summary(&header).is_none());
        let mut dib = vec![0; 48];
        dib[0] = 40;
        dib[4] = 2;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        let mut image = Entry::decode(DIB, dib).unwrap();
        assert!(image.preview.starts_with("2 × 1"));
        assert_eq!(image.bitmap().unwrap().3.len(), 8);
        image.bytes.pop();
        assert!(image.bitmap().is_none());
    }
}
