use std::{ptr, slice, thread, time::Duration};
use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

const CF_UNICODETEXT: u32 = 13;

/// 尊重密码管理器及系统剪贴板历史排除标志。调用方已打开剪贴板。
pub(crate) fn excluded() -> bool {
    use windows_sys::core::w;
    unsafe {
        for name in [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("Clipboard Viewer Ignore")] {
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
    unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 }
}

/// 仅在工具触发后的工作线程读取。延迟渲染或短暂占用不会卡住鼠标钩子。
pub fn read_text() -> Option<String> {
    if !has_text() {
        return None;
    }
    for attempt in 0..4 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(12));
        }
        unsafe {
            if OpenClipboard(ptr::null_mut()) == 0 {
                continue;
            }
            let text = if excluded() {
                None
            } else {
                read_unicode_block(GetClipboardData(CF_UNICODETEXT))
            };
            CloseClipboard();
            return text;
        }
    }
    None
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
    write_clipboard(hwnd, CF_UNICODETEXT, wide.len() * 2, |dest| unsafe {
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
