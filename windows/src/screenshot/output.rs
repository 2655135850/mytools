use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::{mem, ptr, slice};

use windows_sys::Win32::Foundation::{HWND, SYSTEMTIME};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, DIB_RGB_COLORS, GdiFlush, HDC, SRCCOPY,
    StretchDIBits,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    GdipCreateBitmapFromScan0, GdipDisposeImage, GdipSaveImageToFile, GdiplusShutdown,
    GdiplusStartup, GdiplusStartupInput,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Shell::FOLDERID_Pictures;
use windows_sys::core::GUID;

use crate::app::clipboard::write_clipboard;
use super::overlay::{cleanup_surface, create_dib_surface};

/// 自顶向下、每行连续的 BGRA 像素，尺寸为物理像素。
#[derive(Clone)]
pub struct Image {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

fn byte_len(width: i32, height: i32) -> Result<usize, String> {
    let stride = width.checked_mul(4).filter(|size| *size > 0);
    match (stride, height) {
        (Some(stride), height) if height > 0 => (stride as usize)
            .checked_mul(height as usize)
            .filter(|len| *len <= isize::MAX as usize)
            .ok_or_else(|| "图像过大".to_string()),
        _ => Err("图像尺寸无效".into()),
    }
}

fn bitmap_info(width: i32, height: i32) -> BITMAPINFO {
    let mut info: BITMAPINFO = unsafe { mem::zeroed() };
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = height;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    info
}

impl Image {
    pub fn validate(&self) -> Result<(), String> {
        if byte_len(self.width, self.height)? != self.pixels.len() {
            return Err("图像像素数据不完整".into());
        }
        Ok(())
    }

    pub fn paint(&self, dc: HDC, x: i32, y: i32, width: i32, height: i32) {
        if self.validate().is_err() {
            return;
        }
        let info = bitmap_info(self.width, -self.height);
        unsafe {
            StretchDIBits(
                dc,
                x,
                y,
                width,
                height,
                0,
                0,
                self.width,
                self.height,
                self.pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }

    pub fn fill_box(&mut self, rect: windows_sys::Win32::Foundation::RECT, [b, g, r]: [u8; 3]) {
        if self.validate().is_err() {
            return;
        }
        let left = rect.left.max(0);
        let right = rect.right.min(self.width - 1);
        if left > right {
            return;
        }
        for y in rect.top.max(0)..=rect.bottom.min(self.height - 1) {
            let row = y as usize * self.width as usize;
            let range = (row + left as usize) * 4..(row + right as usize + 1) * 4;
            self.pixels[range]
                .as_chunks_mut::<4>()
                .0
                .fill([b, g, r, 255]);
        }
    }
    pub fn draw_line(&mut self, from: (i32, i32), to: (i32, i32), bgr: [u8; 3], thickness: i32) {
        if self.validate().is_err() {
            return;
        }
        let (mut x, mut y) = (
            from.0.clamp(0, self.width - 1),
            from.1.clamp(0, self.height - 1),
        );
        let (end_x, end_y) = (
            to.0.clamp(0, self.width - 1),
            to.1.clamp(0, self.height - 1),
        );
        let dx = i64::from((end_x - x).abs());
        let dy = -i64::from((end_y - y).abs());
        let step_x = (end_x - x).signum();
        let step_y = (end_y - y).signum();
        let mut error = dx + dy;
        let half = thickness / 2;
        let other = thickness - 1 - half;
        loop {
            for row in y.saturating_sub(half).max(0)..=y.saturating_add(other).min(self.height - 1)
            {
                for col in
                    x.saturating_sub(half).max(0)..=x.saturating_add(other).min(self.width - 1)
                {
                    if thickness > 3
                        && (2 * (row - y) + half - other).pow(2)
                            + (2 * (col - x) + half - other).pow(2)
                            > thickness * thickness
                    {
                        continue;
                    }
                    let index = (row as usize * self.width as usize + col as usize) * 4;
                    self.pixels[index..index + 3].copy_from_slice(&bgr);
                    self.pixels[index + 3] = 255;
                }
            }
            if (x, y) == (end_x, end_y) {
                break;
            }
            let twice = 2 * error;
            if twice >= dy {
                error += dy;
                x += step_x;
            }
            if twice <= dx {
                error += dx;
                y += step_y;
            }
        }
    }
}

pub fn from_dc(dc: HDC, x: i32, y: i32, width: i32, height: i32) -> Result<Image, String> {
    let len = byte_len(width, height)?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len)
        .map_err(|_| "截图所需内存不足")?;
    unsafe {
        let (dest, bitmap, old, bits) =
            create_dib_surface(dc, width, height).ok_or("创建选区图像失败")?;
        let ok = BitBlt(dest, 0, 0, width, height, dc, x, y, SRCCOPY) != 0 && GdiFlush() != 0;
        if ok {
            pixels.extend_from_slice(slice::from_raw_parts(bits, len));
        }
        cleanup_surface(dest, bitmap, old);
        if !ok {
            return Err("读取选区像素失败".into());
        }
    }
    // BI_RGB 的第四字节由显示驱动保留，统一设为不透明再交给 OCR 等消费者。
    for alpha in pixels.iter_mut().skip(3).step_by(4) {
        *alpha = 255;
    }
    Ok(Image {
        width,
        height,
        pixels,
    })
}

pub fn default_folder() -> Result<PathBuf, String> {
    Ok(crate::app::config::known_folder(&FOLDERID_Pictures, "系统图片目录")?.join("PanTools"))
}

pub fn save_to_folder(image: &Image, configured: Option<&Path>) -> Result<PathBuf, String> {
    match configured {
        Some(path) if path.is_absolute() => save(image, path),
        Some(_) => Err("截图保存目录需要填写完整路径".into()),
        None => save(image, &default_folder()?),
    }
}

pub fn save(image: &Image, folder: &Path) -> Result<PathBuf, String> {
    image.validate()?;
    fs::create_dir_all(folder)
        .map_err(|err| format!("创建截图目录 {} 失败：{err}", folder.display()))?;
    let mut now: SYSTEMTIME = unsafe { mem::zeroed() };
    unsafe { GetLocalTime(&mut now) };
    let name = format!(
        "截图_{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds
    );
    for index in 0.. {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!("_{index}")
        };
        let path = folder.join(format!("{name}{suffix}.png"));
        match File::create_new(&path) {
            Ok(reserved) => {
                drop(reserved);
                if let Err(message) = encode_png(image, &path) {
                    let _ = fs::remove_file(&path);
                    return Err(message);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("创建截图文件 {} 失败：{e}", path.display())),
        }
    }
    unreachable!()
}

fn encode_png(image: &Image, path: &Path) -> Result<(), String> {
    let filename: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    write_png(image, |bitmap, encoder| unsafe {
        GdipSaveImageToFile(bitmap.cast(), filename.as_ptr(), encoder, ptr::null())
    })
}

impl Image {
    /// 直接编码到内存流。仅取流的有效长度，避免将分配块尾部一同上传。
    pub(crate) fn png_bytes(&self) -> Result<Vec<u8>, String> {
        use std::ffi::c_void;
        use windows_sys::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
        use windows_sys::Win32::Graphics::GdiPlus::GdipSaveImageToStream;
        type Raw = *mut c_void;
        unsafe {
            let mut stream = ptr::null_mut();
            if CreateStreamOnHGlobal(ptr::null_mut(), 1, &mut stream) < 0 {
                return Err("无法创建图片内存流".into());
            }
            // IUnknown::Release、ISequentialStream::Read、IStream::Seek。
            let table = *stream.cast::<*const Raw>();
            let release: extern "system" fn(Raw) -> u32 = mem::transmute(*table.add(2));
            let read: extern "system" fn(Raw, *mut u8, u32, *mut u32) -> i32 =
                mem::transmute(*table.add(3));
            let seek: extern "system" fn(Raw, i64, u32, *mut u64) -> i32 =
                mem::transmute(*table.add(5));
            let result = write_png(self, |bitmap, encoder| {
                GdipSaveImageToStream(bitmap.cast(), stream, encoder, ptr::null())
            })
            .and_then(|()| {
                let mut size = 0;
                if seek(stream, 0, 2, &mut size) < 0
                    || seek(stream, 0, 0, ptr::null_mut()) < 0
                    || size == 0
                    || size > 16 * 1024 * 1024
                {
                    return Err("无法读取图片或图片超过 16 MiB，请缩小选区".into());
                }
                let mut data = vec![0; size as usize];
                let mut count = 0;
                if read(stream, data.as_mut_ptr(), size as u32, &mut count) < 0
                    || count as u64 != size
                {
                    return Err("读取图片内存流失败".into());
                }
                Ok(data)
            });
            release(stream);
            result
        }
    }
}

fn write_png(
    image: &Image,
    save: impl FnOnce(*mut windows_sys::Win32::Graphics::GdiPlus::GpBitmap, &GUID) -> i32,
) -> Result<(), String> {
    image.validate()?;
    const PNG_ENCODER: GUID = GUID::from_u128(0x557cf406_1a04_11d3_9a73_0000f81ef32e);
    const PIXEL_FORMAT_32BPP_RGB: i32 = (1 << 17) | (32 << 8) | 9;
    let startup = GdiplusStartupInput {
        GdiplusVersion: 1,
        DebugEventCallback: 0,
        SuppressBackgroundThread: 0,
        SuppressExternalCodecs: 1,
    };
    // 仅编码时初始化系统编码器，像素借用持续到 GdipDisposeImage。
    unsafe {
        let mut token = 0;
        let mut status = GdiplusStartup(&mut token, &startup, ptr::null_mut());
        if status != 0 {
            return Err(format!("启动 PNG 编码器失败（{status}）"));
        }
        let mut bitmap = ptr::null_mut();
        status = GdipCreateBitmapFromScan0(
            image.width,
            image.height,
            image.width * 4,
            PIXEL_FORMAT_32BPP_RGB,
            image.pixels.as_ptr(),
            &mut bitmap,
        );
        if status == 0 {
            status = save(bitmap, &PNG_ENCODER);
            GdipDisposeImage(bitmap.cast());
        }
        GdiplusShutdown(token);
        if status != 0 {
            return Err(format!("写入 PNG 失败（{status}）"));
        }
    }
    Ok(())
}

pub fn copy(hwnd: HWND, image: &Image) -> Result<(), String> {
    const CF_DIB: u32 = 8;
    image.validate()?;
    let header = bitmap_info(image.width, image.height).bmiHeader;
    let stride = image.width as usize * 4;
    let header_size = size_of::<BITMAPINFOHEADER>();
    write_clipboard(hwnd, CF_DIB, header_size + image.pixels.len(), |dest| {
        let (dib_header, data) = dest.split_at_mut(header_size);
        unsafe { ptr::write_unaligned(dib_header.as_mut_ptr().cast(), header) }
        for (target, source) in data
            .chunks_exact_mut(stride)
            .zip(image.pixels.rchunks_exact(stride))
        {
            target.copy_from_slice(source);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::GdiPlus::{GdipBitmapGetPixel, GdipCreateBitmapFromFile};

    #[test]
    fn png_round_trip_preserves_bgra_channels_and_row_order() {
        let exe = std::env::current_exe().unwrap();
        let folder = exe.parent().unwrap().join(format!(
            "PanTools-png-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let image = Image {
            width: 1,
            height: 2,
            pixels: vec![0, 0, 255, 0, 255, 0, 0, 0],
        };
        let first = save(&image, &folder).unwrap();
        let second = save(&image, &folder).unwrap();
        let distinct = first != second && first.exists() && second.exists();
        let signature = fs::read(&first).unwrap();
        let filename: Vec<_> = first.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut colors = [0u32; 2];
        unsafe {
            let startup = GdiplusStartupInput {
                GdiplusVersion: 1,
                DebugEventCallback: 0,
                SuppressBackgroundThread: 0,
                SuppressExternalCodecs: 1,
            };
            let mut token = 0;
            assert_eq!(GdiplusStartup(&mut token, &startup, ptr::null_mut()), 0);
            let mut bmp = ptr::null_mut();
            assert_eq!(GdipCreateBitmapFromFile(filename.as_ptr(), &mut bmp), 0);
            for (row, color) in colors.iter_mut().enumerate() {
                assert_eq!(GdipBitmapGetPixel(bmp, 0, row as i32, color), 0);
            }
            GdipDisposeImage(bmp.cast());
            GdiplusShutdown(token);
        }
        fs::remove_file(first).unwrap();
        fs::remove_file(second).unwrap();
        fs::remove_dir(folder).unwrap();
        assert!(distinct);
        assert_eq!(&signature[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(colors, [0xffff0000, 0xff0000ff]);
    }
}
