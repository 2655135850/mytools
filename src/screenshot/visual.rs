//! 在冻结的 32 位桌面图像上查找没有独立 HWND / UIA 节点的小图片。
use windows_sys::Win32::Foundation::{POINT, RECT};

use super::detect::{contains_point, rect_area, rect_height, rect_width};

struct Pixels<'a> {
    data: &'a [u32],
    desktop: RECT,
    clip: RECT,
}

// 桌面 DIB 的高字节未定义，比较时只看 B、G、R 三个通道。
#[inline]
fn contrast(a: u32, b: u32) -> u8 {
    (a as u8)
        .abs_diff(b as u8)
        .max(((a >> 8) as u8).abs_diff((b >> 8) as u8))
        .max(((a >> 16) as u8).abs_diff((b >> 16) as u8))
}

impl Pixels<'_> {
    #[inline]
    fn get(&self, x: i32, y: i32) -> u32 {
        let row = (y - self.desktop.top) as usize * rect_width(self.desktop) as usize;
        self.data[row + (x - self.desktop.left) as usize]
    }

    // 对每个方向只保留最近的几条连续边。单个强对比像素（如笔画）不构成边界。
    fn edges(&self, p: POINT, vertical: bool, step: i32) -> Vec<i32> {
        let r = self.clip;
        let (start, across, min, max, low, high) = if vertical {
            (p.x, p.y, r.left, r.right, r.top, r.bottom)
        } else {
            (p.y, p.x, r.top, r.bottom, r.left, r.right)
        };
        let read = |a, b| {
            if vertical {
                self.get(a, b)
            } else {
                self.get(b, a)
            }
        };
        let mut result = Vec::with_capacity(4);
        let mut inside = start;
        for _ in 0..420 {
            let outside = inside + step;
            if outside < min || outside >= max {
                break;
            }
            let a = read(inside, across);
            let b = read(outside, across);
            if contrast(a, b) >= 14 {
                let mut matches = 0;
                for i in (across - 4).max(low)..=(across + 4).min(high - 1) {
                    let (u, v) = (read(inside, i), read(outside, i));
                    if contrast(u, v) >= 14 && (contrast(a, u) <= 9 || contrast(b, v) <= 9) {
                        matches += 1;
                    }
                }
                if matches >= 5 {
                    result.push(inside.max(outside));
                    if result.len() == 4 {
                        break;
                    }
                }
            }
            inside = outside;
        }
        result
    }

    fn boxed_image(&self, p: POINT) -> Option<RECT> {
        let left = self.edges(p, true, -1);
        if left.is_empty() {
            return None;
        }
        let right = self.edges(p, true, 1);
        if right.is_empty() {
            return None;
        }
        let top = self.edges(p, false, -1);
        if top.is_empty() {
            return None;
        }
        let bottom = self.edges(p, false, 1);
        // 在整条边上分散验证，避免把图片内部某一条纹理或相邻的两幅图拼成一个框。
        let strong = |x: i32, y: i32, len: i32, vertical: bool| {
            let mut hits = 0;
            for i in 0..15 {
                let offset = (2 * i + 1) * len / 30;
                let (a, b) = if vertical {
                    (self.get(x - 1, y + offset), self.get(x, y + offset))
                } else {
                    (self.get(x + offset, y - 1), self.get(x + offset, y))
                };
                if contrast(a, b) >= 14 {
                    hits += 1;
                }
            }
            hits >= 9
        };
        let mut best = None;
        for &l in &left {
            for &r in &right {
                let w = r - l;
                if w < 8 {
                    continue;
                }
                for &t in &top {
                    if !strong(l, t, w, false) {
                        continue;
                    }
                    for &b in &bottom {
                        let h = b - t;
                        if h < 8 || w > h * 8 || h > w * 8 {
                            continue;
                        }
                        let rect = RECT {
                            left: l,
                            top: t,
                            right: r,
                            bottom: b,
                        };
                        if best.is_none_or(|old| rect_area(rect) < rect_area(old))
                            && strong(l, b, w, false)
                            && strong(l, t, h, true)
                            && strong(r, t, h, true)
                        {
                            best = Some(rect);
                        }
                    }
                }
            }
        }
        best
    }

    // 圆头像和不规则图标没有四条直边。寻找完整的同色留白，再裁到前景的紧包围框。
    fn isolated_image(&self, p: POINT) -> Option<RECT> {
        let r = self.clip;
        let limit = (p.x - r.left)
            .min(r.right - 1 - p.x)
            .min(p.y - r.top)
            .min(r.bottom - 1 - p.y)
            .min(96);
        let center = self.get(p.x, p.y);
        let mut detail = false;
        for d in (6..=limit).step_by(2) {
            let bg = self.get(p.x - d, p.y - d);
            let uniform = |i| {
                [(i, -d), (i, d), (-d, i), (d, i)]
                    .into_iter()
                    .all(|(dx, dy)| contrast(bg, self.get(p.x + dx, p.y + dy)) <= 8)
            };
            if !(-d..=d).step_by(3).all(uniform) {
                detail = true;
                continue;
            }
            if !detail && contrast(center, bg) < 14 {
                continue;
            }
            if !(-d..=d).all(uniform) {
                continue;
            }
            let mut bounds = RECT {
                left: p.x + d,
                top: p.y + d,
                right: p.x - d,
                bottom: p.y - d,
            };
            let mut count = 0;
            let mut colored = 0;
            for y in p.y - d + 1..p.y + d {
                for x in p.x - d + 1..p.x + d {
                    let c = self.get(x, y);
                    if contrast(bg, c) < 14 {
                        continue;
                    }
                    bounds.left = bounds.left.min(x);
                    bounds.top = bounds.top.min(y);
                    bounds.right = bounds.right.max(x + 1);
                    bounds.bottom = bounds.bottom.max(y + 1);
                    count += 1;
                    if contrast(c, (c & 255) * 0x010101) >= 32 {
                        colored += 1;
                    }
                }
            }
            let (w, h) = (rect_width(bounds), rect_height(bounds));
            return (w >= 12
                && h >= 12
                && w <= h * 3
                && h <= w * 3
                && contains_point(bounds, p.x, p.y)
                && count * 100 >= w * h * 40
                && (colored * 8 >= count || count * 100 >= w * h * 65))
                .then_some(bounds);
        }
        None
    }
}

pub fn refine(data: &[u32], desktop: RECT, clip: RECT, p: POINT) -> RECT {
    if !contains_point(clip, p.x, p.y) || rect_width(clip) < 10 || rect_height(clip) < 10 {
        return clip;
    }
    let pixels = Pixels {
        data,
        desktop,
        clip,
    };
    pixels
        .boxed_image(p)
        .or_else(|| pixels.isolated_image(p))
        .unwrap_or(clip)
}

#[cfg(test)]
mod tests {
    use super::super::detect::rect_eq;
    use super::*;

    const SCREEN: RECT = RECT {
        left: -144,
        top: -60,
        right: 0,
        bottom: 60,
    };

    fn scene(mut pixel: impl FnMut(i32, i32) -> u32) -> Vec<u32> {
        let mut pixels = Vec::new();
        for y in SCREEN.top..SCREEN.bottom {
            for x in SCREEN.left..SCREEN.right {
                pixels.push(pixel(x, y));
            }
        }
        pixels
    }

    #[test]
    fn separates_side_by_side_thumbnails_on_dark_and_light_backgrounds() {
        let first = RECT {
            left: -108,
            top: -18,
            right: -76,
            bottom: 14,
        };
        let second = RECT {
            left: -72,
            top: -18,
            right: -36,
            bottom: 14,
        };
        for bg in [0x111111, 0xffffff] {
            let pixels = scene(|x, y| {
                if contains_point(first, x, y) || contains_point(second, x, y) {
                    0x407000 | ((x * 11 + y * 31) as u32 & 255)
                } else {
                    bg
                }
            });
            for (x, expected) in [(-105, first), (-80, first), (-60, second)] {
                let actual = refine(&pixels, SCREEN, SCREEN, POINT { x, y: 3 });
                assert!(
                    rect_eq(actual, expected),
                    "x={x}, {}..{}",
                    actual.left,
                    actual.right
                );
            }
        }
    }

    #[test]
    fn finds_round_avatar_surrounded_by_whitespace() {
        let pixels = scene(|x, y| {
            if (x + 72).pow(2) + y * y <= 16 * 16 {
                0x0099cc
            } else {
                0xffffff
            }
        });
        let actual = refine(&pixels, SCREEN, SCREEN, POINT { x: -70, y: -2 });
        assert!(rect_eq(
            actual,
            RECT {
                left: -88,
                top: -16,
                right: -55,
                bottom: 17
            }
        ));
    }

    #[test]
    fn blank_space_and_thin_glyphs_keep_the_window() {
        let pixels = scene(|x, y| {
            if x == -80 && y.abs() < 10 {
                0xffffff
            } else {
                0x202020
            }
        });
        for (x, y) in [(-80, 0), (-5, 2), (-144, -60), (-1, 59)] {
            assert!(rect_eq(
                refine(&pixels, SCREEN, SCREEN, POINT { x, y }),
                SCREEN
            ));
        }
    }
}
