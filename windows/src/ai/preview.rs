//! 对照视图只改变绘制区域，识别、翻译和复制始终使用原始内容。
use crate::screenshot::recognition::Image;
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::*,
};

#[derive(Default)]
pub(super) struct Preview {
    zoom: i32,
    wheel: i32,
    offset: (i32, i32),
    pub drag: Option<POINT>,
}

impl Preview {
    fn bounds(&self, img: &Image, area: RECT) -> RECT {
        let w = (area.right - area.left).max(1);
        let h = (area.bottom - area.top).max(1);
        let fit = (w as f64 / img.width as f64)
            .min(h as f64 / img.height as f64)
            .min(1.0);
        let ratio = (fit * 1.2_f64.powi(self.zoom)).min(8.0);
        let axis = |source: i32, room: i32, offset: i32| {
            let size = (source as f64 * ratio).round().max(1.) as i32;
            let origin = (room - size) / 2 + offset;
            let pos = if size <= room {
                (room - size) / 2
            } else {
                origin.clamp(room - size, 0)
            };
            (pos, size)
        };
        let (x, width) = axis(img.width, w, self.offset.0);
        let (y, height) = axis(img.height, h, self.offset.1);
        let left = area.left + x;
        let top = area.top + y;
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    fn clamp(&mut self, img: &Image, area: RECT) {
        let r = self.bounds(img, area);
        self.offset = (
            r.left - area.left - (area.right - area.left - (r.right - r.left)) / 2,
            r.top - area.top - (area.bottom - area.top - (r.bottom - r.top)) / 2,
        );
    }

    pub fn pan(&mut self, img: &Image, area: RECT, pt: POINT) {
        if let Some(start) = self.drag.replace(pt) {
            self.offset.0 += pt.x - start.x;
            self.offset.1 += pt.y - start.y;
            self.clamp(img, area);
        }
    }

    pub fn wheel(&mut self, img: &Image, area: RECT, pt: POINT, delta: i32) {
        self.wheel += delta;
        let next = (self.zoom + self.wheel / 120).clamp(0, 42);
        self.wheel %= 120;
        if self.zoom == next {
            return;
        }
        let old = self.bounds(img, area);
        let z = self.zoom;
        self.zoom = next;
        let new = self.bounds(img, area);
        let (ow, oh) = (old.right - old.left, old.bottom - old.top);
        let (nw, nh) = (new.right - new.left, new.bottom - new.top);
        if next > z && ow >= img.width.saturating_mul(8) && oh >= img.height.saturating_mul(8) {
            self.zoom = z;
            return;
        }
        let anchor = |p: i32, start: i32, from: i32, to: i32| {
            (((p - start) as f64) * to as f64 / from as f64).round() as i32
        };
        self.offset = (
            pt.x - anchor(pt.x, old.left, ow, nw) - area.left - (area.right - area.left - nw) / 2,
            pt.y - anchor(pt.y, old.top, oh, nh) - area.top - (area.bottom - area.top - nh) / 2,
        );
        self.clamp(img, area);
    }

    pub fn paint(&self, dc: HDC, img: &Image, area: RECT) {
        let r = self.bounds(img, area);
        unsafe {
            let saved = SaveDC(dc);
            if saved == 0 {
                return;
            }
            IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, std::ptr::null_mut());
            img.paint(dc, r.left, r.top, r.right - r.left, r.bottom - r.top);
            RestoreDC(dc, saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiny_preview_can_zoom_through_rounding_steps() {
        let img = Image {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        };
        let mut view = Preview::default();
        let area = RECT {
            left: 0,
            top: 0,
            right: 100,
            bottom: 100,
        };
        for _ in 0..16 {
            view.wheel(&img, area, POINT { x: 50, y: 50 }, 120);
        }
        let r = view.bounds(&img, area);
        assert_eq!(r.right - r.left, 8);
    }

    #[test]
    fn zoom_anchors_cursor_and_pan_cannot_lose_image() {
        let img = Image {
            width: 800,
            height: 400,
            pixels: vec![],
        };
        let mut view = Preview::default();
        let area = RECT {
            left: 10,
            top: 20,
            right: 410,
            bottom: 220,
        };
        let pt = POINT { x: 110, y: 70 };
        view.wheel(&img, area, pt, 120);
        let r = view.bounds(&img, area);
        assert_eq!((r.left, r.top, r.right, r.bottom), (-10, 10, 470, 250));
        view.drag = Some(pt);
        view.pan(&img, area, POINT { x: 1500, y: -280 });
        let r = view.bounds(&img, area);
        assert_eq!((r.left, r.bottom), (area.left, area.bottom));
        view.wheel(&img, area, pt, -120);
        let r = view.bounds(&img, area);
        assert_eq!((r.left, r.top), (area.left, area.top));
    }
}
