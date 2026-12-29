use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreatePen, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, GetMonitorInfoW, HDC, LineTo,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MoveToEx, PS_SOLID, SelectObject,
};

use super::detect::{contains_point, rect_height, rect_width};
use super::geometry::{
    ResizeHandle, apply_move, apply_resize, handle_points, hit_test_handle, rect_from_points,
};
use super::{
    annotation::Label,
    arrow::Arrow,
    output::Image,
    palette::{Palette, Style},
};
use crate::app::theme::{FontSet, draw_text, fill_rect, fill_round_rect, rgb, scale};
use std::rc::Rc;
use windows_sys::Win32::UI::WindowsAndMessaging::{IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_SIZEALL};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Pen,
    Box,
    Arrow,
    Text,
    Delete,
    Color(u32),
    Size(i32),
    CustomColor,
    Font,
    Bold,
    Italic,
    Underline,
    Width(i32),
    Fill(bool),
    Confirm,
    Cancel,
    Undo,
    Scroll,
    Copy,
    Save,
    Pin,
    Ocr,
    AiOcr,
    Translate,
}

impl Action {
    pub fn is_style(self) -> bool {
        matches!(
            self,
            Self::Color(_)
                | Self::Size(_)
                | Self::CustomColor
                | Self::Font
                | Self::Bold
                | Self::Italic
                | Self::Underline
                | Self::Width(_)
                | Self::Fill(_)
        )
    }
}
const ITEMS: [(Action, &str, i32); 13] = [
    (Action::Pen, "画笔", 44),
    (Action::Box, "矩形", 44),
    (Action::Arrow, "箭头", 44),
    (Action::Text, "文字", 44),
    (Action::Delete, "删除", 44),
    (Action::Undo, "撤销", 44),
    (Action::Scroll, "长截图", 58),
    (Action::Copy, "复制", 44),
    (Action::Save, "保存", 44),
    (Action::Pin, "贴图", 44),
    (Action::Ocr, "提取文字", 74),
    (Action::AiOcr, "AI 提取", 62),
    (Action::Translate, "图片翻译", 74),
];

pub(super) const BAR_BG: u32 = rgb(30, 32, 35);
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
    pub palette: Option<Palette>,
}

impl Toolbar {
    // 工具栏使用选区所在显示器的坐标；窄屏按比例收紧按钮。
    pub fn new(selection: RECT, monitor: RECT, dpi: u32, ink: &Ink) -> Self {
        let gap = scale(6, dpi);
        let height = scale(34, dpi);
        let mut widths = ITEMS.map(|(_, _, width)| scale(width, dpi));
        let online = crate::ai::enabled();
        if !online {
            for (width, (action, _, _)) in widths.iter_mut().zip(ITEMS) {
                if matches!(action, Action::AiOcr | Action::Translate) {
                    *width = 0;
                }
            }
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
        // 文字工具提前给输入行留位，开始输入时按钮不会突然换边。
        let styled = ink.tool.filter(|tool| *tool != Action::Delete);
        let extra = match styled {
            Some(Action::Text) => Palette::height(dpi, true) + gap,
            Some(_) => Palette::height(dpi, false) + gap,
            None => 0,
        };
        let y = if selection.bottom + gap + height + extra <= monitor.bottom {
            selection.bottom + gap
        } else if selection.top - gap - height - extra >= monitor.top {
            selection.top - gap - height
        } else if selection.bottom + gap + height <= monitor.bottom {
            selection.bottom + gap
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
            let action = ITEMS[i].0;
            if action == Action::Copy || (action == Action::AiOcr && online) {
                let line = RECT {
                    left: left + gap / 2,
                    right: left + gap / 2 + 1,
                    top: y + gap,
                    bottom: y + height - gap,
                };
                if action == Action::Copy {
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
        let palette = styled.map(|tool| {
            let height = Palette::height(dpi, ink.editing());
            let width = Palette::width(dpi, rect_width(monitor));
            let left = x.min(monitor.right - width);
            let below = bounds.bottom + gap;
            let above = bounds.top - gap - height;
            let top = if (bounds.top >= selection.bottom && below + height <= monitor.bottom)
                || above < monitor.top
            {
                below.min(monitor.bottom - height).max(monitor.top)
            } else {
                above
            };
            Palette::new(
                RECT {
                    left,
                    top,
                    right: left + width,
                    bottom: top + height,
                },
                dpi,
                tool,
                ink.editing(),
                ink.style(),
            )
        });
        Self {
            bounds,
            buttons,
            divider,
            online_divider,
            palette,
        }
    }

    pub fn hit(&self, point: POINT) -> Option<Action> {
        if let Some(action) = self.palette.as_ref().and_then(|p| p.hit(point)) {
            return Some(action);
        }
        self.buttons
            .iter()
            .position(|r| r.right > r.left && contains_point(*r, point.x, point.y))
            .map(|i| ITEMS[i].0)
    }

    pub fn contains(&self, point: POINT) -> bool {
        contains_point(self.bounds, point.x, point.y)
            || self
                .palette
                .as_ref()
                .is_some_and(|p| contains_point(p.bounds, point.x, point.y))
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
            let disabled = (*action == Action::Undo && !ink.can_undo() && !ink.editing())
                || (*action == Action::Delete
                    && !ink.marked()
                    && !ink.editing()
                    && ink.tool != Some(Action::Delete))
                || (*action == Action::Scroll && (long || ink.marked()));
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
        if let Some(palette) = &self.palette {
            palette.paint(dc, fonts, dpi, ink.style());
        }
    }
}

type Pixel = (i32, i32);

#[derive(Clone)]
struct Stroke {
    shape: Action,
    points: Vec<Pixel>,
    style: Style,
    label: Option<Rc<Label>>,
}

impl Stroke {
    fn arrow(&self) -> Option<Arrow> {
        Arrow::new(self.points[0], *self.points.last()?, self.style.width)
    }

    fn thickness(&self, view: InkView) -> i32 {
        ((self.style.width as f64 * rect_width(view.rect) as f64 / view.width.max(1) as f64).round()
            as i32)
            .max(1)
    }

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

    fn hit(&self, cursor: POINT, view: InkView, deleting: bool) -> bool {
        let pad = scale(3, view.dpi);
        match self.shape {
            Action::Arrow => self.arrow().is_some_and(|arrow| arrow.hit(cursor, view)),
            Action::Pen => {
                // 按每段笔迹的实际位置命中，折线围住的空白不属于笔迹。
                let radius = (self.thickness(view) + 1) / 2 + pad;
                let mut a = view.project(self.points[0]);
                self.points.iter().any(|&point| {
                    let b = view.project(point);
                    let hit = near_segment(cursor, a, b, radius);
                    a = b;
                    hit
                })
            }
            Action::Box | Action::Text => {
                let r = view.project_rect(self.bounds());
                let edge = deleting && self.shape == Action::Box && !self.style.filled;
                let pad = if edge {
                    pad + (self.thickness(view) + 1) / 2
                } else {
                    pad
                };
                let dx = (r.left - cursor.x).max(cursor.x - r.right);
                let dy = (r.top - cursor.y).max(cursor.y - r.bottom);
                // 移动时允许拖动框内区域，删除时可穿过空心框点到下面的标注。
                dx <= pad && dy <= pad && (!edge || dx >= -pad || dy >= -pad)
            }
            _ => false,
        }
    }
}

fn near_segment(p: POINT, a: POINT, b: POINT, radius: i32) -> bool {
    let dx = f64::from(b.x - a.x);
    let dy = f64::from(b.y - a.y);
    let x = f64::from(p.x - a.x);
    let y = f64::from(p.y - a.y);
    let t = ((x * dx + y * dy) / (dx * dx + dy * dy).max(1.0)).clamp(0.0, 1.0);
    (x - t * dx).powi(2) + (y - t * dy).powi(2) <= f64::from(radius).powi(2)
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
    pub(super) fn project(self, p: Pixel) -> POINT {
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
enum Handle {
    Box(ResizeHandle),
    Endpoint(usize),
}

enum Drag {
    Draw,
    Edit {
        index: usize,
        original: Stroke,
        down: POINT,
        handle: Option<Handle>,
    },
    Delete {
        index: usize,
        inside: bool,
    },
}

#[derive(Clone)]
enum Undo {
    Draw,
    Replace { index: usize, original: Stroke },
    Remove { index: usize, stroke: Stroke },
}

struct Draft {
    anchor: Pixel,
    index: Option<usize>,
    preview: Option<Stroke>,
}

#[derive(Default)]
pub struct Ink {
    pub tool: Option<Action>,
    strokes: Vec<Stroke>,
    selected: Option<usize>,
    drag: Option<Drag>,
    history: Vec<Undo>,
    styles: [Style; 4],
    draft: Option<Draft>,
}

impl Ink {
    pub fn for_pin(&self) -> Self {
        Self {
            strokes: self.strokes.clone(),
            history: self.history.clone(),
            styles: self.styles,
            ..Self::default()
        }
    }
    pub fn set_tool(&mut self, tool: Option<Action>) {
        self.cancel_drag();
        self.selected = None;
        self.tool = tool;
    }
    pub fn editing(&self) -> bool {
        self.draft.is_some()
    }
    pub fn start_text(&mut self, cursor: POINT, view: InkView, double_click: bool) -> bool {
        if self.tool != Some(Action::Text) || self.editing() {
            return false;
        }
        let index = self.hit(cursor, view).map(|(i, _)| i);
        if index.is_some() && !double_click {
            return false;
        }
        let preview = index.map(|i| self.strokes[i].clone());
        let mut anchor = view.pixel(cursor);
        if let Some(stroke) = &preview {
            anchor = stroke.points[0];
            self.styles[2] = stroke.style;
        }
        self.selected = None;
        self.draft = Some(Draft {
            anchor,
            index,
            preview,
        });
        true
    }
    pub fn text(&self) -> &str {
        self.draft
            .as_ref()
            .and_then(|d| d.preview.as_ref())
            .and_then(|s| s.label.as_ref())
            .map_or("", |l| l.text.as_str())
    }
    pub fn text_clipped(&self) -> bool {
        self.draft
            .as_ref()
            .and_then(|d| d.preview.as_ref())
            .and_then(|s| s.label.as_ref())
            .is_some_and(|l| l.clipped)
    }
    pub fn update_text(&mut self, text: &str, view: InkView) {
        let Some(draft) = &mut self.draft else { return };
        let style = self.styles[2];
        let px = ((style.pixels(view.dpi) as i64 * view.width as i64)
            / rect_width(view.rect).max(1) as i64)
            .clamp(1, 384) as i32;
        draft.preview = Label::new(text, style, px, view.width, view.height).map(|label| {
            let x = draft.anchor.0.min(view.width - label.width);
            let y = draft.anchor.1.min(view.height - label.height);
            Stroke {
                shape: Action::Text,
                style,
                points: vec![(x, y), (x + label.width - 1, y + label.height - 1)],
                label: Some(Rc::new(label)),
            }
        });
    }
    fn style_index(&self) -> usize {
        match self.tool {
            Some(Action::Box) => 1,
            Some(Action::Text) => 2,
            Some(Action::Arrow) => 3,
            _ => 0,
        }
    }
    pub fn style(&self) -> Style {
        self.styles[self.style_index()]
    }
    pub fn apply_style(&mut self, style: Style, view: InkView) {
        let tool = self.style_index();
        self.styles[tool] = style;
        if let Some(index) = self.selected
            && matches!(self.tool, Some(Action::Box | Action::Arrow))
            && self.strokes[index].style != style
        {
            let original = self.strokes[index].clone();
            self.history.push(Undo::Replace { index, original });
            self.strokes[index].style = style;
        }
        if self.editing() {
            let text = self.text().to_owned();
            self.update_text(&text, view);
        }
    }
    pub fn finish_text(&mut self, save: bool) {
        let Some(draft) = self.draft.take() else {
            return;
        };
        let Some(stroke) = draft.preview.filter(|_| save) else {
            return;
        };
        if let Some(index) = draft.index {
            let old = &self.strokes[index];
            if let (Some(a), Some(b)) = (&old.label, &stroke.label)
                && a.text == b.text
                && old.style == stroke.style
            {
                return;
            }
            let original = std::mem::replace(&mut self.strokes[index], stroke);
            self.history.push(Undo::Replace { index, original });
        } else {
            self.strokes.push(stroke);
            self.history.push(Undo::Draw);
        }
        self.selected = Some(draft.index.unwrap_or(self.strokes.len() - 1));
    }
    pub fn drawing(&self) -> bool {
        self.drag.is_some()
    }
    pub fn marked(&self) -> bool {
        !self.strokes.is_empty()
    }
    pub fn can_undo(&self) -> bool {
        !self.history.is_empty()
    }
    pub fn delete_selected(&mut self) -> bool {
        if self.editing() || self.drawing() {
            return false;
        }
        let Some(index) = self.selected.take() else {
            return false;
        };
        let stroke = self.strokes.remove(index);
        // 按原层级插回，保证更早的编辑记录仍指向原标注。
        self.history.push(Undo::Remove { index, stroke });
        true
    }

    pub fn undo(&mut self) {
        if self.editing() {
            return;
        }
        if self.drawing() {
            self.cancel_drag();
            return;
        }
        self.selected = None;
        match self.history.pop() {
            Some(Undo::Draw) => {
                self.strokes.pop();
            }
            Some(Undo::Replace { index, original }) => {
                if self.tool == Some(original.shape)
                    && matches!(original.shape, Action::Box | Action::Arrow)
                {
                    self.selected = Some(index);
                    self.styles[self.style_index()] = original.style;
                }
                self.strokes[index] = original;
            }
            Some(Undo::Remove { index, stroke }) => self.strokes.insert(index, stroke),
            None => {}
        }
    }
    fn hit(&self, cursor: POINT, view: InkView) -> Option<(usize, Option<Handle>)> {
        if self.tool == Some(Action::Pen) || !contains_point(view.rect, cursor.x, cursor.y) {
            return None;
        }
        let deleting = self.tool == Some(Action::Delete);
        if !deleting && let Some(index) = self.selected {
            let stroke = &self.strokes[index];
            let radius = scale(5, view.dpi);
            if stroke.shape == Action::Box {
                let r = view.project_rect(stroke.bounds());
                if let Some(handle) = hit_test_handle(r, cursor, radius) {
                    return Some((index, Some(Handle::Box(handle))));
                }
            } else if stroke.shape == Action::Arrow {
                let endpoint = stroke
                    .points
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &point)| {
                        let p = view.project(point);
                        let dx = (p.x - cursor.x).abs();
                        let dy = (p.y - cursor.y).abs();
                        (dx <= radius && dy <= radius).then(|| (dx * dx + dy * dy, i))
                    })
                    .min();
                if let Some((_, i)) = endpoint {
                    return Some((index, Some(Handle::Endpoint(i))));
                }
            }
        }
        self.strokes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, stroke)| {
                if !deleting
                    && (stroke.shape == Action::Pen
                        || self.tool.is_some_and(|tool| tool != stroke.shape))
                {
                    return None;
                }
                stroke.hit(cursor, view, deleting).then_some((index, None))
            })
    }

    pub fn cursor(&self, cursor: POINT, view: InkView) -> *const u16 {
        match self.hit(cursor, view) {
            Some(_) if self.tool == Some(Action::Delete) => IDC_HAND,
            Some((_, Some(Handle::Box(handle)))) => handle.cursor(),
            Some((_, Some(Handle::Endpoint(_)))) => IDC_CROSS,
            Some((_, None)) => IDC_SIZEALL,
            None if self.tool == Some(Action::Text) => IDC_IBEAM,
            None => IDC_CROSS,
        }
    }

    pub fn begin(&mut self, cursor: POINT, view: InkView) -> bool {
        if self.drawing() || self.editing() {
            return false;
        }
        let point = view.pixel(cursor);
        if let Some((index, handle)) = self.hit(cursor, view) {
            self.selected = Some(index);
            if self.tool == Some(Action::Delete) {
                self.drag = Some(Drag::Delete {
                    index,
                    inside: true,
                });
                return true;
            }
            if matches!(self.tool, Some(Action::Box | Action::Arrow)) {
                self.styles[self.style_index()] = self.strokes[index].style;
            }
            self.drag = Some(Drag::Edit {
                index,
                handle,
                original: self.strokes[index].clone(),
                down: POINT {
                    x: point.0,
                    y: point.1,
                },
            });
            return true;
        }
        self.selected = None;
        if let Some(shape @ (Action::Box | Action::Pen | Action::Arrow)) = self.tool {
            self.strokes.push(Stroke {
                shape,
                points: vec![point],
                style: self.style(),
                label: None,
            });
            self.drag = Some(Drag::Draw);
            return true;
        }
        false
    }
    pub fn extend(&mut self, cursor: POINT, view: InkView) {
        let point = view.pixel(cursor);
        match &mut self.drag {
            Some(Drag::Draw) => {
                let stroke = self.strokes.last_mut().unwrap();
                if matches!(stroke.shape, Action::Box | Action::Arrow) {
                    stroke.points.truncate(1);
                }
                if stroke.points.last() != Some(&point) {
                    stroke.points.push(point);
                }
            }
            Some(Drag::Delete { index, inside }) => {
                *inside = contains_point(view.rect, cursor.x, cursor.y)
                    && self.strokes[*index].hit(cursor, view, true);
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
                let stroke = &mut self.strokes[*index];
                let rect = original.bounds();
                let dx = current.x - down.x;
                let dy = current.y - down.y;
                match *handle {
                    Some(Handle::Box(handle)) => {
                        let anchor = handle.position(rect);
                        let to = POINT {
                            x: anchor.x + dx,
                            y: anchor.y + dy,
                        };
                        stroke.set_bounds(apply_resize(rect, handle, to, bounds));
                    }
                    Some(Handle::Endpoint(i)) => {
                        let (x, y) = original.points[i];
                        stroke.points[i] = (
                            (x + dx).clamp(0, bounds.right),
                            (y + dy).clamp(0, bounds.bottom),
                        );
                    }
                    None => {
                        // 平移保留起止点顺序，不能用归一化矩形覆盖箭头方向。
                        let moved = apply_move(rect, *down, current, bounds);
                        for (p, &(x, y)) in stroke.points.iter_mut().zip(&original.points) {
                            *p = (x + moved.left - rect.left, y + moved.top - rect.top);
                        }
                    }
                }
            }
            None => {}
        }
    }
    pub fn finish(&mut self) {
        match self.drag.take() {
            Some(Drag::Draw) => {
                let stroke = self.strokes.last_mut().unwrap();
                if stroke.shape == Action::Box {
                    let r = stroke.bounds();
                    if rect_width(r) == 0 || rect_height(r) == 0 {
                        self.strokes.pop();
                        return;
                    }
                    stroke.set_bounds(r);
                } else if stroke.shape == Action::Arrow && stroke.arrow().is_none() {
                    self.strokes.pop();
                    return;
                }
                self.selected = Some(self.strokes.len() - 1);
                self.history.push(Undo::Draw);
            }
            Some(Drag::Delete { inside, .. }) => {
                if inside {
                    self.delete_selected();
                } else {
                    self.selected = None;
                }
            }
            Some(Drag::Edit {
                index, original, ..
            }) => {
                let stroke = &self.strokes[index];
                let r = stroke.bounds();
                if (stroke.shape == Action::Box && (rect_width(r) == 0 || rect_height(r) == 0))
                    || (stroke.shape == Action::Arrow && stroke.arrow().is_none())
                {
                    self.strokes[index] = original;
                } else if original.points != stroke.points {
                    self.history.push(Undo::Replace { index, original });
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
            }) => self.strokes[index] = original,
            Some(Drag::Delete { .. }) => self.selected = None,
            None => {}
        }
    }
    pub fn paint(&self, dc: HDC, view: InkView) {
        use windows_sys::Win32::Graphics::Gdi::{IntersectClipRect, RestoreDC, SaveDC};
        let clip = unsafe {
            let saved = SaveDC(dc);
            if saved != 0 {
                IntersectClipRect(
                    dc,
                    view.rect.left,
                    view.rect.top,
                    view.rect.right,
                    view.rect.bottom,
                );
            }
            saved
        };
        let hidden = self.draft.as_ref().and_then(|d| d.index);
        let preview = self.draft.as_ref().and_then(|d| d.preview.as_ref());
        if let Some(draft) = &self.draft
            && preview.is_none()
        {
            let p = view.project(draft.anchor);
            let height = self.styles[2].pixels(view.dpi).min(rect_height(view.rect));
            let top = p.y.min(view.rect.bottom - height);
            let w = scale(2, view.dpi);
            let left = p.x.min(view.rect.right - w);
            fill_rect(
                dc,
                RECT {
                    left,
                    top,
                    right: left + w,
                    bottom: top + height,
                },
                self.styles[2].color,
            );
        }
        unsafe {
            for (i, stroke) in self.strokes.iter().enumerate() {
                // 按住时预览删除效果，移出目标再松开即可放弃。
                if matches!(self.drag, Some(Drag::Delete { index, inside: true }) if index == i) {
                    continue;
                }
                let stroke = if hidden == Some(i) {
                    let Some(s) = preview else { continue };
                    s
                } else {
                    stroke
                };
                if let Some(label) = &stroke.label {
                    label.paint(dc, view.project_rect(stroke.bounds()));
                    continue;
                }
                if stroke.shape == Action::Arrow {
                    if let Some(arrow) = stroke.arrow() {
                        arrow.paint(dc, view, stroke.style.color);
                    }
                    continue;
                }
                if stroke.shape == Action::Box && stroke.style.filled {
                    let mut r = view.project_rect(stroke.bounds());
                    r.right += 1;
                    r.bottom += 1;
                    fill_rect(dc, r, stroke.style.color);
                    continue;
                }
                let pen = CreatePen(PS_SOLID, stroke.thickness(view), stroke.style.color);
                let old = SelectObject(dc, pen);
                stroke.segments(|a, b| {
                    let POINT { x, y } = view.project(a);
                    let POINT { x: u, y: v } = view.project(b);
                    MoveToEx(dc, x, y, std::ptr::null_mut());
                    LineTo(dc, if x == u && y == v { u + 1 } else { u }, v);
                });
                SelectObject(dc, old);
                DeleteObject(pen);
            }
        }
        if hidden.is_none()
            && let Some(stroke) = preview
            && let Some(label) = &stroke.label
        {
            label.paint(dc, view.project_rect(stroke.bounds()));
        }
        if clip != 0 {
            unsafe {
                RestoreDC(dc, clip);
            }
        }
        if let Some(index) = self.selected
            && self.tool != Some(Action::Delete)
        {
            let stroke = &self.strokes[index];
            let d = scale(3, view.dpi);
            let paint_handle = |p: POINT| {
                let handle = RECT {
                    left: p.x - d,
                    top: p.y - d,
                    right: p.x + d + 1,
                    bottom: p.y + d + 1,
                };
                fill_round_rect(dc, handle, 1, rgb(255, 255, 255), Some(stroke.style.color));
            };
            if stroke.shape == Action::Box {
                for (_, p) in handle_points(view.project_rect(stroke.bounds())) {
                    paint_handle(p);
                }
            } else if stroke.shape == Action::Arrow {
                for &point in &stroke.points {
                    paint_handle(view.project(point));
                }
            }
        }
    }
    pub fn apply(&self, image: &mut Image) {
        for stroke in &self.strokes {
            if let Some(label) = &stroke.label {
                let (x, y) = stroke.points[0];
                label.apply(image, x, y);
            } else if stroke.shape == Action::Arrow {
                if let Some(arrow) = stroke.arrow() {
                    arrow.apply(image, stroke.style.color);
                }
            } else {
                let [r, g, b, _] = stroke.style.color.to_le_bytes();
                if stroke.shape == Action::Box && stroke.style.filled {
                    let rect = stroke.bounds();
                    image.fill_box(rect, [b, g, r]);
                } else {
                    stroke.segments(|from, to| {
                        image.draw_line(from, to, [b, g, r], stroke.style.width)
                    });
                }
            }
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

    use super::super::detect::rect_eq;
    use super::super::palette::COLORS;
    impl Ink {
        fn set_style(&mut self, action: Action, view: InkView) {
            self.apply_style(
                self.style()
                    .change(std::ptr::null_mut(), action, view.dpi)
                    .unwrap(),
                view,
            );
        }
    }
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
    fn arrow_and_delete_buttons_work_on_a_narrow_monitor() {
        let monitor = RECT {
            left: -800,
            top: 0,
            right: 0,
            bottom: 600,
        };
        let rect = fit_image(monitor, 800, 3000);
        for dpi in [96, 144, 192] {
            let mut ink = Ink::default();
            ink.set_tool(Some(Action::Arrow));
            drag(&mut ink, view(), (20, 60), (110, 10));
            for tool in [Action::Arrow, Action::Delete] {
                ink.set_tool(Some(tool));
                let bar = Toolbar::new(rect, monitor, dpi, &ink);
                assert!(bar.bounds.left >= monitor.left && bar.bounds.right <= monitor.right);
                let i = ITEMS.iter().position(|item| item.0 == tool).unwrap();
                let r = bar.buttons[i];
                let center = POINT {
                    x: (r.left + r.right) / 2,
                    y: (r.top + r.bottom) / 2,
                };
                assert!(bar.hit(center) == Some(tool));
                if tool == Action::Arrow {
                    let options = &bar.palette.as_ref().unwrap().options;
                    assert!(options.iter().any(|item| item.0 == Action::Width(5)));
                    assert!(!options.iter().any(|item| matches!(item.0, Action::Fill(_))));
                } else {
                    assert!(bar.palette.is_none());
                }
            }
        }
    }

    #[test]
    fn arrow_edits_keep_direction_and_allow_horizontal_and_vertical_lines() {
        let v = view();
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Arrow));
        drag(&mut ink, v, (40, 20), (40, 20));
        assert!(!ink.marked() && !ink.can_undo());
        drag(&mut ink, v, (150, 30), (30, 30));
        drag(&mut ink, v, (80, 30), (90, 45));
        assert_eq!(ink.strokes[0].points, [(160, 45), (40, 45)]);
        drag(&mut ink, v, (160, 45), (40, 90));
        assert_eq!(ink.strokes[0].points, [(40, 90), (40, 45)]);
        drag(&mut ink, v, (40, 45), (40, 90));
        assert_eq!(ink.strokes[0].points, [(40, 90), (40, 45)]);
        ink.set_style(Action::Width(8), v);
        ink.set_style(Action::Color(COLORS[4]), v);
        assert_eq!(ink.strokes[0].style.color, COLORS[4]);
        ink.set_tool(Some(Action::Pen));
        assert_eq!(ink.style().width, 3);
        ink.set_tool(Some(Action::Arrow));
        ink.undo();
        assert_eq!((ink.style().width, ink.style().color), (8, COLORS[0]));
        ink.undo();
        ink.undo();
        assert_eq!(ink.strokes[0].points, [(160, 45), (40, 45)]);
        ink.undo();
        assert_eq!(ink.strokes[0].points, [(150, 30), (30, 30)]);
        ink.undo();
        assert!(!ink.marked() && !ink.can_undo());
    }

    #[test]
    fn delete_targets_a_stroke_through_a_hollow_box_and_restores_its_layer() {
        let v = view();
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Pen));
        drag(&mut ink, v, (20, 20), (100, 80));
        ink.set_tool(Some(Action::Arrow));
        drag(&mut ink, v, (30, 50), (150, 50));
        ink.set_style(Action::Color(COLORS[3]), v);
        ink.set_tool(Some(Action::Box));
        drag(&mut ink, v, (5, 5), (180, 95));
        ink.set_tool(Some(Action::Delete));
        assert!(!ink.begin(POINT { x: 80, y: 30 }, v));
        drag(&mut ink, v, (60, 50), (70, 70));
        assert_eq!(ink.strokes.len(), 3);
        drag(&mut ink, v, (60, 50), (60, 50));
        assert_eq!(ink.strokes.len(), 2);
        assert!(ink.strokes[0].shape == Action::Pen && ink.strokes[1].shape == Action::Box);
        let mut pin = ink.for_pin();
        pin.undo();
        assert_eq!(pin.strokes[1].style.color, COLORS[3]);
        pin.undo();
        pin.undo();
        assert_eq!(pin.strokes[1].style.color, COLORS[0]);
        assert_eq!(ink.strokes.len(), 2);
        drag(&mut ink, v, (60, 50), (60, 50));
        drag(&mut ink, v, (5, 30), (5, 30));
        assert!(!ink.marked() && ink.can_undo());
        for count in 1..=3 {
            ink.undo();
            assert_eq!(ink.strokes.len(), count);
        }
        assert!(ink.strokes[1].shape == Action::Arrow);
        assert!(ink.strokes[2].shape == Action::Box);
    }

    #[test]
    fn delete_respects_text_input_and_scales_single_points_and_filled_boxes() {
        let v = view();
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Pen));
        drag(&mut ink, v, (20, 20), (20, 20));
        ink.set_tool(Some(Action::Box));
        ink.set_style(Action::Fill(true), v);
        drag(&mut ink, v, (60, 20), (120, 80));
        ink.set_tool(Some(Action::Text));
        assert!(ink.start_text(POINT { x: 130, y: 20 }, v, false));
        ink.update_text("注释", v);
        assert!(!ink.delete_selected());
        ink.finish_text(true);
        assert!(ink.delete_selected());
        ink.undo();
        ink.set_tool(Some(Action::Delete));
        let scaled = InkView {
            rect: RECT {
                left: -200,
                top: 20,
                right: -99,
                bottom: 71,
            },
            ..v
        };
        drag(&mut ink, scaled, (-190, 30), (-190, 30));
        assert_eq!(ink.strokes.len(), 2);
        drag(&mut ink, scaled, (-155, 45), (-155, 45));
        assert_eq!(ink.strokes.len(), 1);
        assert!(ink.begin(POINT { x: -132, y: 33 }, scaled));
        ink.cancel_drag();
        assert!(!ink.delete_selected());
        drag(&mut ink, scaled, (-132, 33), (-132, 33));
        assert!(!ink.marked());
    }

    #[test]
    fn variable_width_fill_and_style_undo_match_the_output() {
        let v = view();
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Pen));
        let custom = rgb(12, 35, 168);
        ink.set_style(Action::Color(custom), v);
        ink.set_style(Action::Width(8), v);
        drag(&mut ink, v, (0, 10), (100, 10));
        ink.set_tool(Some(Action::Box));
        assert_eq!(ink.style().color, COLORS[0]);
        drag(&mut ink, v, (50, 35), (140, 80));
        ink.set_style(Action::Fill(true), v);
        let mut image = Image {
            width: 201,
            height: 101,
            pixels: vec![255; 201 * 101 * 4],
        };
        ink.apply(&mut image);
        let pixels = image.pixels.as_chunks::<4>().0;
        let line = (0..30)
            .filter(|y| pixels[y * 201 + 24] == [168, 35, 12, 255])
            .count();
        assert_eq!(line, 8);
        assert_eq!(pixels[49 * 201 + 80], [48, 65, 230, 255]);
        ink.undo();
        assert!(!ink.style().filled);
        image.pixels.fill(255);
        ink.apply(&mut image);
        assert_eq!(image.pixels.as_chunks::<4>().0[49 * 201 + 80], [255; 4]);
        ink.set_tool(Some(Action::Pen));
        assert_eq!((ink.style().width, ink.style().color), (8, custom));
    }
    #[test]
    fn colors_remain_per_stroke_and_text_can_move_change_and_undo() {
        let v = view();
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Pen));
        drag(&mut ink, v, (5, 5), (55, 5));
        ink.set_tool(Some(Action::Box));
        ink.set_style(Action::Color(COLORS[3]), v);
        drag(&mut ink, v, (8, 20), (45, 50));
        ink.set_tool(Some(Action::Text));
        ink.set_style(Action::Color(COLORS[5]), v);
        assert!(ink.start_text(POINT { x: 60, y: 30 }, v, false));
        ink.update_text("示例", v);
        ink.finish_text(true);
        let render = |ink: &Ink| {
            let mut image = Image {
                width: 201,
                height: 101,
                pixels: vec![255; 201 * 101 * 4],
            };
            ink.apply(&mut image);
            image.pixels
        };
        let original = render(&ink);
        let pixels = original.as_chunks::<4>().0;
        assert_eq!(pixels[5 * 201 + 10], [48, 65, 230, 255]);
        assert_eq!(pixels[20 * 201 + 10], [123, 201, 59, 255]);
        assert!(pixels.contains(&[255, 118, 66, 255]));
        assert!(render(&ink.for_pin()) == original);
        drag(&mut ink, v, (65, 35), (95, 55));
        assert_eq!(ink.strokes[2].points[0], (90, 50));
        let moved = render(&ink);
        assert!(moved != original);
        assert!(ink.start_text(POINT { x: 96, y: 53 }, v, true));
        ink.update_text("改", v);
        ink.set_style(Action::Color(rgb(0, 0, 0)), v);
        ink.set_style(Action::Size(12), v);
        ink.finish_text(true);
        assert!(render(&ink).as_chunks::<4>().0.contains(&[0, 0, 0, 255]));
        ink.undo();
        assert!(render(&ink) == moved);
        ink.undo();
        assert!(render(&ink) == original);
        ink.undo();
        assert_eq!(ink.strokes.len(), 2);
    }

    #[test]
    fn long_text_wraps_and_warns_if_it_cannot_fit() {
        let mut ink = Ink::default();
        ink.set_tool(Some(Action::Text));
        let v = view();
        assert!(ink.start_text(POINT { x: 180, y: 90 }, v, false));
        ink.update_text("这里是一行需要换行的中文标注", v);
        assert!(!ink.text_clipped());
        ink.finish_text(true);
        let rect = ink.strokes[0].bounds();
        assert!(rect_height(rect) > 40 && rect.bottom < v.height && rect.right < v.width);
        assert!(ink.start_text(POINT { x: 180, y: 90 }, v, true));
        ink.update_text(&"文字".repeat(60), v);
        assert!(ink.text_clipped());
        ink.finish_text(false);
        assert_eq!(ink.history.len(), 1);
    }
    #[test]
    fn text_styles_fit_monitor_and_scaled_image_edges() {
        for dpi in [96, 120, 144, 192] {
            let monitor = RECT {
                left: -800,
                top: 0,
                right: 0,
                bottom: 600,
            };
            let rect = fit_image(monitor, 800, 3000);
            let v = InkView {
                rect,
                width: 800,
                height: 3000,
                dpi,
            };
            let mut ink = Ink::default();
            ink.set_tool(Some(Action::Text));
            let pt = POINT {
                x: rect.right - 1,
                y: rect.bottom - 1,
            };
            assert!(ink.start_text(pt, v, false));
            ink.update_text("   ", v);
            ink.finish_text(true);
            assert!(!ink.marked());
            assert!(ink.start_text(pt, v, false));
            let bar = Toolbar::new(rect, monitor, dpi, &ink);
            let palette = bar.palette.as_ref().unwrap();
            let input = palette.input.unwrap();
            assert!(input.left >= monitor.left && input.right <= monitor.right);
            for (action, button) in &palette.options {
                assert!(button.left >= monitor.left && button.right <= monitor.right);
                assert!(button.top >= monitor.top && button.bottom <= monitor.bottom);
                let center = POINT {
                    x: (button.left + button.right) / 2,
                    y: (button.top + button.bottom) / 2,
                };
                assert!(bar.contains(center) && bar.hit(center) == Some(*action));
            }
            ink.update_text("边界", v);
            ink.finish_text(true);
            let r = ink.strokes[0].bounds();
            assert_eq!((r.right, r.bottom), (799, 2999));
            assert!(r.left >= 0 && r.top >= 0);
        }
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
        let bar = Toolbar::new(v, bounds, 96, &Ink::default());
        assert!(bar.bounds.left >= bounds.left && bar.bounds.right <= bounds.right);
    }
}
