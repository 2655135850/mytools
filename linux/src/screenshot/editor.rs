//! 选区和标注始终用原图像素坐标，缩放仅影响预览。
use gtk::{cairo, gdk, gdk_pixbuf::Pixbuf, prelude::*};

pub(super) type Point = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    fn between(a: Point, b: Point) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            w: (a.0 - b.0).abs(),
            h: (a.1 - b.1).abs(),
        }
    }
    pub fn contains(self, p: Point) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
    fn clamp(self, p: Point) -> Point {
        (
            p.0.clamp(self.x, self.x + self.w),
            p.1.clamp(self.y, self.y + self.h),
        )
    }
    fn handles(self) -> [Point; 8] {
        let (x, y, r, b) = (self.x, self.y, self.x + self.w, self.y + self.h);
        let (mx, my) = ((x + r) / 2, (y + b) / 2);
        [
            (x, y),
            (mx, y),
            (r, y),
            (r, my),
            (r, b),
            (mx, b),
            (x, b),
            (x, my),
        ]
    }
    fn handle_at(self, p: Point, tolerance: i32) -> Option<usize> {
        self.handles()
            .into_iter()
            .enumerate()
            .filter(|(_, (x, y))| (p.0 - x).abs() <= tolerance && (p.1 - y).abs() <= tolerance)
            .min_by_key(|(_, (x, y))| (p.0 - x).abs() + (p.1 - y).abs())
            .map(|(index, _)| index)
    }
    fn resize(self, index: usize, p: Point) -> Self {
        let (mut a, mut b) = ((self.x, self.y), (self.x + self.w, self.y + self.h));
        match index {
            0 | 6 | 7 => a.0 = p.0,
            2..=4 => b.0 = p.0,
            _ => {}
        }
        match index {
            0..=2 => a.1 = p.1,
            4..=6 => b.1 = p.1,
            _ => {}
        }
        Self::between(a, b)
    }
    fn shift(self, delta: Point, bounds: Self) -> Self {
        Self {
            x: (self.x + delta.0).clamp(bounds.x, bounds.x + bounds.w - self.w),
            y: (self.y + delta.1).clamp(bounds.y, bounds.y + bounds.h - self.h),
            ..self
        }
    }
    fn path(self, cr: &cairo::Context) {
        cr.rectangle(self.x as f64, self.y as f64, self.w as f64, self.h as f64);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Select,
    Pen,
    Box,
}

enum Mark {
    Pen(Vec<Point>),
    Box(Rect),
}

enum Change {
    Draw,
    Edit(usize, Rect),
}

#[derive(Clone, Copy)]
enum Drag {
    New(Point),
    Move(Point, Rect),
    Resize(usize, Rect),
    Ink,
    Outline(Point),
    Adjust(usize, Rect, Point, Option<usize>),
}

pub(super) struct Editor {
    pub image: Pixbuf,
    pub full: Rect,
    pub selected: Option<Rect>,
    pub tool: Tool,
    marks: Vec<Mark>,
    history: Vec<Change>,
    active: Option<usize>,
    drag: Option<Drag>,
}

impl Editor {
    pub fn new(image: Pixbuf, select_all: bool) -> Self {
        let full = Rect {
            x: 0,
            y: 0,
            w: image.width(),
            h: image.height(),
        };
        Self {
            image,
            full,
            selected: select_all.then_some(full),
            tool: Tool::Select,
            marks: Vec::new(),
            history: Vec::new(),
            active: None,
            drag: None,
        }
    }
    pub fn reset(&mut self) {
        self.selected = None;
        self.drag = None;
        self.marks.clear();
        self.history.clear();
        self.active = None;
        self.tool = Tool::Select;
    }
    pub fn clean(&self) -> bool {
        self.marks.is_empty()
    }
    pub fn undo(&mut self) {
        self.drag = None;
        self.active = None;
        match self.history.pop() {
            Some(Change::Draw) => {
                self.marks.pop();
            }
            Some(Change::Edit(index, rect)) => {
                self.marks[index] = Mark::Box(rect);
                self.active = Some(index);
            }
            None => {}
        }
    }
    pub fn begin(&mut self, p: Point, tolerance: i32) {
        if let Some(rc) = self.selected {
            if self.tool != Tool::Select {
                if !rc.contains(p) {
                    return;
                }
                if self.tool == Tool::Box {
                    for (index, mark) in self.marks.iter().enumerate().rev() {
                        let Mark::Box(rect) = mark else { continue };
                        let handle = rect.handle_at(p, tolerance);
                        if handle.is_some() || rect.contains(p) {
                            self.active = Some(index);
                            self.drag = Some(Drag::Adjust(index, *rect, p, handle));
                            return;
                        }
                    }
                }
                self.history.push(Change::Draw);
                self.drag = Some(if self.tool == Tool::Pen {
                    self.active = None;
                    self.marks.push(Mark::Pen(vec![p]));
                    Drag::Ink
                } else {
                    self.active = Some(self.marks.len());
                    self.marks.push(Mark::Box(Rect::between(p, p)));
                    Drag::Outline(p)
                });
                return;
            }
            if !self.clean() {
                return;
            }
            if let Some(i) = rc.handle_at(p, tolerance) {
                self.drag = Some(Drag::Resize(i, rc));
                return;
            }
            if rc.contains(p) {
                self.drag = Some(Drag::Move(p, rc));
                return;
            }
        }
        self.drag = Some(Drag::New(p));
        self.selected = Some(Rect::between(p, p));
    }
    pub fn motion(&mut self, p: Point) {
        let p = self.full.clamp(p);
        match self.drag {
            Some(Drag::New(a)) => self.selected = Some(Rect::between(a, p)),
            Some(Drag::Move(a, rc)) => {
                self.selected = Some(rc.shift((p.0 - a.0, p.1 - a.1), self.full))
            }
            Some(Drag::Resize(index, rc)) => self.selected = Some(rc.resize(index, p)),
            Some(Drag::Ink) => {
                if let Some(Mark::Pen(points)) = self.marks.last_mut() {
                    points.push(self.selected.unwrap().clamp(p));
                }
            }
            Some(Drag::Outline(a)) => {
                if let Some(Mark::Box(rc)) = self.marks.last_mut() {
                    *rc = Rect::between(a, self.selected.unwrap().clamp(p));
                }
            }
            Some(Drag::Adjust(index, original, anchor, handle)) => {
                let bounds = self.selected.unwrap();
                let rect = if let Some(i) = handle {
                    original.resize(i, bounds.clamp(p))
                } else {
                    original.shift((p.0 - anchor.0, p.1 - anchor.1), bounds)
                };
                self.marks[index] = Mark::Box(rect);
            }
            None => {}
        }
    }
    pub fn finish(&mut self, p: Point, windows: &[Rect]) {
        self.motion(p);
        if let Some(Drag::Adjust(index, original, _, _)) = self.drag
            && let Mark::Box(rect) = self.marks[index]
            && original != rect
        {
            self.history.push(Change::Edit(index, original));
        }
        if self.selected.is_some_and(|r| r.w < 2 || r.h < 2) {
            self.selected = windows
                .iter()
                .copied()
                .find(|r| r.contains(p))
                .or(Some(self.full));
        }
        self.drag = None;
    }
    fn paint_marks(&self, cr: &cairo::Context) {
        cr.set_source_rgb(0.97, 0.16, 0.14);
        cr.set_line_width(3.);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        for mark in &self.marks {
            match mark {
                Mark::Pen(points) => {
                    for &(x, y) in points {
                        cr.line_to(x as f64, y as f64);
                    }
                }
                Mark::Box(rc) => rc.path(cr),
            }
            let _ = cr.stroke();
        }
    }
    pub fn paint(&self, cr: &cairo::Context, scale: f64, hover: Option<Rect>) {
        cr.scale(scale, scale);
        cr.set_source_pixbuf(&self.image, 0., 0.);
        let _ = cr.paint();
        let rc = self.selected.or(hover);
        self.full.path(cr);
        if let Some(rc) = rc {
            rc.path(cr);
        }
        cr.set_fill_rule(cairo::FillRule::EvenOdd);
        cr.set_source_rgba(0.01, 0.04, 0.09, 0.48);
        let _ = cr.fill();
        if let Some(rc) = rc {
            self.paint_marks(cr);
            cr.set_source_rgb(0.1, 0.67, 1.);
            cr.set_line_width(1.8 / scale);
            rc.path(cr);
            let _ = cr.stroke();
            let handles = match self.tool {
                Tool::Select if self.clean() => self.selected,
                Tool::Box => self.active.and_then(|i| match self.marks.get(i) {
                    Some(Mark::Box(r)) => Some(*r),
                    _ => None,
                }),
                _ => None,
            };
            if let Some(active) = handles {
                for (x, y) in active.handles() {
                    cr.arc(x as f64, y as f64, 4. / scale, 0., std::f64::consts::TAU);
                    let _ = cr.fill();
                }
            }
        }
    }
    pub fn render(&self) -> Result<Pixbuf, String> {
        let rc = self
            .selected
            .filter(|r| r.w > 0 && r.h > 0)
            .ok_or("请先拖动框选截图区域")?;
        let crop = self.image.new_subpixbuf(rc.x, rc.y, rc.w, rc.h);
        if self.clean() {
            return crop.copy().ok_or_else(|| "无法复制选区".into());
        }
        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, rc.w, rc.h)
            .map_err(|e| e.to_string())?;
        let cr = cairo::Context::new(&surface).map_err(|e| e.to_string())?;
        cr.set_source_pixbuf(&crop, 0., 0.);
        cr.paint().map_err(|e| e.to_string())?;
        cr.translate(-f64::from(rc.x), -f64::from(rc.y));
        self.paint_marks(&cr);
        gdk::pixbuf_get_from_surface(&surface, 0, 0, rc.w, rc.h)
            .ok_or_else(|| "无法导出所选图像".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reversed_drag_move_and_resize_stay_in_bounds() {
        let full = Rect::between((0, 0), (100, 70));
        let rc = Rect::between((75, 40), (10, 8));
        assert_eq!(
            rc.shift((-30, 50), full),
            Rect {
                x: 0,
                y: 38,
                w: 65,
                h: 32
            }
        );
        assert_eq!(rc.resize(0, (80, 50)), Rect::between((75, 40), (80, 50)));
        assert_eq!(rc.resize(3, (82, 5)), Rect::between((10, 8), (82, 40)));
        assert!(!rc.contains((75, 20)));
    }
    #[test]
    fn rectangle_changes_undo_in_order() {
        let image = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 110, 100).unwrap();
        let mut e = Editor::new(image, true);
        e.tool = Tool::Box;
        e.begin((10, 10), 3);
        e.finish((50, 40), &[]);
        e.begin((15, 15), 3);
        e.finish((25, 35), &[]);
        e.begin((60, 60), 3);
        e.finish((120, 120), &[]);
        let current = |e: &Editor| match e.marks[0] {
            Mark::Box(r) => r,
            _ => panic!(),
        };
        assert_eq!(current(&e), Rect::between((20, 30), (110, 100)));
        e.undo();
        assert_eq!(current(&e), Rect::between((20, 30), (60, 60)));
        e.undo();
        assert_eq!(current(&e), Rect::between((10, 10), (50, 40)));
        e.undo();
        assert!(e.clean());
    }
}
