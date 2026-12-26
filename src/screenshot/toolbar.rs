use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, GetMonitorInfoW, HDC, LineTo,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MoveToEx, PS_SOLID, SelectObject,
};

use super::detect::{contains_point, rect_eq, rect_height, rect_width};
use super::geometry::{
    ResizeHandle, apply_move, apply_resize, handle_points, hit_test_handle, rect_from_points,
};
use super::output::Image;
use crate::app::theme::{FontSet, draw_text, fill_rect, fill_round_rect, rgb, scale};
use windows_sys::Win32::UI::WindowsAndMessaging::{IDC_CROSS, IDC_SIZEALL};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Pen,
    Box,
    Undo,
    Scroll,
    Copy,
    Save,
    Pin,
    Ocr,
    AiOcr,
    Translate,
}

const ITEMS: [(Action, &str, i32); 10] = [
    (Action::Pen, "画笔", 44),
    (Action::Box, "矩形", 44),
    (Action::Undo, "撤销", 44),
    (Action::Scroll, "长截图", 58),
    (Action::Copy, "复制", 44),
    (Action::Save, "保存", 44),
    (Action::Pin, "贴图", 44),
    (Action::Ocr, "提取文字", 74),
    (Action::AiOcr, "AI 提取", 62),
    (Action::Translate, "图片翻译", 74),
];

const BAR_BG: u32 = rgb(30, 32, 35);
pub(super) const BAR_TEXT: u32 = rgb(252, 252, 252);

// 选区工具栏和长截图面板共用外框、分隔线与按钮样式。
pub(super) fn paint_bar(dc: HDC, bounds: RECT, divider: RECT, dpi: u32) {
    fill_round_rect(dc, bounds, scale(7, dpi), BAR_BG, Some(rgb(86, 89, 93)));
    fill_rect(dc, divider, rgb(106, 110, 115));
}

pub(super) fn paint_button(
    dc: HDC,
    fonts: &FontSet,
    dpi: u32,
    label: &str,
    button: RECT,
    selected: bool,
    disabled: bool,
) {
    fill_rect(dc, button, BAR_BG);
    if selected {
        fill_round_rect(dc, button, scale(5, dpi), rgb(26, 105, 146), None);
    }
    draw_text(
        dc,
        label,
        button,
        fonts.caption,
        if disabled {
            rgb(149, 152, 155)
        } else {
            BAR_TEXT
        },
        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
    );
}

pub fn monitor_bounds(selection: RECT, fallback: RECT) -> RECT {
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(
            MonitorFromRect(&selection, MONITOR_DEFAULTTONEAREST),
            &mut info,
        ) != 0
        {
            info.rcMonitor
        } else {
            fallback
        }
    }
}

pub struct Toolbar {
    bounds: RECT,
    buttons: [RECT; ITEMS.len()],
    divider: RECT,
    online_divider: Option<RECT>,
}

impl Toolbar {
    // 工具栏使用选区所在显示器的坐标；窄屏按比例收紧按钮。
    pub fn new(selection: RECT, monitor: RECT, dpi: u32) -> Self {
        let gap = scale(6, dpi);
        let height = scale(34, dpi);
        let mut widths = ITEMS.map(|(_, _, width)| scale(width, dpi));
        let online = crate::ai::enabled();
        if !online {
            widths[8..].fill(0);
        }
        let padding = gap * if online { 4 } else { 3 };
        let available = (rect_width(monitor) - padding).max(1);
        let ideal: i32 = widths.iter().sum();
        if ideal > available {
            for width in &mut widths {
                if *width > 0 {
                    *width = (*width * available / ideal).max(1);
                }
            }
        }
        let width: i32 = widths.iter().sum::<i32>() + padding;
        let x = (selection.right - width)
            .clamp(monitor.left, (monitor.right - width).max(monitor.left));
        let y = if selection.bottom + gap + height <= monitor.bottom {
            selection.bottom + gap
        } else if selection.top - gap - height >= monitor.top {
            selection.top - gap - height
        } else {
            (selection.bottom - gap - height)
                .clamp(monitor.top, (monitor.bottom - height).max(monitor.top))
        };
        let bounds = RECT {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        let mut left = x + gap;
        let mut divider = bounds;
        let mut online_divider = None;
        let buttons = std::array::from_fn(|i| {
            if i == 4 || (i == 8 && online) {
                let line = RECT {
                    left: left + gap / 2,
                    right: left + gap / 2 + 1,
                    top: y + gap,
                    bottom: y + height - gap,
                };
                if i == 4 {
                    divider = line;
                } else {
                    online_divider = Some(line);
                }
                left += gap;
            }
            let button = RECT {
                left,
                right: left + widths[i],
                top: y + 2,
                bottom: y + height - 2,
            };
            left = button.right;
            button
        });
        Self {
            bounds,
            buttons,
            divider,
            online_divider,
        }
    }

    pub fn hit(&self, point: POINT) -> Option<Action> {
        self.buttons
            .iter()
            .position(|r| r.right > r.left && contains_point(*r, point.x, point.y))
            .map(|i| ITEMS[i].0)
    }

    pub fn contains(&self, point: POINT) -> bool {
        contains_point(self.bounds, point.x, point.y)
    }

    pub fn paint(&self, dc: HDC, fonts: &FontSet, dpi: u32, ink: &Ink, long: bool) {
        paint_bar(dc, self.bounds, self.divider, dpi);
        if let Some(line) = self.online_divider {
            fill_rect(dc, line, rgb(106, 110, 115));
        }
        for ((action, label, _), button) in ITEMS.iter().zip(self.buttons) {
            if button.right == button.left {
                continue;
            }
            let disabled = (*action == Action::Undo && ink.strokes.is_empty())
                || (*action == Action::Scroll && (long || !ink.strokes.is_empty()));
            paint_button(
                dc,
                fonts,
                dpi,
                label,
                button,
                Some(*action) == ink.tool,
                disabled,
            );
        }
    }
}

type Pixel = (i32, i32);

#[derive(Clone)]
struct Stroke {
    shape: Action,
    points: Vec<Pixel>,
}

impl Stroke {
    fn bounds(&self) -> RECT {
        let (x, y) = self.points[0];
        let (u, v) = *self.points.last().unwrap();
        rect_from_points(POINT { x, y }, POINT { x: u, y: v })
    }

    fn set_bounds(&mut self, rect: RECT) {
        self.points.clear();
        self.points
            .extend([(rect.left, rect.top), (rect.right, rect.bottom)]);
    }

    fn segments(&self, mut visit: impl FnMut(Pixel, Pixel)) {
        let a = self.points[0];
        if self.shape == Action::Box {
            let b = *self.points.last().unwrap();
            for (p, q) in [
                (a, (b.0, a.1)),
                ((b.0, a.1), b),
                (b, (a.0, b.1)),
                ((a.0, b.1), a),
            ] {
                visit(p, q);
            }
        } else {
            visit(a, a);
            for pair in self.points.windows(2) {
                visit(pair[0], pair[1]);
            }
        }
    }
}

/// 笔迹始终以原图像素存储，控制点的绘制和命中则使用当前视图坐标。
#[derive(Clone, Copy)]
pub struct InkView {
    pub rect: RECT,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
}

impl InkView {
    fn project(self, p: Pixel) -> POINT {
        POINT {
            x: self.rect.left + map_axis(p.0, self.width, rect_width(self.rect)),
            y: self.rect.top + map_axis(p.1, self.height, rect_height(self.rect)),
        }
    }

    fn project_rect(self, r: RECT) -> RECT {
        rect_from_points(
            self.project((r.left, r.top)),
            self.project((r.right, r.bottom)),
        )
    }

    fn pixel(self, cursor: POINT) -> Pixel {
        pixel_at(cursor, self.rect, self.width, self.height)
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Draw,
    Edit {
        index: usize,
        original: RECT,
        down: POINT,
        handle: Option<ResizeHandle>,
    },
}

#[derive(Clone)]
enum Undo {
    Draw,
    Edit { index: usize, original: RECT },
}

#[derive(Default)]
pub struct Ink {
    pub tool: Option<Action>,
    strokes: Vec<Stroke>,
    selected: Option<usize>,
    drag: Option<Drag>,
    history: Vec<Undo>,
}

impl Ink {
    pub fn for_pin(&self) -> Self {
        Self {
            strokes: self.strokes.clone(),
            history: self.history.clone(),
            ..Self::default()
        }
    }
    pub fn set_tool(&mut self, tool: Option<Action>) {
        self.cancel_drag();
        self.selected = None;
        self.tool = tool;
    }
    pub fn drawing(&self) -> bool {
        self.drag.is_some()
    }
    pub fn marked(&self) -> bool {
        !self.strokes.is_empty()
    }
    pub fn undo(&mut self) {
        if self.drawing() {
            self.cancel_drag();
            return;
        }
        self.selected = None;
        match self.history.pop() {
            Some(Undo::Draw) => {
                self.strokes.pop();
            }
            Some(Undo::Edit { index, original }) => {
                self.strokes[index].set_bounds(original);
                if self.tool == Some(Action::Box) {
                    self.selected = Some(index);
                }
            }
            None => {}
        }
    }
    fn hit(&self, cursor: POINT, view: InkView) -> Option<(usize, Option<ResizeHandle>)> {
        if self.tool == Some(Action::Pen) {
            return None;
        }
        if let Some(index) = self.selected {
            let r = view.project_rect(self.strokes[index].bounds());
            if let Some(handle) = hit_test_handle(r, cursor, scale(5, view.dpi)) {
                return Some((index, Some(handle)));
            }
        }
        let pad = scale(3, view.dpi);
        self.strokes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, stroke)| {
                if stroke.shape != Action::Box {
                    return None;
                }
                let r = view.project_rect(stroke.bounds());
                (cursor.x >= r.left - pad
                    && cursor.x <= r.right + pad
                    && cursor.y >= r.top - pad
                    && cursor.y <= r.bottom + pad)
                    .then_some((index, None))
            })
    }

    pub fn cursor(&self, cursor: POINT, view: InkView) -> *const u16 {
        match self.hit(cursor, view) {
            Some((_, Some(handle))) => handle.cursor(),
            Some((_, None)) => IDC_SIZEALL,
            None => IDC_CROSS,
        }
    }

    pub fn begin(&mut self, cursor: POINT, view: InkView) -> bool {
        let point = view.pixel(cursor);
        if let Some((index, handle)) = self.hit(cursor, view) {
            self.selected = Some(index);
            self.drag = Some(Drag::Edit {
                index,
                handle,
                original: self.strokes[index].bounds(),
                down: POINT {
                    x: point.0,
                    y: point.1,
                },
            });
            return true;
        }
        self.selected = None;
        if let Some(shape) = self.tool {
            self.strokes.push(Stroke {
                shape,
                points: vec![point],
            });
            self.drag = Some(Drag::Draw);
            return true;
        }
        false
    }
    pub fn extend(&mut self, cursor: POINT, view: InkView) {
        let point = view.pixel(cursor);
        match self.drag {
            Some(Drag::Draw) => {
                let stroke = self.strokes.last_mut().unwrap();
                if stroke.shape == Action::Box {
                    stroke.points.truncate(1);
                }
                if stroke.points.last() != Some(&point) {
                    stroke.points.push(point);
                }
            }
            Some(Drag::Edit {
                index,
                original,
                down,
                handle,
            }) => {
                let bounds = RECT {
                    left: 0,
                    top: 0,
                    right: view.width - 1,
                    bottom: view.height - 1,
                };
                let current = POINT {
                    x: point.0,
                    y: point.1,
                };
                let rect = if let Some(handle) = handle {
                    // 按控制点的实际位移调整边界，单击控制点不会让矩形跳动。
                    let anchor = handle.position(original);
                    let to = POINT {
                        x: anchor.x + current.x - down.x,
                        y: anchor.y + current.y - down.y,
                    };
                    apply_resize(original, handle, to, bounds)
                } else {
                    apply_move(original, down, current, bounds)
                };
                self.strokes[index].set_bounds(rect);
            }
            None => {}
        }
    }
    pub fn finish(&mut self) {
        match self.drag.take() {
            Some(Drag::Draw) => {
                let stroke = self.strokes.last().unwrap();
                if stroke.shape == Action::Box {
                    let r = stroke.bounds();
                    if rect_width(r) == 0 || rect_height(r) == 0 {
                        self.strokes.pop();
                        return;
                    }
                    self.selected = Some(self.strokes.len() - 1);
                }
                self.history.push(Undo::Draw);
            }
            Some(Drag::Edit {
                index, original, ..
            }) => {
                let r = self.strokes[index].bounds();
                if rect_width(r) == 0 || rect_height(r) == 0 {
                    self.strokes[index].set_bounds(original);
                } else if !rect_eq(original, r) {
                    self.history.push(Undo::Edit { index, original });
                }
            }
            None => {}
        }
    }
    pub fn cancel_drag(&mut self) {
        match self.drag.take() {
            Some(Drag::Draw) => {
                self.strokes.pop();
            }
            Some(Drag::Edit {
                index, original, ..
            }) => self.strokes[index].set_bounds(original),
            None => {}
        }
    }
    pub fn paint(&self, dc: HDC, view: InkView) {
        if !self.marked() {
            return;
        }
        unsafe {
            let pen = CreatePen(PS_SOLID, 3, rgb(230, 65, 48));
            let old = SelectObject(dc, pen);
            for stroke in &self.strokes {
                stroke.segments(|a, b| {
                    let POINT { x, y } = view.project(a);
                    let POINT { x: u, y: v } = view.project(b);
                    MoveToEx(dc, x, y, std::ptr::null_mut());
                    LineTo(dc, if x == u && y == v { u + 1 } else { u }, v);
                });
            }
            SelectObject(dc, old);
            DeleteObject(pen);
        }
        if let Some(index) = self.selected {
            let r = view.project_rect(self.strokes[index].bounds());
            let d = scale(3, view.dpi);
            for (_, p) in handle_points(r) {
                let handle = RECT {
                    left: p.x - d,
                    top: p.y - d,
                    right: p.x + d + 1,
                    bottom: p.y + d + 1,
                };
                fill_round_rect(dc, handle, 1, rgb(255, 255, 255), Some(rgb(230, 65, 48)));
            }
        }
    }
    pub fn apply(&self, image: &mut Image) {
        for stroke in &self.strokes {
            stroke.segments(|a, b| image.draw_line(a, b, [48, 65, 230]));
        }
    }
}

fn map_axis(value: i32, src: i32, dst: i32) -> i32 {
    ((i64::from(value.clamp(0, (src - 1).max(0))) * i64::from(dst - 1))
        / i64::from((src - 1).max(1))) as i32
}

pub fn pixel_at(point: POINT, view: RECT, width: i32, height: i32) -> Pixel {
    (
        map_axis(point.x - view.left, rect_width(view), width),
        map_axis(point.y - view.top, rect_height(view), height),
    )
}

pub fn fit_image(bounds: RECT, width: i32, height: i32) -> RECT {
    let factor = (rect_width(bounds) as f64 / width as f64)
        .min(rect_height(bounds) as f64 / height as f64)
        .min(1.0);
    let w = (width as f64 * factor).round().max(1.0) as i32;
    let h = (height as f64 * factor).round().max(1.0) as i32;
    let left = bounds.left + (rect_width(bounds) - w) / 2;
    let top = bounds.top + (rect_height(bounds) - h) / 2;
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> InkView {
        InkView {
            rect: RECT {
                left: 0,
                top: 0,
                right: 201,
                bottom: 101,
            },
            width: 201,
            height: 101,
            dpi: 96,
        }
    }
    fn drag(ink: &mut Ink, v: InkView, from: Pixel, to: Pixel) {
        assert!(ink.begin(
            POINT {
                x: from.0,
                y: from.1
            },
            v
        ));
        ink.extend(POINT { x: to.0, y: to.1 }, v);
        ink.finish();
    }

    #[test]
    fn reselect_old_box_and_undo_edits_in_order() {
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Box));
        drag(&mut ink, view(), (20, 10), (80, 40));
        drag(&mut ink, view(), (110, 10), (160, 50));
        let second = ink.strokes[1].bounds();
        ink.set_tool(None);
        drag(&mut ink, view(), (50, 25), (60, 35));
        drag(&mut ink, view(), (90, 50), (105, 75));
        assert_eq!(ink.strokes[0].points, [(30, 20), (105, 75)]);
        assert!(rect_eq(ink.strokes[1].bounds(), second));
        drag(&mut ink, view(), (103, 73), (103, 73));
        ink.undo();
        assert_eq!(ink.strokes[0].points, [(30, 20), (90, 50)]);
        ink.undo();
        assert_eq!(ink.strokes[0].points, [(20, 10), (80, 40)]);
        ink.undo();
        assert_eq!(ink.strokes.len(), 1);
        ink.undo();
        assert!(!ink.marked());
    }

    #[test]
    fn pin_keeps_box_editable_at_other_zoom_levels() {
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Box));
        drag(&mut ink, view(), (20, 10), (80, 40));
        let mut pinned = ink.for_pin();
        pinned.set_tool(Some(Action::Box));
        let scaled = InkView {
            rect: RECT {
                left: -100,
                top: 20,
                right: 1,
                bottom: 71,
            },
            ..view()
        };
        drag(&mut pinned, scaled, (-75, 32), (-65, 42));
        assert_eq!(pinned.strokes[0].points, [(40, 30), (100, 60)]);
        drag(&mut pinned, scaled, (-50, 42), (20, 42));
        assert_eq!(pinned.strokes[0].points, [(40, 30), (200, 60)]);
        assert_eq!(ink.strokes[0].points, [(20, 10), (80, 40)]);
        let mut image = Image {
            width: 201,
            height: 101,
            pixels: vec![0; 201 * 101 * 4],
        };
        pinned.apply(&mut image);
        let pixel = |x: usize, y: usize| &image.pixels[(y * 201 + x) * 4..(y * 201 + x) * 4 + 3];
        assert_eq!(pixel(20, 10), [0, 0, 0]);
        assert_eq!(pixel(40, 30), [48, 65, 230]);
        assert_eq!(pixel(200, 60), [48, 65, 230]);
    }

    #[test]
    fn cancel_or_click_does_not_create_extra_box_or_move_history() {
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Box));
        drag(&mut ink, view(), (50, 20), (50, 20));
        assert!(!ink.marked());
        drag(&mut ink, view(), (10, 10), (70, 40));
        ink.begin(POINT { x: 40, y: 25 }, view());
        ink.extend(POINT { x: 80, y: 60 }, view());
        ink.cancel_drag();
        assert_eq!(ink.strokes[0].points, [(10, 10), (70, 40)]);
        ink.set_tool(Some(Action::Pen));
        drag(&mut ink, view(), (40, 25), (180, 90));
        assert_eq!(ink.strokes.len(), 2);
        ink.undo();
        ink.undo();
        assert!(!ink.marked());
    }
    #[test]
    fn annotation_hits_last_pixel_in_scaled_long_image() {
        let bounds = RECT {
            left: -500,
            top: 50,
            right: -100,
            bottom: 350,
        };
        let v = fit_image(bounds, 500, 3000);
        assert_eq!(
            pixel_at(
                POINT {
                    x: v.right - 1,
                    y: v.bottom - 1
                },
                v,
                500,
                3000
            ),
            (499, 2999)
        );
        let bar = Toolbar::new(v, bounds, 96);
        assert!(bar.bounds.left >= bounds.left && bar.bounds.right <= bounds.right);
    }
}
