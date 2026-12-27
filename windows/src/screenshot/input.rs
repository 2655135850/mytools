//! 将剪贴板快照转换为截图工具使用的自顶向下 BGRA。只处理图像数据和单个本地图片文件。
use super::output::Image;
use crate::app::clipboard::{DIB, DIBV5};
use std::{mem, ptr};
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::UI::Shell::SHCreateMemStream;

fn image_size(w: i32, h: i32) -> Option<usize> {
    if !(1..=65535).contains(&w) || !(1..=65535).contains(&h) {
        return None;
    }
    let size = w as usize * h as usize * 4;
    (size <= 96 * 1024 * 1024).then_some(size)
}

// 截图工具按不透明 RGB 显示和导出，透明部分合成白色，避免泄露透明像素内隐藏的文字。
fn flatten(pixels: &mut [u8]) {
    for p in pixels.as_chunks_mut::<4>().0 {
        let alpha = p[3] as u16;
        for c in &mut p[..3] {
            *c = 255 - (((255 - *c) as u16 * alpha + 127) / 255) as u8;
        }
        p[3] = 255;
    }
}

impl Image {
    pub(crate) fn copied_file(path: &std::path::Path) -> Option<Self> {
        use std::{
            fs,
            io::Read,
            os::windows::fs::MetadataExt,
            path::{Component, Prefix},
        };
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW,
        };
        let Component::Prefix(prefix) = path.components().next()? else {
            return None;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return None;
        };
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp")
            || !path.is_absolute()
            || path.to_str()?[2..].contains(':')
            || path.components().any(|c| c == Component::ParentDir)
        {
            return None;
        }
        // 不跟随网络映射、联接点或云端占位文件，普通路径文本不会进入此分支。
        let root = [letter as u16, 58, 92, 0];
        const DRIVE_FIXED: u32 = 3;
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            return None;
        }
        for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
            if fs::symlink_metadata(ancestor).ok()?.file_attributes()
                & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
            {
                return None;
            }
        }
        const LIMIT: u64 = 32 * 1024 * 1024;
        let file = fs::File::open(path).ok()?;
        let info = file.metadata().ok()?;
        if !info.is_file() || info.len() > LIMIT {
            return None;
        }
        let mut b = Vec::with_capacity(info.len() as usize);
        file.take(LIMIT + 1).read_to_end(&mut b).ok()?;
        if b.len() as u64 > LIMIT {
            return None;
        }
        match ext.as_str() {
            "png" => png(&b),
            "jpg" | "jpeg" if b.starts_with(&[255, 216, 255]) => decode(&b),
            "bmp" if b.starts_with(b"BM") => decode(&b),
            _ => None,
        }
    }

    pub(crate) fn from_clipboard(format: u32, bytes: &[u8]) -> Option<Self> {
        match format {
            DIB | DIBV5 => dib(bytes),
            _ => png(bytes),
        }
    }
}

fn dib(b: &[u8]) -> Option<Image> {
    let field = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let header = field(0)? as usize;
    let width = field(4)? as i32;
    let rows = field(8)? as i32;
    let height = rows.checked_abs()?;
    let len = image_size(width, height)?;
    let bits = field(12)?;
    let compression = field(16)?;
    if !matches!(header, 40 | 52 | 56 | 108 | 124)
        || bits as u16 != 1
        || !matches!(bits >> 16, 24 | 32)
        || !matches!(compression, 0 | 3)
        || field(32)? != 0
    {
        return None;
    }
    let mut offset = header;
    if compression == 3 {
        if (field(40)?, field(44)?, field(48)?) != (0xff0000, 0xff00, 0xff) {
            return None;
        }
        if header == 40 {
            offset += 12;
        }
    }
    let alpha = header >= 56 && field(52)? == 0xff000000;
    let pixel = (bits >> 16) as usize / 8;
    let row = width as usize * pixel;
    let stride = row.next_multiple_of(4);
    let source = b.get(offset..offset + stride * height as usize)?;
    let mut pixels = vec![255; len];
    for (y, out) in pixels.chunks_exact_mut(width as usize * 4).enumerate() {
        let index = if rows < 0 { y } else { height as usize - y - 1 };
        let input = &source[index * stride..][..row];
        if pixel == 4 {
            out.copy_from_slice(input);
        } else {
            for (dst, src) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(input.as_chunks::<3>().0)
            {
                dst[..3].copy_from_slice(src);
            }
        }
    }
    if alpha {
        flatten(&mut pixels);
    }
    Some(Image {
        width,
        height,
        pixels,
    })
}

fn png(bytes: &[u8]) -> Option<Image> {
    // 先检查 IHDR，拒绝超过像素预算的压缩图，再交给 Windows 解码。
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return None;
    }
    let width = i32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    let height = i32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
    image_size(width, height)?;
    decode(bytes)
}

fn decode(bytes: &[u8]) -> Option<Image> {
    let count = u32::try_from(bytes.len()).ok()?;
    let mut image = None;
    unsafe {
        let startup = GdiplusStartupInput {
            GdiplusVersion: 1,
            SuppressExternalCodecs: 1,
            ..mem::zeroed()
        };
        let mut token = 0;
        if GdiplusStartup(&mut token, &startup, ptr::null_mut()) != 0 {
            return None;
        }
        let stream = SHCreateMemStream(bytes.as_ptr(), count);
        if !stream.is_null() {
            let mut bitmap = ptr::null_mut();
            if GdipCreateBitmapFromStream(stream, &mut bitmap) == 0 {
                image = bitmap_pixels(bitmap);
                GdipDisposeImage(bitmap.cast());
            }
            // GDI+ 读取期间必须保留 IStream，释放位图后再调用 IUnknown::Release。
            let table = *stream.cast::<*const *mut std::ffi::c_void>();
            let release: extern "system" fn(*mut std::ffi::c_void) -> u32 =
                mem::transmute(*table.add(2));
            release(stream);
        }
        GdiplusShutdown(token);
    }
    image
}

unsafe fn bitmap_pixels(bitmap: *mut GpBitmap) -> Option<Image> {
    const ARGB: i32 = 0x26200a;
    let (mut w, mut h) = (0u32, 0u32);
    unsafe {
        if GdipGetImageWidth(bitmap.cast(), &mut w) != 0
            || GdipGetImageHeight(bitmap.cast(), &mut h) != 0
        {
            return None;
        }
    }
    let (width, height) = (w as i32, h as i32);
    let mut pixels = vec![0; image_size(width, height)?];
    let rect = Rect {
        X: 0,
        Y: 0,
        Width: width,
        Height: height,
    };
    let mut data = BitmapData {
        Width: w,
        Height: h,
        Stride: width * 4,
        PixelFormat: ARGB,
        Scan0: pixels.as_mut_ptr().cast(),
        Reserved: 0,
    };
    unsafe {
        if GdipBitmapLockBits(
            bitmap,
            &rect,
            (ImageLockModeRead | ImageLockModeUserInputBuf) as u32,
            ARGB,
            &mut data,
        ) != 0
            || GdipBitmapUnlockBits(bitmap, &mut data) != 0
        {
            return None;
        }
    }
    flatten(&mut pixels);
    Some(Image {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bottom_up_padded_rgb_and_top_down_v5_masks() {
        let mut b = vec![0; 40];
        b[0] = 40;
        b[4] = 1;
        b[8] = 2;
        b[12] = 1;
        b[14] = 24;
        b.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(dib(&b).unwrap().pixels, [4, 5, 6, 255, 1, 2, 3, 255]);
        assert!(dib(&b[..47]).is_none());
        b[0] = 124;
        b[8..12].copy_from_slice(&(-2i32).to_le_bytes());
        b[14] = 32;
        b[16] = 3;
        b.resize(124, 0);
        b[40..56].copy_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255]);
        b.extend([10, 20, 30, 0, 40, 50, 60, 255]);
        assert_eq!(
            dib(&b).unwrap().pixels,
            [255, 255, 255, 255, 40, 50, 60, 255]
        );
        b[4..8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(dib(&b).is_none());
    }

    #[test]
    fn only_local_image_files_are_decoded() {
        let img = Image {
            width: 1,
            height: 2,
            pixels: vec![16, 32, 64, 255, 128, 64, 32, 255],
        };
        let exe = std::env::current_exe().unwrap();
        let path = exe
            .parent()
            .unwrap()
            .join(format!("test-image-{}.PNG", std::process::id()));
        std::fs::write(&path, img.png_bytes().unwrap()).unwrap();
        let read = Image::copied_file(&path);
        std::fs::remove_file(path).unwrap();
        assert_eq!(read.unwrap().pixels, img.pixels);
        for file in [
            r"\\server\share\file.jpg",
            r"\\?\C:\file.png",
            r"C:\file.txt:photo.png",
            r"C:\a\..\file.png",
            r"file.bmp",
        ] {
            assert!(Image::copied_file(std::path::Path::new(file)).is_none());
        }
    }

    #[test]
    fn png_round_trip_and_oversize_rejection() {
        let img = Image {
            width: 2,
            height: 1,
            pixels: vec![16, 32, 64, 255, 128, 64, 32, 255],
        };
        let mut b = img.png_bytes().unwrap();
        assert_eq!(png(&b).unwrap().pixels, img.pixels);
        b[16..20].copy_from_slice(&i32::MAX.to_be_bytes());
        assert!(png(&b).is_none());
        assert!(png(&b[..10]).is_none());
    }
}
