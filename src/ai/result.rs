//! 每次请求独占一个通道。工作线程只在编码时持有原始输入，关闭后旧响应无法覆盖下一次结果。
use std::{
    cell::RefCell,
    mem, ptr,
    sync::{Arc, mpsc},
    thread,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{EM_GETSEL, EM_SETSEL, WM_MOUSELEAVE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

use super::{Request, language, preview::Preview, setting};
use crate::app::{self, clipboard, config::ToolConfig, module::SelectOption, theme::*, ui::*};

const READY: u32 = WM_APP + 71;
const COPIED: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Language,
    Settings,
    Compare,
    Close,
    Copy,
    CopyClose,
}

struct Panel {
    hwnd: HWND,
    edit: HWND,
    original: HWND,
    request: Arc<Request>,
    config: ToolConfig,
    target: SelectOption,
    fonts: FontSet,
    dpi: u32,
    receiver: mpsc::Receiver<Result<String, String>>,
    result: Option<Result<String, String>>,
    compare: bool,
    preview: Preview,
    hover: Option<Action>,
    pressed: Option<Action>,
    copied: bool,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

pub(super) fn close() {
    if let Some(panel) = PANEL.take() {
        popup::unwatch(panel.hwnd);
        unsafe {
            DestroyWindow(panel.hwnd);
        }
    }
}

impl Panel {
    fn text(&self) -> Option<&String> {
        self.result.as_ref()?.as_ref().ok()
    }

    fn layout(&self) -> Layout {
        let mut area = unsafe { mem::zeroed() };
        unsafe {
            GetClientRect(self.hwnd, &mut area);
        }
        Layout::new(area, self.dpi, self.compare, self.text().is_some())
    }

    fn hit(&self, pt: POINT) -> Option<Action> {
        let layout = self.layout();
        if self.can_switch() && pt_in_rect(layout.language, pt.x, pt.y) {
            return Some(Action::Language);
        }
        layout
            .buttons
            .into_iter()
            .find(|(_, r)| pt_in_rect(*r, pt.x, pt.y))
            .map(|(a, _)| a)
    }

    fn can_switch(&self) -> bool {
        self.result.is_some() && !matches!(&*self.request, Request::Extract(_))
    }

    fn retranslate(
        &mut self,
        target: SelectOption,
        active: Option<&ToolConfig>,
    ) -> Result<Option<HWND>, String> {
        if !self.can_switch() || target == self.target {
            return Ok(None);
        }
        if active != Some(&self.config) {
            return Err("AI 设置已更改，请重新发起翻译".into());
        }
        self.receiver = start(self.hwnd, &self.request, self.config.clone(), target)?;
        self.target = target;
        self.result = None;
        self.copied = false;
        self.hover = None;
        Ok(Some(self.edit))
    }

    fn paint(&self, target: HDC) {
        let layout = self.layout();
        let area = layout.area;
        let Some(buffer) = DoubleBuffer::new(target, area.right, area.bottom) else {
            return;
        };
        let dc = buffer.hdc;
        let s = |n| scale(n, self.dpi);
        fill_rect(dc, area, BG_SURFACE);
        let heading = |r: RECT, label: &str, color| {
            draw_text(
                dc,
                label,
                RECT {
                    top: s(3),
                    bottom: s(39),
                    ..r
                },
                self.fonts.body_bold,
                color,
                DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        };
        if self.compare {
            let r = layout.source;
            draw_line(
                dc,
                area.right / 2,
                0,
                area.right / 2,
                area.bottom - s(56),
                BORDER_LIGHT,
            );
            if let Some(image) = self.request.image() {
                let label = if matches!(&*self.request, Request::TranslateImage(_)) {
                    "原图  ·  自动检测"
                } else {
                    "原图"
                };
                heading(
                    r,
                    &format!("{label}   {} × {}", image.width, image.height),
                    TEXT_PRIMARY,
                );
                fill_round_rect(dc, r, s(6), BG_HOVER, Some(BORDER_LIGHT));
                self.preview.paint(dc, image, r);
                draw_text(
                    dc,
                    "滚轮缩放   ·   拖动平移   ·   双击还原",
                    RECT {
                        top: r.bottom,
                        bottom: r.bottom + s(27),
                        ..r
                    },
                    self.fonts.caption,
                    TEXT_SECONDARY,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            } else {
                heading(r, "原文  ·  自动检测", TEXT_PRIMARY);
            }
        }
        let (label, color) = match &self.result {
            None => ("处理中…", TEXT_SECONDARY),
            Some(Err(_)) => ("请求未完成", TEXT_DANGER),
            Some(Ok(_)) if matches!(&*self.request, Request::Extract(_)) => {
                ("识别结果", TEXT_PRIMARY)
            }
            _ => ("译文", TEXT_PRIMARY),
        };
        let mut header = layout.output;
        if self.can_switch() {
            header.right = layout.language.left - s(6);
            config_window::draw_select(
                dc,
                layout.language,
                self.target.label,
                self.hover == Some(Action::Language),
                self.dpi,
                &self.fonts,
            );
        }
        heading(header, label, color);
        draw_buttons(
            dc,
            &layout,
            self.dpi,
            &self.fonts,
            self.compare,
            self.copied,
            self.hover,
        );
        buffer.present(target);
    }
}

struct Layout {
    area: RECT,
    source: RECT,
    output: RECT,
    language: RECT,
    buttons: Vec<(Action, RECT)>,
}

impl Layout {
    fn new(area: RECT, dpi: u32, compare: bool, ready: bool) -> Self {
        let s = |n| scale(n, dpi);
        let output = RECT {
            left: if compare {
                area.right / 2 + s(16)
            } else {
                s(16)
            },
            top: s(42),
            right: area.right - s(16),
            bottom: area.bottom - s(70),
        };
        let source = RECT {
            left: s(16),
            right: area.right / 2 - s(16),
            bottom: area.bottom - s(84),
            ..output
        };
        let language = RECT {
            left: output.right - s(114),
            right: output.right,
            top: s(7),
            bottom: s(35),
        };
        let button = |left, right| RECT {
            left,
            right,
            top: area.bottom - s(44),
            bottom: area.bottom - s(12),
        };
        let mut buttons = vec![
            (Action::Settings, button(s(10), s(81))),
            (Action::Compare, button(s(86), s(168))),
        ];
        let right = area.right - s(14);
        if ready {
            buttons.push((Action::CopyClose, button(right - s(116), right)));
            buttons.push((Action::Copy, button(right - s(194), right - s(124))));
        }
        let end = if ready { right - s(202) } else { right };
        buttons.push((Action::Close, button(end - s(66), end)));
        Self {
            area,
            source,
            output,
            language,
            buttons,
        }
    }
}

fn draw_buttons(
    dc: HDC,
    layout: &Layout,
    dpi: u32,
    fonts: &FontSet,
    compare: bool,
    copied: bool,
    hover: Option<Action>,
) {
    let y = layout.area.bottom - scale(56, dpi);
    draw_line(dc, 0, y, layout.area.right, y, BORDER_LIGHT);
    for &(action, r) in &layout.buttons {
        let label = match action {
            Action::Language => continue,
            Action::Settings => "AI 设置",
            Action::Compare => {
                if compare {
                    "收起对照"
                } else {
                    "展开对照"
                }
            }
            Action::Close => "关闭",
            Action::Copy => {
                if copied {
                    "已复制"
                } else {
                    "复制"
                }
            }
            Action::CopyClose => "复制并关闭 ↵",
        };
        let primary = action == Action::CopyClose;
        let link = matches!(action, Action::Settings | Action::Compare);
        let active = hover == Some(action);
        if !link || active {
            let bg = if active {
                BG_SELECTED
            } else if primary {
                rgb(231, 241, 255)
            } else {
                BG_WINDOW
            };
            let line = if primary {
                rgb(181, 207, 244)
            } else {
                BORDER_STRONG
            };
            fill_round_rect(dc, r, scale(7, dpi), bg, (!link).then_some(line));
        }
        let color = if primary {
            rgb(25, 75, 148)
        } else if link && !active {
            TEXT_SECONDARY
        } else {
            TEXT_PRIMARY
        };
        draw_text(
            dc,
            label,
            r,
            if primary { fonts.body_bold } else { fonts.body },
            color,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
}

fn line_breaks(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn start(
    hwnd: HWND,
    request: &Arc<Request>,
    config: ToolConfig,
    target: SelectOption,
) -> Result<mpsc::Receiver<Result<String, String>>, String> {
    let (send, receiver) = mpsc::channel();
    let dest = hwnd as isize;
    let source = Arc::downgrade(request);
    thread::Builder::new()
        .name("ai-request".into())
        .spawn(move || {
            let Some(input) = source.upgrade() else {
                return;
            };
            let prepared = input.prepare(&config, target.value);
            drop(input);
            // 面板已关闭时丢弃尚未提交的任务。网络等待期间不保留原图。
            if source.strong_count() == 0 {
                return;
            }
            let result = prepared.and_then(super::Prepared::send);
            if send.send(result).is_ok() {
                unsafe { PostMessageW(dest as HWND, READY, 0, 0) };
            }
        })
        .map_err(|_| "无法启动 AI 请求")?;
    Ok(receiver)
}

pub(super) fn show(title: &str, request: Request, config: ToolConfig) -> Result<(), String> {
    close();
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("PanToolsAIResult"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            to_wide(title).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN | WS_THICKFRAME | WS_MAXIMIZEBOX,
            pt.x,
            pt.y,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            class.hInstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("无法创建 AI 结果窗口".into());
        }
        let dpi = window_dpi(hwnd);
        let s = |n| scale(n, dpi);
        let fonts = FontSet::new(dpi);
        let (mut width, mut height) = if request.image().is_some() {
            (s(900), s(540))
        } else {
            (s(768), s(386))
        };
        let mut monitor: MONITORINFO = mem::zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut monitor) != 0 {
            let r = monitor.rcWork;
            width = width.min(r.right - r.left);
            height = height.min(r.bottom - r.top);
        }
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOACTIVATE,
        );
        position_on_cursor_monitor(hwnd, width, height, 0.26);
        apply_dwm_rounded_corners(hwnd);
        let create = |text: &str| {
            let edit = CreateWindowExW(
                0,
                w!("EDIT"),
                to_wide(text).as_ptr(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_VSCROLL
                    | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32,
                0,
                0,
                1,
                1,
                hwnd,
                ptr::null_mut(),
                class.hInstance,
                ptr::null(),
            );
            if !edit.is_null() {
                SendMessageW(edit, WM_SETFONT, fonts.body as usize, 1);
            }
            edit
        };
        let target = language::target(setting(&config, "language"));
        let edit = if matches!(&request, Request::Extract(_)) {
            create("正在提取文字…")
        } else {
            create(&format!("正在翻译（{}）…", target.label))
        };
        let original = match &request {
            Request::TranslateText(text) => create(&line_breaks(text)),
            _ => ptr::null_mut(),
        };
        if edit.is_null() || (request.image().is_none() && original.is_null()) {
            DestroyWindow(hwnd);
            return Err("无法创建文字视图".into());
        }
        let request = Arc::new(request);
        let receiver = match start(hwnd, &request, config.clone(), target) {
            Ok(receiver) => receiver,
            Err(err) => {
                DestroyWindow(hwnd);
                return Err(err);
            }
        };
        PANEL.replace(Some(Panel {
            hwnd,
            edit,
            original,
            request,
            config,
            target,
            fonts,
            dpi,
            receiver,
            result: None,
            compare: true,
            preview: Preview::default(),
            hover: None,
            pressed: None,
            copied: false,
        }));
        arrange();
        popup::watch(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(edit);
    }
    Ok(())
}

fn arrange() {
    let Some((hwnd, edit, original, compare, layout)) = PANEL.with_borrow(|slot| {
        let p = slot.as_ref()?;
        Some((p.hwnd, p.edit, p.original, p.compare, p.layout()))
    }) else {
        return;
    };
    unsafe {
        let place = |child, r: RECT| {
            SetWindowPos(
                child,
                ptr::null_mut(),
                r.left,
                r.top,
                (r.right - r.left).max(1),
                (r.bottom - r.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        };
        place(edit, layout.output);
        if !original.is_null() {
            if compare {
                place(
                    original,
                    RECT {
                        bottom: layout.output.bottom,
                        ..layout.source
                    },
                );
            }
            ShowWindow(original, if compare { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

fn choose_language() {
    let Some((hwnd, anchor, current, request)) = PANEL.with_borrow(|slot| {
        let p = slot.as_ref()?;
        p.can_switch().then(|| {
            (
                p.hwnd,
                p.layout().language,
                p.target,
                Arc::downgrade(&p.request),
            )
        })
    }) else {
        return;
    };
    select::open(
        hwnd,
        anchor,
        language::TARGETS,
        current.value,
        move |target| {
            // 下拉框打开期间可能切换请求，不能用新面板的原文重译。
            let change = PANEL.with_borrow_mut(|slot| {
                let Some(p) = slot else { return Ok(None) };
                if Arc::as_ptr(&p.request) != request.as_ptr() || p.target != current {
                    return Ok(None);
                }
                p.retranslate(target, app::tool_config("ai").as_ref())
            });
            match change {
                Ok(Some(edit)) => {
                    set_window_text(edit, &format!("正在重新翻译（{}）…", target.label));
                    unsafe {
                        KillTimer(hwnd, COPIED);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                Err(err) => show_info_message(hwnd, "重新翻译", &err),
                Ok(None) => {}
            }
        },
    );
}

fn invoke(action: Action) {
    match action {
        Action::Language => choose_language(),
        Action::Settings => {
            close();
            app::post_action(app::AppAction::OpenToolConfig("ai".into()));
        }
        Action::Close => close(),
        Action::Compare => {
            PANEL.with_borrow_mut(|slot| {
                if let Some(p) = slot {
                    p.compare = !p.compare;
                }
            });
            arrange();
        }
        Action::Copy | Action::CopyClose => {
            let Some((hwnd, text)) = PANEL.with_borrow(|slot| {
                let p = slot.as_ref()?;
                Some((p.hwnd, p.text()?.clone()))
            }) else {
                return;
            };
            match clipboard::copy_text(hwnd, &text) {
                Err(err) => show_info_message(hwnd, "复制失败", &err),
                Ok(()) if action == Action::CopyClose => close(),
                Ok(()) => {
                    PANEL.with_borrow_mut(|slot| {
                        if let Some(p) = slot {
                            p.copied = true;
                        }
                    });
                    unsafe {
                        SetTimer(hwnd, COPIED, 1200, None);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
            }
        }
    }
}

/// 只处理本结果窗及其只读编辑框。选中了原文或译文时交给 EDIT 原生复制。
pub fn handle_key(target: HWND, key: u16) -> bool {
    if !matches!(key, VK_ESCAPE | VK_RETURN | VK_C | VK_A) || target.is_null() {
        return false;
    }
    let Some((edit, original)) = PANEL.with_borrow(|slot| {
        let p = slot.as_ref()?;
        (target == p.hwnd || target == p.edit || target == p.original)
            .then_some((p.edit, p.original))
    }) else {
        return false;
    };
    match key {
        VK_ESCAPE => close(),
        VK_RETURN => invoke(Action::CopyClose),
        _ if unsafe { GetKeyState(VK_CONTROL as i32) } >= 0 => return false,
        VK_A => {
            let control = if target == original { original } else { edit };
            unsafe {
                SetFocus(control);
                SendMessageW(control, EM_SETSEL, 0, -1);
            }
        }
        VK_C => {
            if target == edit || target == original {
                let (mut from, mut to) = (0u32, 0u32);
                unsafe {
                    SendMessageW(
                        target,
                        EM_GETSEL,
                        ptr::from_mut(&mut from) as usize,
                        ptr::from_mut(&mut to) as isize,
                    );
                }
                if from != to {
                    return false;
                }
            }
            invoke(Action::Copy);
        }
        _ => return false,
    }
    true
}

fn pointer(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    let mut pt = POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    };
    if msg == WM_MOUSEWHEEL {
        unsafe {
            ScreenToClient(hwnd, &mut pt);
        }
    }
    let mut capture = false;
    let mut repaint = false;
    let action = PANEL.with_borrow_mut(|slot| {
        let p = slot.as_mut()?;
        let area = p.layout().source;
        let on_image = p.compare && p.request.image().is_some() && pt_in_rect(area, pt.x, pt.y);
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if on_image {
                    if msg == WM_LBUTTONDBLCLK {
                        p.preview = Preview::default();
                        repaint = true;
                    } else {
                        p.preview.drag = Some(pt);
                        capture = true;
                    }
                } else {
                    p.pressed = p.hit(pt);
                    capture = p.pressed.is_some();
                }
            }
            WM_LBUTTONUP => {
                p.preview.drag = None;
                let action = p.pressed.take()?;
                if p.hit(pt) == Some(action) {
                    return Some(action);
                }
            }
            WM_CAPTURECHANGED => {
                p.pressed = None;
                p.preview.drag = None;
            }
            WM_MOUSEWHEEL if on_image => {
                if let Some(img) = p.request.image() {
                    p.preview.wheel(img, area, pt, (wp >> 16) as i16 as i32);
                    repaint = true;
                }
            }
            WM_MOUSEMOVE if p.preview.drag.is_some() => {
                if let Some(img) = p.request.image() {
                    p.preview.pan(img, area, pt);
                    repaint = true;
                }
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                let next = if msg == WM_MOUSEMOVE { p.hit(pt) } else { None };
                if p.hover != next {
                    p.hover = next;
                    repaint = true;
                }
                if next.is_some() || on_image {
                    unsafe {
                        SetCursor(LoadCursorW(
                            ptr::null_mut(),
                            if on_image { IDC_SIZEALL } else { IDC_HAND },
                        ));
                        let mut event = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        TrackMouseEvent(&mut event);
                    }
                }
            }
            _ => {}
        }
        None
    });
    unsafe {
        if capture {
            SetCapture(hwnd);
        }
        if msg == WM_LBUTTONUP && GetCapture() == hwnd {
            ReleaseCapture();
        }
        if repaint {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
    if let Some(action) = action {
        invoke(action);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => close(),
            WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => popup::deactivated(hwnd, lp),
            WM_ERASEBKGND => return 1,
            WM_CTLCOLORSTATIC => {
                SetTextColor(wp as HDC, TEXT_PRIMARY);
                SetBkColor(wp as HDC, BG_SURFACE);
                return GetStockObject(WHITE_BRUSH) as isize;
            }
            WM_GETMINMAXINFO => {
                let min = &mut (*(lp as *mut MINMAXINFO)).ptMinTrackSize;
                let dpi = window_dpi(hwnd);
                min.x = scale(492, dpi);
                min.y = scale(254, dpi);
            }
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            WM_SIZE => arrange(),
            WM_DPICHANGED => {
                let dpi = (wp as u16) as u32;
                let change = PANEL.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    let old = mem::replace(&mut p.fonts, FontSet::new(dpi));
                    p.dpi = dpi;
                    Some((p.edit, p.original, p.fonts.body, old))
                });
                if let Some((edit, original, font, _old)) = change {
                    for child in [edit, original] {
                        if !child.is_null() {
                            SendMessageW(child, WM_SETFONT, font as usize, 1);
                        }
                    }
                    let r = *(lp as *const RECT);
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    arrange();
                }
            }
            READY => {
                let update = PANEL.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    let result = p.receiver.try_recv().ok()?.map(|text| line_breaks(&text));
                    let display = match &result {
                        Ok(s) | Err(s) => s.clone(),
                    };
                    p.result = Some(result);
                    Some((p.edit, display))
                });
                if let Some((edit, display)) = update {
                    set_window_text(edit, &display);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_TIMER if wp == COPIED => {
                KillTimer(hwnd, COPIED);
                PANEL.with_borrow_mut(|slot| {
                    if let Some(p) = slot {
                        p.copied = false;
                    }
                });
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                PANEL.with_borrow(|slot| {
                    if let Some(p) = slot {
                        p.paint(dc);
                    }
                });
                EndPaint(hwnd, &ps);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_CAPTURECHANGED
            | WM_MOUSEWHEEL | WM_MOUSEMOVE | WM_MOUSELEAVE => pointer(hwnd, msg, wp, lp),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot::recognition::Image;

    fn test_panel(request: Arc<Request>, config: ToolConfig) -> Panel {
        Panel {
            hwnd: ptr::null_mut(),
            edit: ptr::null_mut(),
            original: ptr::null_mut(),
            request,
            config,
            target: language::target("en"),
            fonts: FontSet::new(96),
            dpi: 96,
            receiver: mpsc::channel().1,
            result: Some(Ok("previous result".into())),
            compare: false,
            preview: Preview::default(),
            hover: Some(Action::Language),
            pressed: None,
            copied: true,
        }
    }

    #[test]
    fn minimizing_drops_the_image_and_disconnects_late_replies() {
        // 只用隐藏窗口和模拟响应，不打开界面或连接服务商。
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                w!("STATIC"),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                module_handle(),
                ptr::null(),
            );
            assert!(!hwnd.is_null());
            let input = Arc::new(Request::Extract(Image {
                width: 1,
                height: 1,
                pixels: vec![255; 4],
            }));
            let source = Arc::downgrade(&input);
            let (tx, receiver) = mpsc::channel();
            let mut panel = test_panel(input, ToolConfig::default());
            panel.hwnd = hwnd;
            panel.receiver = receiver;
            panel.result = None;
            PANEL.replace(Some(panel));
            proc(hwnd, WM_SIZE, SIZE_MINIMIZED as usize, 0);
            let mut msg = mem::zeroed();
            assert_ne!(
                PeekMessageW(&mut msg, hwnd, WM_CLOSE, WM_CLOSE, PM_REMOVE),
                0
            );
            proc(hwnd, msg.message, msg.wParam, msg.lParam);
            assert_eq!(IsWindow(hwnd), 0);
            assert!(source.upgrade().is_none());
            assert!(tx.send(Ok("late".into())).is_err());
            assert!(PANEL.with_borrow(Option::is_none));
        }
    }

    #[test]
    fn switching_reuses_the_source_and_never_changes_saved_settings() {
        let image = Image {
            width: 1,
            height: 1,
            pixels: vec![0, 0, 0, 255],
        };
        // 无密钥的测试配置使工作线程在本机返回，绝不调用生成接口。
        let mut config = ToolConfig {
            enabled: true,
            ..Default::default()
        };
        config.settings.insert("provider".into(), "openai".into());
        config.settings.insert("language".into(), "en".into());
        for req in [
            Request::TranslateText("Hello こんにちは".into()),
            Request::TranslateImage(image.clone()),
            Request::Extract(image.clone()),
        ] {
            let request = Arc::new(req);
            let mut p = test_panel(Arc::clone(&request), config.clone());
            let next = language::target("fr");
            assert_eq!(p.retranslate(p.target, Some(&config)), Ok(None));
            if matches!(&*request, Request::Extract(_)) {
                assert_eq!(p.retranslate(next, Some(&config)), Ok(None));
                continue;
            }
            assert!(p.retranslate(next, Some(&ToolConfig::default())).is_err());
            assert!(p.text().is_some());
            assert!(p.retranslate(next, Some(&config)).unwrap().is_some());
            assert!(Arc::ptr_eq(&request, &p.request));
            assert_eq!(p.target, next);
            assert_eq!(p.config, config);
            assert!(!p.copied && !p.compare && p.result.is_none());
            assert_eq!(
                p.retranslate(language::target("de"), Some(&config)),
                Ok(None)
            );
            let reply = p
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            assert!(reply.unwrap_err().contains("API Key"));
        }
    }

    #[test]
    fn only_successful_results_offer_copy_and_layout_has_no_overlap() {
        for dpi in [96, 120, 144, 192] {
            for ready in [false, true] {
                let area = RECT {
                    left: 0,
                    top: 0,
                    right: scale(470, dpi),
                    bottom: scale(210, dpi),
                };
                let view = Layout::new(area, dpi, true, ready);
                assert!(view.source.right < view.output.left);
                assert!(view.language.bottom < view.output.top);
                assert!(view.language.left >= view.output.left + scale(76, dpi));
                assert!(view.language.right <= view.output.right);
                for (i, (action, r)) in view.buttons.iter().enumerate() {
                    assert!(r.left >= 0 && r.right <= area.right && r.top > view.output.bottom);
                    for (_, prev) in &view.buttons[..i] {
                        assert!(prev.right <= r.left || prev.left >= r.right);
                    }
                    assert!(ready || !matches!(action, Action::Copy | Action::CopyClose));
                }
                assert_eq!(view.buttons.len(), if ready { 5 } else { 3 });
                assert_eq!(
                    Layout::new(area, dpi, false, ready).output.left,
                    view.source.left
                );
            }
        }
        assert_eq!(line_breaks("一\n二\r\n三"), "一\r\n二\r\n三");
    }

    #[test]
    fn action_labels_are_visible_on_light_buttons() {
        unsafe {
            let screen = GetDC(ptr::null_mut());
            let canvas = DoubleBuffer::new(screen, 750, 300);
            ReleaseDC(ptr::null_mut(), screen);
            let dc = canvas.as_ref().unwrap().hdc;
            SetBkMode(dc, OPAQUE as i32);
            SetBkColor(dc, BG_SURFACE);
            for dpi in [96, 120, 144] {
                let fonts = FontSet::new(dpi);
                let area = RECT {
                    left: 0,
                    top: 0,
                    right: scale(480, dpi),
                    bottom: scale(190, dpi),
                };
                let layout = Layout::new(area, dpi, true, true);
                let buffer = DoubleBuffer::new(dc, area.right, area.bottom).unwrap();
                let width = layout.language.right - layout.language.left - scale(32, dpi);
                for lang in language::TARGETS {
                    assert!(measure_text_width(dc, lang.label, fonts.caption) <= width);
                }
                config_window::draw_select(
                    buffer.hdc,
                    layout.language,
                    "印度尼西亚语",
                    false,
                    dpi,
                    &fonts,
                );
                draw_buttons(buffer.hdc, &layout, dpi, &fonts, true, false, None);
                buffer.present(dc);
                let mut buttons = layout.buttons;
                buttons.push((Action::Language, layout.language));
                for (action, button) in buttons {
                    if matches!(action, Action::Settings | Action::Compare) {
                        continue;
                    }
                    let middle = (button.top + button.bottom) / 2;
                    let fill = GetPixel(dc, button.left + scale(6, dpi), middle);
                    let mut ink = 0;
                    let mut white = 0;
                    for y in button.top + scale(6, dpi)..button.bottom - scale(6, dpi) {
                        for x in button.left + scale(10, dpi)..button.right - scale(10, dpi) {
                            let color = GetPixel(dc, x, y);
                            if color & 255 < 160 {
                                ink += 1;
                            }
                            if color == BG_SURFACE {
                                white += 1;
                            }
                        }
                    }
                    assert!(fill & 255 > 220, "{action:?} @ {dpi} DPI 按钮底色过暗");
                    assert!(ink > 20, "{action:?} @ {dpi} DPI 缺少深色字形");
                    assert!(white < 10, "{action:?} @ {dpi} DPI 出现白色字框");
                }
            }
        }
    }
}
