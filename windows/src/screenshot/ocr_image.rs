//! 仅处理离线识字的临时像素，不修改截图、标注与 AI 输入。
use super::output::Image;
use std::ptr;

/// 为小选区估计底色并增强笔画。保留灰度过渡，避免二值化抹掉细笔画。
pub(super) struct TextCrop {
    gray: Vec<i32>,
    stride: usize,
    left: usize,
    top: usize,
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) single_line: bool,
    pub(super) bands: Vec<std::ops::Range<usize>>,
    pub(super) line_height: usize,
    light_on_dark: bool,
}

impl TextCrop {
    pub(super) fn from_image(image: &Image) -> Option<Self> {
        let w = image.width as usize;
        let h = image.height as usize;
        let mut gray: Vec<_> = image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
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
        // 按有笔画的行估计字号，外部留白和多行选区的总高度不能代表单字高度。
        let mut bands = Vec::new();
        let mut gap = 0;
        let mut start = top;
        for y in top..bottom {
            if gray[y * w + left..y * w + right].iter().all(|&v| v >= 225) {
                gap += 1;
            } else {
                if gap >= 3 {
                    bands.push(start..y - gap);
                    start = y;
                }
                gap = 0;
            }
        }
        bands.push(start..bottom);
        let line_count = bands.len();
        let mut heights: Vec<_> = bands.iter().map(|r| r.len()).collect();
        let line_height = *heights.select_nth_unstable(line_count / 2).1;
        let single_line = line_count == 1 && (5..=42).contains(&height) && width <= height * 24;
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
            bands,
            line_height,
            light_on_dark: light > dark,
        })
    }

    // ClearType 在水平方向把不同位置的覆盖率写入 R/G/B。比较相邻像素交界处
    // 的通道连续性，只有稳定呈现一种排列时才还原子像素，避免把彩色图案当成文字。
    pub(super) fn subpixel_order(&self, image: &Image) -> Option<[usize; 3]> {
        let mut rgb = 0u64;
        let mut bgr = 0u64;
        for row in image.pixels.chunks_exact(self.stride * 4) {
            for x in 1..self.stride {
                let i = x * 4;
                rgb += row[i - 4].abs_diff(row[i + 2]) as u64;
                bgr += row[i - 2].abs_diff(row[i]) as u64;
            }
        }
        if rgb.min(bgr) * 4 >= rgb.max(bgr) * 3 || rgb.max(bgr) < 100 {
            None
        } else if rgb < bgr {
            Some([2, 1, 0])
        } else {
            Some([0, 1, 2])
        }
    }

    pub(super) fn subpixels(&self, image: &Image, order: [usize; 3], pad: usize) -> Image {
        let width = self.width * 3 + 2 * pad;
        let height = self.height * 3 + 2 * pad;
        let mut pixels = vec![255; width * height * 4];
        let mut min = u8::MAX;
        let mut max = 0;
        for p in image.pixels.as_chunks::<4>().0 {
            min = min.min(p[0]).min(p[1]).min(p[2]);
            max = max.max(p[0]).max(p[1]).max(p[2]);
        }
        let contrast = (max - min).max(1) as u32;
        let normalize = |v: u8| {
            let intensity = if self.light_on_dark { max - v } else { v - min };
            intensity as u32 * 255 / contrast
        };
        for y in 0..self.height * 3 {
            let pos = y.div_ceil(3);
            let weight = ((y + 2) % 3) as u32;
            let start = |dy: usize| ((self.top + dy) * self.stride + self.left) * 4;
            let a = start(pos.saturating_sub(1));
            let b = start(pos.min(self.height - 1));
            let mut dst = ((y + pad) * width + pad) * 4;
            for x in 0..self.width {
                for channel in order {
                    let offset = x * 4 + channel;
                    let top = normalize(image.pixels[a + offset]);
                    let bottom = normalize(image.pixels[b + offset]);
                    let value = (top * (3 - weight) + bottom * weight + 1) / 3;
                    pixels[dst..dst + 3].fill(value as u8);
                    dst += 4;
                }
            }
        }
        Image {
            width: width as i32,
            height: height as i32,
            pixels,
        }
    }

    // 中文引擎可能把数字间的小点当成逗号，把短横线当成“一”。
    // 从右往左核对每个数字和间隔的实际墨迹，笔画粘连或形状不确定时保留原文。
    pub(super) fn numeric_tail(&self, text: &str) -> Option<String> {
        if !self.single_line || !text.ends_with(|ch: char| ch.is_ascii_digit()) {
            return None;
        }
        let separator = |c: char| matches!(c, '.' | '．' | '，' | ',' | '·' | '-' | '一' | '。');
        let suffix = text
            .rsplit(|c: char| !c.is_ascii_digit() && !separator(c) && c != ' ')
            .next()?;
        let suffix = suffix.trim_start_matches(|c: char| !c.is_ascii_digit());
        if !suffix.contains(separator) {
            return None;
        }
        if suffix
            .as_bytes()
            .windows(3)
            .any(|c| c[0].is_ascii_digit() && c[1] == b' ' && c[2].is_ascii_digit())
        {
            return None;
        }
        let ink = |x: usize| {
            let mut top = self.height;
            let mut bottom = 0;
            for y in 0..self.height {
                if self.gray[(self.top + y) * self.stride + self.left + x] < 166 {
                    top = top.min(y);
                    bottom = y + 1;
                }
            }
            (top, bottom)
        };
        let mut runs = Vec::new();
        let mut x = self.width;
        while x > 0 {
            x -= 1;
            let (mut top, mut bottom) = ink(x);
            if bottom == 0 {
                continue;
            }
            let right = x + 1;
            while x > 0 {
                let (a, b) = ink(x - 1);
                if b == 0 {
                    break;
                }
                top = top.min(a);
                bottom = bottom.max(b);
                x -= 1;
            }
            runs.push((right - x, top, bottom));
        }
        let (_, first, baseline) = *runs.first()?;
        let h = baseline - first;
        if h < 6 {
            return None;
        }
        let mut out = String::new();
        let mut tokens = suffix.chars().rev().filter(|&c| c != ' ');
        for (width, top, bottom) in runs {
            let Some(ch) = tokens.next() else {
                break;
            };
            let height = bottom - top;
            if ch.is_ascii_digit() {
                if height.abs_diff(h) > 2 || bottom.abs_diff(baseline) > 1 || width > h {
                    return None;
                }
                out.push(ch);
            } else if height * 3 <= h && height <= width + 1 && width * 3 <= h && bottom == baseline
            {
                out.push('.');
            } else if height * 3 <= h
                && width >= 2 * height
                && width <= h
                && (top + bottom).abs_diff(first + baseline) <= h / 2
            {
                out.push('-');
            } else {
                return None;
            }
        }
        if tokens.next().is_some() {
            return None;
        }
        let mut result = text[..text.len() - suffix.len()].to_owned();
        result.extend(out.chars().rev());
        Some(result)
    }

    // 对小号界面文字，仅在本程序的界面字体能复现原有笔画时才据此改选另一份 OCR 结果。
    pub(super) fn ui_match(&self, text: &str) -> bool {
        use super::overlay::{cleanup_surface, create_dib_surface};
        use crate::app::theme::{FontSet, draw_text, measure_text_width};
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{
            BLACKNESS, DT_SINGLELINE, DT_VCENTER, GdiFlush, PatBlt, SetBkMode, TRANSPARENT,
            WHITENESS,
        };
        if text.is_empty() || text.contains(['\n', '\r']) || text.chars().count() > 128 {
            return false;
        }
        let width = self.width as i32 + 40;
        let height = self.height as i32 + 16;
        unsafe {
            let Some((dc, bmp, old, bits)) = create_dib_surface(ptr::null_mut(), width, height)
            else {
                return false;
            };
            SetBkMode(dc, TRANSPARENT as i32);
            let matches = (self.line_height.max(10)..=(self.line_height * 3 / 2 + 1)).any(|px| {
                // caption 的基准字号为 96 DPI 下的 12 像素。
                let fonts = FontSet::new((px * 96 / 12) as u32);
                // 句末全角标点可能占满字宽，但右侧只有空白。
                let margin = if text.ends_with(['，', '。', '！', '？', '：', '；']) {
                    px as u32
                } else {
                    5
                };
                if measure_text_width(dc, text, fonts.caption).abs_diff(self.width as i32) > margin
                {
                    return false;
                }
                let (bg, fg) = if self.light_on_dark {
                    (BLACKNESS, 0xffffff)
                } else {
                    (WHITENESS, 0)
                };
                PatBlt(dc, 0, 0, width, height, bg);
                draw_text(
                    dc,
                    text,
                    RECT {
                        left: 5,
                        top: 0,
                        right: width,
                        bottom: height,
                    },
                    fonts.caption,
                    fg,
                    DT_SINGLELINE | DT_VCENTER,
                );
                if GdiFlush() == 0 {
                    return false;
                }
                let pixels =
                    std::slice::from_raw_parts(bits, (width * height * 4) as usize).to_vec();
                let Some(other) = Self::from_image(&Image {
                    width,
                    height,
                    pixels,
                }) else {
                    return false;
                };
                if self.width != other.width || self.height != other.height {
                    return false;
                }
                let mut diff = 0;
                let mut ink = 0;
                for y in 0..self.height {
                    let a = (y + self.top) * self.stride + self.left;
                    let b = (y + other.top) * other.stride + other.left;
                    for x in 0..self.width {
                        diff += (self.gray[a + x] - other.gray[b + x]).abs();
                        ink += 255 - self.gray[a + x];
                    }
                }
                diff * 18 < ink
            });
            cleanup_surface(dc, bmp, old);
            matches
        }
    }

    pub(super) fn enlarge(&self, scale: usize, pad: usize) -> Image {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subpixel_filter_keeps_grayscale_and_handles_both_channel_orders() {
        let mut image = Image {
            width: 24,
            height: 12,
            pixels: vec![255; 24 * 12 * 4],
        };
        for y in 2..10 {
            for x in [4, 10, 16] {
                let i = 4 * (y * 24 + x);
                image.pixels[i..i + 12]
                    .copy_from_slice(&[0, 112, 255, 255, 0, 0, 0, 255, 255, 112, 0, 255]);
            }
        }
        let crop = TextCrop::from_image(&image).unwrap();
        assert_eq!(crop.subpixel_order(&image), Some([2, 1, 0]));
        let res = crop.subpixels(&image, [2, 1, 0], 9);
        assert!(res.validate().is_ok());
        assert_eq!(res.width, crop.width as i32 * 3 + 18);
        for px in image.pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        assert_eq!(crop.subpixel_order(&image), Some([0, 1, 2]));
        for px in image.pixels.as_chunks_mut::<4>().0 {
            let gray = px[1];
            px[..3].fill(gray);
        }
        assert!(crop.subpixel_order(&image).is_none());
    }

    #[test]
    fn numeric_separators_need_matching_ink_and_digit_boundaries() {
        let number = |mark: std::ops::Range<usize>, rows: std::ops::Range<usize>| {
            let mut image = Image {
                width: 32,
                height: 18,
                pixels: vec![255; 32 * 18 * 4],
            };
            for (xs, ys) in [
                (2..7, 3..13),
                (13..17, 3..13),
                (21..27, 3..13),
                (mark, rows),
            ] {
                for y in ys {
                    for x in xs.clone() {
                        let offset = 4 * (y * 32 + x);
                        image.pixels[offset..offset + 3].fill(0);
                    }
                }
            }
            TextCrop::from_image(&image).unwrap()
        };
        let point = number(9..11, 11..13);
        assert_eq!(point.numeric_tail("3 ， 14").as_deref(), Some("3.14"));
        assert_eq!(
            point.numeric_tail("版本 3 · 14").as_deref(),
            Some("版本 3.14")
        );
        assert_eq!(point.numeric_tail("31 ， 4"), None);
        assert_eq!(point.numeric_tail("314"), None);
        assert_eq!(point.numeric_tail("3.1.4"), None);
        assert_eq!(
            number(8..12, 7..8).numeric_tail("3 一 14").as_deref(),
            Some("3-14")
        );
        assert_eq!(number(9..11, 11..15).numeric_tail("3,14"), None);
    }
}
