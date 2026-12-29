//! 箭头的起点和尖端使用原图像素，预览与命中测试共用缩放后的几何形状。
use super::{detect::rect_width, output::Image, toolbar::InkView};
use crate::app::theme::{fill_rect, scale};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{CreatePen, DeleteObject, HDC, LineTo, MoveToEx, PS_SOLID, SelectObject},
};

const HALF_SPAN: f64 = 0.45;
const NECK: f64 = 0.85;

pub(super) struct Arrow {
    tail: POINT,
    tip: POINT,
    width: i32,
    head: f64,
}

impl Arrow {
    pub(super) fn new(start: (i32, i32), end: (i32, i32), width: i32) -> Option<Self> {
        if start == end {
            return None;
        }
        let length = f64::from(end.0 - start.0).hypot(f64::from(end.1 - start.1));
        // 短箭头也要露出箭杆，避免粗线盖住箭尖。
        Some(Self {
            tail: POINT {
                x: start.0,
                y: start.1,
            },
            tip: POINT { x: end.0, y: end.1 },
            width: width.min((length * 0.2).round() as i32).max(1),
            head: (7.0 + 3.0 * f64::from(width)).min(length * 0.58),
        })
    }

    fn projected(&self, view: InkView) -> Self {
        let zoom = f64::from(rect_width(view.rect)) / f64::from(view.width.max(1));
        Self {
            tail: view.project((self.tail.x, self.tail.y)),
            tip: view.project((self.tip.x, self.tip.y)),
            width: ((f64::from(self.width) * zoom).round() as i32).max(1),
            head: self.head * zoom,
        }
    }

    // 从尖端指向起点的单位向量。长图缩小时两个端点可能落在同一像素。
    fn axis(&self) -> (f64, f64, f64) {
        let x = f64::from(self.tail.x - self.tip.x);
        let y = f64::from(self.tail.y - self.tip.y);
        let length = x.hypot(y);
        (x / length.max(1.0), y / length.max(1.0), length)
    }

    pub(super) fn hit(&self, cursor: POINT, view: InkView) -> bool {
        let arrow = self.projected(view);
        let (ux, uy, length) = arrow.axis();
        let x = f64::from(cursor.x - arrow.tip.x);
        let y = f64::from(cursor.y - arrow.tip.y);
        let pad = f64::from(scale(3, view.dpi));
        if length == 0.0 {
            return x.hypot(y) <= pad;
        }
        let along = x * ux + y * uy;
        let across = (x * uy - y * ux).abs();
        let radius = f64::from(arrow.width) * 0.5 + pad;
        (along >= arrow.head * NECK - radius && along <= length + radius && across <= radius)
            || (along >= -pad
                && along <= arrow.head + pad
                && across <= along.min(arrow.head) * HALF_SPAN + pad)
    }

    // 箭杆略伸入三角形，消除斜线取整和 GDI 省略终点造成的缝隙。
    fn parts(&self) -> (POINT, [POINT; 3]) {
        let (ux, uy, _) = self.axis();
        let point = |along: f64, across: f64| POINT {
            x: self.tip.x + ((along * ux - across * uy) * self.head).round() as i32,
            y: self.tip.y + ((along * uy + across * ux) * self.head).round() as i32,
        };
        (
            point(NECK, 0.0),
            [self.tip, point(1.0, -HALF_SPAN), point(1.0, HALF_SPAN)],
        )
    }

    pub(super) fn paint(&self, dc: HDC, view: InkView, color: u32) {
        let arrow = self.projected(view);
        let (neck, head) = arrow.parts();
        unsafe {
            let pen = CreatePen(PS_SOLID, arrow.width, color);
            let old = SelectObject(dc, pen);
            MoveToEx(dc, arrow.tail.x, arrow.tail.y, std::ptr::null_mut());
            LineTo(dc, neck.x, neck.y);
            SelectObject(dc, old);
            DeleteObject(pen);
        }
        fill_head(head, |mut row| {
            row.right += 1;
            row.bottom += 1;
            fill_rect(dc, row, color);
        });
    }

    pub(super) fn apply(&self, image: &mut Image, color: u32) {
        let [r, g, b, _] = color.to_le_bytes();
        let (neck, head) = self.parts();
        image.draw_line(
            (self.tail.x, self.tail.y),
            (neck.x, neck.y),
            [b, g, r],
            self.width,
        );
        fill_head(head, |row| image.fill_box(row, [b, g, r]));
    }
}

// 仅扫描三角形覆盖的行，左右端点均包含在内。越界部分交由画布裁切。
fn fill_head(mut vertices: [POINT; 3], mut fill: impl FnMut(RECT)) {
    vertices.sort_unstable_by_key(|p| (p.y, p.x));
    let [a, b, c] = vertices;
    for y in a.y..=c.y {
        let edge = |p: POINT, q: POINT| {
            if p.y == q.y {
                return p.x;
            }
            let t = f64::from(y - p.y) / f64::from(q.y - p.y);
            p.x + (t * f64::from(q.x - p.x)).round() as i32
        };
        let left = edge(a, c);
        let right = if a.y == c.y {
            c.x
        } else if y < b.y {
            edge(a, b)
        } else {
            edge(b, c)
        };
        fill(RECT {
            left: left.min(right),
            top: y,
            right: left.max(right),
            bottom: y,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::theme::rgb;

    fn render(arrow: &Arrow) -> Image {
        let mut image = Image {
            width: 101,
            height: 101,
            pixels: vec![255; 101 * 101 * 4],
        };
        arrow.apply(&mut image, rgb(1, 2, 3));
        image
    }

    #[test]
    fn filled_head_points_to_release_pixel_even_at_image_edges() {
        for end in [(100, 50), (0, 50), (50, 0), (50, 100), (0, 0), (100, 0)] {
            let arrow = Arrow::new((50, 50), end, 3).unwrap();
            let image = render(&arrow);
            let pixels = image.pixels.as_chunks::<4>().0;
            for (x, y) in [(50, 50), end, ((50 + end.0) / 2, (50 + end.1) / 2)] {
                assert_eq!(pixels[(y * 101 + x) as usize], [3, 2, 1, 255]);
            }
        }
        let image = render(&Arrow::new((0, 0), (100, 0), 3).unwrap());
        let pixels = image.pixels.as_chunks::<4>().0;
        assert_eq!(pixels[5 * 101 + 85], [3, 2, 1, 255]);
        assert_eq!(pixels[5 * 101 + 50], [255; 4]);
        assert_eq!(pixels[5 * 101 + 99], [255; 4]);
        assert_eq!(pixels[101 * 100 + 85], [255; 4]);
    }

    #[test]
    fn short_and_scaled_arrows_have_bounded_hit_areas() {
        assert!(Arrow::new((3, 3), (3, 3), 16).is_none());
        let arrow = Arrow::new((7, 12), (7, 20), 16).unwrap();
        let image = render(&arrow);
        let pixels = image.pixels.as_chunks::<4>().0;
        assert_eq!(pixels[20 * 101 + 7], [3, 2, 1, 255]);
        assert_eq!(pixels[21 * 101 + 7], [255; 4]);
        let view = InkView {
            rect: RECT {
                left: -120,
                top: 10,
                right: 81,
                bottom: 211,
            },
            width: 101,
            height: 101,
            dpi: 144,
        };
        let arrow = Arrow::new((0, 50), (100, 50), 3).unwrap();
        assert!(arrow.hit(POINT { x: 50, y: 123 }, view));
        assert!(!arrow.hit(POINT { x: 0, y: 123 }, view));
        assert!(arrow.hit(POINT { x: -50, y: 117 }, view));
        assert!(!arrow.hit(POINT { x: 80, y: 123 }, view));
    }
}
