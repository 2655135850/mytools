use std::borrow::Cow;
use std::path::PathBuf;
use std::{mem, ptr};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, DT_CENTER, DT_SINGLELINE, DT_VCENTER, EndPaint, GetMonitorInfoW,
    InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT,
    ScreenToClient, SetBkMode, TRANSPARENT,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_Z,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

use super::detect::{rect_height, rect_width};
use super::output::{self, Image};
use super::toolbar::{Action, BAR_TEXT, Ink, InkView, fit_image};
use super::{annotation, palette::Palette};
use crate::app::theme::{
    ACCENT, DoubleBuffer, FontSet, draw_text, fill_rect, fill_round_rect, rgb, scale,
};
use crate::app::ui::{
    get_window_text, module_handle, set_window_text, show_info_message, to_wide, window_dpi,
};

const CLASS: &str = "PanToolsPinnedScreenshot";
const EDIT: usize = 1;
const UNDO: usize = 2;
const COPY: usize = 3;
const SAVE: usize = 4;
const CLOSE: usize = 5;
const BOX: usize = 6;
const DONE: usize = 7;
const TEXT: usize = 8;
const ARROW: usize = 9;
const DELETE_MARK: usize = 10;
const CONTROL_MASK: usize = 0x0008;
const ZOOM_TIMER: usize = 1;
const ZOOM_KEY: u32 = rgb(255, 0, 255);

struct Pin {
    image: Image,
    save_dir: Option<PathBuf>,
    ink: Ink,
    drag: Option<POINT>,
    zoom: f64,
    fit_zoom: f64,
    wheel: i32,
    zoom_hint: HWND,
    palette: HWND,
    palette_fonts: Option<FontSet>,
    palette_pressed: Option<Action>,
}

impl Pin {
    fn ink_view(&self, hwnd: HWND) -> InkView {
        let mut rect: RECT = unsafe { mem::zeroed() };
        unsafe {
            GetClientRect(hwnd, &mut rect);
        }
        InkView {
            rect,
            width: self.image.width,
            height: self.image.height,
            dpi: window_dpi(hwnd),
        }
    }

    fn zoom_at(&mut self, bounds: RECT, anchor: POINT, delta: i32) -> Option<RECT> {
        self.wheel += delta;
        let steps = self.wheel / 120;
        self.wheel %= 120;
        if steps == 0 {
            return None;
        }
        let longest = f64::from(self.image.width.max(self.image.height));
        let min = (16.0 / longest).max(0.1).min(self.fit_zoom);
        let max = (30000.0 / longest).min(8.0).max(self.fit_zoom);
        self.zoom = (self.zoom * 1.15_f64.powi(steps)).clamp(min, max);
        let width = (self.image.width as f64 * self.zoom).round().max(1.0) as i32;
        let height = (self.image.height as f64 * self.zoom).round().max(1.0) as i32;
        // 由鼠标在旧窗口中的相对位置反推新窗口原点，负坐标屏幕也保持指向同一像素。
        let origin = |cursor: i32, start: i32, end: i32, size: i32| {
            cursor
                - (f64::from(cursor - start) * f64::from(size) / f64::from((end - start).max(1)))
                    .round() as i32
        };
        let left = origin(anchor.x, bounds.left, bounds.right, width);
        let top = origin(anchor.y, bounds.top, bounds.bottom, height);
        Some(RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        })
    }

    fn rendered(&self) -> Cow<'_, Image> {
        if !self.ink.marked() {
            return Cow::Borrowed(&self.image);
        }
        let mut image = self.image.clone();
        self.ink.apply(&mut image);
        Cow::Owned(image)
    }

    fn zoom_label(&self, preview: RECT) -> String {
        // 按实际显示的长边计算，适应屏幕的长图也以原图像素为 100%。
        let displayed = rect_width(preview).max(rect_height(preview));
        let percent =
            100.0 * f64::from(displayed) / f64::from(self.image.width.max(self.image.height));
        if percent < 0.01 {
            "<0.01%".into()
        } else if percent < 1.0 {
            format!("{percent:.2}%")
        } else if percent < 10.0 {
            format!("{percent:.1}%")
        } else {
            format!("{}%", percent.round() as u32)
        }
    }
}

fn zoom_hint_rect(cursor: POINT, area: RECT, dpi: u32) -> RECT {
    let (width, height, gap) = (scale(68, dpi), scale(28, dpi), scale(16, dpi));
    let left = (cursor.x - width / 2).clamp(area.left, (area.right - width).max(area.left));
    let above = cursor.y - height - gap;
    let top = if above >= area.top {
        above
    } else {
        cursor.y + gap * 2
    }
    .clamp(area.top, (area.bottom - height).max(area.top));
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

// 独立的鼠标穿透窗口让极小的贴图也能显示完整比例，随所属贴图关闭而销毁。
unsafe fn show_zoom_hint(owner: HWND, mut hint: HWND, cursor: POINT, label: &str) -> HWND {
    unsafe {
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return hint;
        }
        let (mut dpi, mut y_dpi) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y_dpi) < 0 || dpi == 0 {
            dpi = window_dpi(owner);
        }
        let r = zoom_hint_rect(cursor, info.rcWork, dpi);
        if hint.is_null() {
            let mut wc: WNDCLASSW = mem::zeroed();
            wc.hInstance = module_handle();
            wc.lpszClassName = w!("PanToolsPinZoom");
            wc.lpfnWndProc = Some(zoom_hint_proc);
            RegisterClassW(&wc);
            hint = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                wc.lpszClassName,
                ptr::null(),
                WS_POPUP,
                r.left,
                r.top,
                rect_width(r),
                rect_height(r),
                owner,
                ptr::null_mut(),
                wc.hInstance,
                ptr::null(),
            );
            if hint.is_null() {
                return hint;
            }
            if SetLayeredWindowAttributes(hint, ZOOM_KEY, 236, LWA_COLORKEY | LWA_ALPHA) == 0 {
                DestroyWindow(hint);
                return ptr::null_mut();
            }
        }
        // 同一贴图的连续滚动复用提示，并从最后一格重新计时。
        if SetTimer(owner, ZOOM_TIMER, 1000, None) == 0 {
            DestroyWindow(hint);
            return ptr::null_mut();
        }
        set_window_text(hint, label);
        let visibility = if IsWindowVisible(owner) != 0 {
            SWP_SHOWWINDOW
        } else {
            SWP_HIDEWINDOW
        };
        SetWindowPos(
            hint,
            HWND_TOPMOST,
            r.left,
            r.top,
            rect_width(r),
            rect_height(r),
            SWP_NOACTIVATE | SWP_NOOWNERZORDER | visibility,
        );
        InvalidateRect(hint, ptr::null(), 0);
        hint
    }
}

unsafe extern "system" fn zoom_hint_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if msg != WM_PAINT {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        let mut ps: PAINTSTRUCT = mem::zeroed();
        let target = BeginPaint(hwnd, &mut ps);
        let mut r = mem::zeroed();
        GetClientRect(hwnd, &mut r);
        let dpi = window_dpi(hwnd);
        let buffer = DoubleBuffer::new(target, r.right, r.bottom);
        let dc = buffer.as_ref().map_or(target, |b| b.hdc);
        SetBkMode(dc, TRANSPARENT as i32);
        fill_rect(dc, r, ZOOM_KEY);
        fill_round_rect(dc, r, scale(7, dpi), ACCENT, Some(rgb(86, 89, 93)));
        draw_text(
            dc,
            &get_window_text(hwnd),
            r,
            FontSet::new(dpi).body_bold,
            BAR_TEXT,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        if let Some(buffer) = buffer {
            buffer.present(target);
        }
        EndPaint(hwnd, &ps);
        0
    }
}

/// 在选区附近显示独立置顶的贴图。超出当前显示器时只缩放预览，导出始终保留原始尺寸。
pub fn show(
    image: Image,
    x: i32,
    y: i32,
    save_dir: Option<PathBuf>,
    ink: Ink,
) -> Result<(), String> {
    image.validate()?;
    let class = to_wide(CLASS);
    let name = to_wide("PanTools 贴图");
    unsafe {
        let instance = module_handle();
        let mut wc: WNDCLASSW = mem::zeroed();
        wc.style = CS_DBLCLKS;
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_SIZEALL);
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);

        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let (mut width, mut height) = (image.width, image.height);
        let (mut left, mut top) = (x, y);
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let work = info.rcWork;
            let preview = fit_image(work, width, height);
            width = preview.right - preview.left;
            height = preview.bottom - preview.top;
            left = x.clamp(work.left, (work.right - width).max(work.left));
            top = y.clamp(work.top, (work.bottom - height).max(work.top));
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            name.as_ptr(),
            WS_POPUP,
            left,
            top,
            width,
            height,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!("创建贴图失败：{}", std::io::Error::last_os_error()));
        }
        // HWND 创建成功后再转移图像所有权。WM_NCDESTROY 唯一负责回收它。
        let fit_zoom = f64::from(width.max(height)) / f64::from(image.width.max(image.height));
        let state = Box::new(Pin {
            zoom: fit_zoom,
            fit_zoom,
            wheel: 0,
            zoom_hint: ptr::null_mut(),
            palette: ptr::null_mut(),
            palette_fonts: None,
            palette_pressed: None,
            drag: None,
            image,
            save_dir,
            ink,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
    Ok(())
}

unsafe fn popup(hwnd: HWND, tool: Option<Action>, can_undo: bool, marked: bool) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (id, label, action) in [
            (EDIT, "编辑 · 自由涂鸦", Action::Pen),
            (BOX, "编辑 · 矩形", Action::Box),
            (ARROW, "编辑 · 箭头", Action::Arrow),
            (TEXT, "编辑 · 文字", Action::Text),
            (DELETE_MARK, "删除标注", Action::Delete),
        ] {
            let mut style = MF_STRING;
            if tool == Some(action) {
                style |= MF_CHECKED;
            }
            if action == Action::Delete && !marked {
                style |= MF_GRAYED;
            }
            AppendMenuW(menu, style, id, to_wide(label).as_ptr());
        }
        if tool.is_some() {
            AppendMenuW(
                menu,
                MF_STRING,
                DONE,
                to_wide("完成编辑，恢复拖动").as_ptr(),
            );
        }
        let undo_style = if can_undo {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        AppendMenuW(
            menu,
            undo_style,
            UNDO,
            to_wide("撤销上一步\tCtrl+Z").as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(menu, MF_STRING, COPY, to_wide("复制图片").as_ptr());
        AppendMenuW(menu, MF_STRING, SAVE, to_wide("保存到文件夹").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(
            menu,
            MF_STRING | MF_GRAYED,
            0,
            to_wide("缩放\tCtrl + 滚轮").as_ptr(),
        );
        AppendMenuW(menu, MF_STRING, CLOSE, to_wide("关闭贴图\t双击").as_ptr());
        let mut pt: POINT = mem::zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, ptr::null());
        DestroyMenu(menu);
    }
}

// 贴图可能比工具栏小，样式面板使用所属弹窗，不占用图像像素。
unsafe fn refresh_palette(owner: HWND, pin: *mut Pin) {
    unsafe {
        let Some(tool) = (*pin).ink.tool.filter(|&tool| tool != Action::Delete) else {
            let h = mem::take(&mut (*pin).palette);
            if !h.is_null() {
                DestroyWindow(h);
            }
            (*pin).palette_fonts = None;
            return;
        };
        let dpi = window_dpi(owner);
        let mut rect = mem::zeroed();
        GetWindowRect(owner, &mut rect);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(
            MonitorFromPoint(
                POINT {
                    x: rect.left,
                    y: rect.top,
                },
                MONITOR_DEFAULTTONEAREST,
            ),
            &mut info,
        ) == 0
        {
            return;
        }
        let work = info.rcWork;
        let editing = (*pin).ink.editing();
        let width = Palette::width(dpi, rect_width(work));
        let height = Palette::height(dpi, editing);
        let gap = scale(6, dpi);
        let x = rect.left.clamp(work.left, work.right - width);
        let y = if rect.bottom + gap + height <= work.bottom {
            rect.bottom + gap
        } else if rect.top - gap - height >= work.top {
            rect.top - gap - height
        } else {
            (work.bottom - height - gap).max(work.top)
        };
        if (*pin).palette.is_null() {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(palette_proc),
                hInstance: module_handle(),
                hCursor: LoadCursorW(ptr::null_mut(), IDC_HAND),
                lpszClassName: w!("PanTools.PinPalette"),
                ..mem::zeroed()
            };
            RegisterClassW(&wc);
            let h = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                wc.lpszClassName,
                ptr::null(),
                WS_POPUP | WS_CLIPCHILDREN,
                x,
                y,
                width,
                height,
                owner,
                ptr::null_mut(),
                wc.hInstance,
                ptr::null(),
            );
            if h.is_null() {
                (*pin).ink.finish_text(false);
                (*pin).ink.set_tool(None);
                return;
            }
            (*pin).palette = h;
            (*pin).palette_fonts = Some(FontSet::new(dpi));
            crate::app::ui::apply_dwm_rounded_corners(h);
        }
        let h = (*pin).palette;
        let flags = if IsWindowVisible(owner) != 0 {
            SWP_SHOWWINDOW
        } else {
            0
        };
        SetWindowPos(h, HWND_TOPMOST, x, y, width, height, flags | SWP_NOACTIVATE);
        let input = GetDlgItem(h, annotation::INPUT);
        if editing && input.is_null() {
            let bar = Palette::new(
                RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                dpi,
                tool,
                true,
                (*pin).ink.style(),
            );
            let initial = (*pin).ink.text().to_owned();
            let font = (*pin).palette_fonts.as_ref().unwrap().body;
            if !annotation::show_input(h, bar.input.unwrap(), font, &initial) {
                (*pin).ink.finish_text(false);
                refresh_palette(owner, pin);
                return;
            }
        } else if !editing && !input.is_null() {
            DestroyWindow(input);
            SetFocus(owner);
        }
        InvalidateRect(h, ptr::null(), 0);
    }
}

unsafe extern "system" fn palette_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let owner = GetWindow(h, GW_OWNER);
        let pin = GetWindowLongPtrW(owner, GWLP_USERDATA) as *mut Pin;
        if pin.is_null() || (*pin).palette != h {
            return DefWindowProcW(h, msg, w, l);
        }
        let dpi = window_dpi(owner);
        let bar = || {
            let mut bounds = mem::zeroed();
            GetClientRect(h, &mut bounds);
            Palette::new(
                bounds,
                dpi,
                (*pin).ink.tool.unwrap_or(Action::Pen),
                (*pin).ink.editing(),
                (*pin).ink.style(),
            )
        };
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(h, &mut ps);
                let palette = bar();
                let b =
                    DoubleBuffer::new(dc, rect_width(palette.bounds), rect_height(palette.bounds));
                let canvas = b.as_ref().map_or(dc, |v| v.hdc);
                SetBkMode(canvas, TRANSPARENT as i32);
                palette.paint(
                    canvas,
                    (*pin).palette_fonts.as_ref().unwrap(),
                    dpi,
                    (*pin).ink.style(),
                );
                if let Some(b) = b {
                    b.present(dc);
                }
                EndPaint(h, &ps);
            }
            WM_CTLCOLOREDIT => return annotation::input_colors(w as _),
            WM_COMMAND
                if w & 0xffff == annotation::INPUT as usize && w >> 16 == EN_CHANGE as usize =>
            {
                let text = get_window_text(l as HWND);
                let view = (*pin).ink_view(owner);
                (*pin).ink.update_text(&text, view);
                InvalidateRect(owner, ptr::null(), 0);
            }
            annotation::FINISH if GetDlgItem(h, annotation::INPUT) == l as HWND => {
                (*pin).ink.finish_text(w != VK_ESCAPE as usize);
                refresh_palette(owner, pin);
                InvalidateRect(owner, ptr::null(), 0);
                if w == 0x53 {
                    SendMessageW(owner, WM_COMMAND, SAVE, 0);
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let pt = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                let hit = bar().hit(pt);
                if msg == WM_LBUTTONDOWN {
                    (*pin).palette_pressed = hit;
                    SetCapture(h);
                    return 0;
                }
                let pressed = (*pin).palette_pressed.take();
                ReleaseCapture();
                let Some(action) = hit.filter(|_| hit == pressed) else {
                    return 0;
                };
                if action.is_style() {
                    let style = (*pin).ink.style();
                    let next = style.change(h, action, dpi);
                    if IsWindow(h) == 0 || GetWindowLongPtrW(owner, GWLP_USERDATA) != pin as isize {
                        return 0;
                    }
                    if let Some(next) = next {
                        let view = (*pin).ink_view(owner);
                        (*pin).ink.apply_style(next, view);
                    }
                    let input = GetDlgItem(h, annotation::INPUT);
                    if !input.is_null() {
                        SetFocus(input);
                    }
                } else {
                    (*pin).ink.finish_text(action == Action::Confirm);
                    refresh_palette(owner, pin);
                }
                InvalidateRect(h, ptr::null(), 0);
                InvalidateRect(owner, ptr::null(), 0);
            }
            WM_CAPTURECHANGED => (*pin).palette_pressed = None,
            WM_KEYDOWN => return SendMessageW(owner, msg, w, l),
            WM_CLOSE => return SendMessageW(owner, WM_COMMAND, DONE, 0),
            _ => return DefWindowProcW(h, msg, w, l),
        }
        0
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Pin;
        if state.is_null() {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let pin = &*state;
                let view = pin.ink_view(hwnd);
                pin.image.paint(dc, 0, 0, view.rect.right, view.rect.bottom);
                pin.ink.paint(dc, view);
                EndPaint(hwnd, &ps);
            }
            WM_ERASEBKGND => return 1,
            WM_SETCURSOR => {
                let cursor = if (*state).ink.tool.is_some() {
                    let mut pt: POINT = mem::zeroed();
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                    (*state).ink.cursor(pt, (*state).ink_view(hwnd))
                } else {
                    IDC_SIZEALL
                };
                SetCursor(LoadCursorW(ptr::null_mut(), cursor));
                return 1;
            }
            WM_MOUSEWHEEL if w & CONTROL_MASK != 0 => {
                if (*state).drag.is_some() || (*state).ink.drawing() || (*state).ink.editing() {
                    return 0;
                }
                let cursor = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                let mut bounds: RECT = mem::zeroed();
                if GetWindowRect(hwnd, &mut bounds) != 0
                    && super::detect::contains_point(bounds, cursor.x, cursor.y)
                    && let Some(r) = (*state).zoom_at(bounds, cursor, (w >> 16) as i16 as i32)
                    && SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        r.left,
                        r.top,
                        rect_width(r),
                        rect_height(r),
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    ) != 0
                {
                    InvalidateRect(hwnd, ptr::null(), 0);
                    if (*state).ink.tool.is_some() {
                        refresh_palette(hwnd, state);
                    }
                    let label = (*state).zoom_label((*state).ink_view(hwnd).rect);
                    (*state).zoom_hint = show_zoom_hint(hwnd, (*state).zoom_hint, cursor, &label);
                }
            }
            WM_TIMER if w == ZOOM_TIMER => {
                KillTimer(hwnd, ZOOM_TIMER);
                let hint = mem::take(&mut (*state).zoom_hint);
                if !hint.is_null() {
                    DestroyWindow(hint);
                }
            }
            WM_LBUTTONDBLCLK if (*state).ink.tool.is_none() => {
                DestroyWindow(hwnd);
            }
            // 双击时第一击已完成删除，避免再删掉原位置下层的标注。
            WM_LBUTTONDBLCLK if (*state).ink.tool == Some(Action::Delete) => {}
            WM_LBUTTONDOWN if (*state).ink.tool.is_none() => {
                (*state).drag = Some(POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                });
                SetCapture(hwnd);
            }
            WM_MOUSEMOVE | WM_LBUTTONUP if (*state).drag.is_some() => {
                let start = (*state).drag.unwrap();
                let mut pt = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                if ClientToScreen(hwnd, &mut pt) != 0 {
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        pt.x - start.x,
                        pt.y - start.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if msg == WM_LBUTTONUP {
                    (*state).drag = None;
                    ReleaseCapture();
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_LBUTTONUP
                if (*state).ink.tool.is_some() =>
            {
                let begin = matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK);
                if !begin && !(*state).ink.drawing() {
                    return 0;
                }
                let view = (*state).ink_view(hwnd);
                let cursor = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                if begin {
                    if (*state).ink.editing() {
                        (*state).ink.finish_text(true);
                        refresh_palette(hwnd, state);
                    } else if (*state)
                        .ink
                        .start_text(cursor, view, msg == WM_LBUTTONDBLCLK)
                    {
                        refresh_palette(hwnd, state);
                    } else if (*state).ink.begin(cursor, view) {
                        SetCapture(hwnd);
                    }
                } else {
                    (*state).ink.extend(cursor, view);
                }
                if msg == WM_LBUTTONUP {
                    (*state).ink.finish();
                    refresh_palette(hwnd, state);
                    ReleaseCapture();
                }
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            WM_CAPTURECHANGED => {
                (*state).drag = None;
                if (*state).ink.drawing() {
                    (*state).ink.cancel_drag();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_CONTEXTMENU => {
                if (*state).ink.editing() {
                    (*state).ink.finish_text(false);
                    refresh_palette(hwnd, state);
                    InvalidateRect(hwnd, ptr::null(), 0);
                } else {
                    popup(
                        hwnd,
                        (*state).ink.tool,
                        (*state).ink.can_undo(),
                        (*state).ink.marked(),
                    );
                }
            }
            WM_COMMAND => match w & 0xffff {
                EDIT | BOX | ARROW | TEXT | DELETE_MARK | DONE => {
                    (*state).ink.finish_text(true);
                    let tool = match w & 0xffff {
                        EDIT => Some(Action::Pen),
                        BOX => Some(Action::Box),
                        ARROW => Some(Action::Arrow),
                        TEXT => Some(Action::Text),
                        DELETE_MARK => Some(Action::Delete),
                        _ => None,
                    };
                    (*state).ink.set_tool(tool);
                    refresh_palette(hwnd, state);
                    if IsWindowVisible(hwnd) != 0 {
                        SetFocus(hwnd);
                    }
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                UNDO => {
                    (*state).ink.undo();
                    refresh_palette(hwnd, state);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                COPY | SAVE => {
                    let result = {
                        let image = (*state).rendered();
                        if w & 0xffff == COPY {
                            output::copy(hwnd, &image)
                        } else {
                            output::save_to_folder(&image, (*state).save_dir.as_deref()).map(|_| ())
                        }
                    };
                    if let Err(message) = result {
                        show_info_message(hwnd, "贴图", &message);
                    }
                }
                CLOSE => {
                    DestroyWindow(hwnd);
                }
                _ => {}
            },
            WM_KEYDOWN if w == VK_DELETE as usize => {
                if (*state).ink.tool.is_some() && (*state).ink.delete_selected() {
                    refresh_palette(hwnd, state);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_KEYDOWN if w == VK_Z as usize && GetKeyState(VK_CONTROL as i32) < 0 => {
                if !(*state).ink.drawing() {
                    (*state).ink.undo();
                    refresh_palette(hwnd, state);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_KEYDOWN if w == VK_ESCAPE as usize => {
                if (*state).ink.editing() {
                    (*state).ink.finish_text(false);
                    refresh_palette(hwnd, state);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                if (*state).ink.tool.is_some() {
                    let drawing = (*state).ink.drawing();
                    (*state).ink.set_tool(None);
                    refresh_palette(hwnd, state);
                    if drawing {
                        ReleaseCapture();
                    }
                    InvalidateRect(hwnd, ptr::null(), 0);
                } else {
                    DestroyWindow(hwnd);
                }
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state));
                return DefWindowProcW(hwnd, msg, w, l);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_pin(width: i32, height: i32) -> Pin {
        Pin {
            image: Image {
                width,
                height,
                pixels: vec![0; (width * height * 4) as usize],
            },
            save_dir: None,
            ink: Ink::default(),
            drag: None,
            zoom: 1.0,
            fit_zoom: 1.0,
            wheel: 0,
            zoom_hint: ptr::null_mut(),
            palette: ptr::null_mut(),
            palette_fonts: None,
            palette_pressed: None,
        }
    }

    fn hidden_pin() -> (HWND, *mut Pin) {
        unsafe {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                lpszClassName: w!("PanTools.PinStyleTest"),
                hInstance: module_handle(),
                ..mem::zeroed()
            };
            RegisterClassW(&wc);
            let owner = CreateWindowExW(
                WS_EX_NOACTIVATE,
                wc.lpszClassName,
                ptr::null(),
                WS_POPUP,
                0,
                0,
                240,
                120,
                ptr::null_mut(),
                ptr::null_mut(),
                wc.hInstance,
                ptr::null(),
            );
            assert!(!owner.is_null());
            let pin = Box::into_raw(Box::new(test_pin(240, 120)));
            SetWindowLongPtrW(owner, GWLP_USERDATA, pin as isize);
            (owner, pin)
        }
    }

    #[test]
    fn hidden_pin_edits_text_and_shapes_with_shared_palette() {
        unsafe {
            let (owner, pin) = hidden_pin();
            SendMessageW(owner, WM_COMMAND, TEXT, 0);
            let bar = (*pin).palette;
            assert!(!bar.is_null() && IsWindowVisible(bar) == 0);
            SendMessageW(owner, WM_LBUTTONDOWN, 0, (12 << 16) | 16);
            let edit = GetDlgItem(bar, annotation::INPUT);
            assert!(!edit.is_null());
            set_window_text(edit, "贴图文字");
            let click = |action| {
                let mut rect = mem::zeroed();
                GetClientRect(bar, &mut rect);
                let palette = Palette::new(
                    rect,
                    window_dpi(owner),
                    (*pin).ink.tool.unwrap(),
                    (*pin).ink.editing(),
                    (*pin).ink.style(),
                );
                let r = palette
                    .options
                    .iter()
                    .find(|(a, _)| *a == action)
                    .unwrap()
                    .1;
                let pos = (((r.top + r.bottom) / 2) << 16) | ((r.left + r.right) / 2);
                SendMessageW(bar, WM_LBUTTONDOWN, 0, pos as isize);
                SendMessageW(bar, WM_LBUTTONUP, 0, pos as isize);
            };
            click(Action::Bold);
            click(Action::Underline);
            click(Action::Color(rgb(66, 118, 255)));
            click(Action::Confirm);
            assert!(GetDlgItem(bar, annotation::INPUT).is_null());
            assert!(
                (*pin)
                    .rendered()
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .contains(&[255, 118, 66, 255])
            );
            SendMessageW(owner, WM_COMMAND, BOX, 0);
            click(Action::Fill(true));
            SendMessageW(owner, WM_LBUTTONDOWN, 0, (65 << 16) | 30);
            SendMessageW(owner, WM_LBUTTONUP, 0, (94 << 16) | 120);
            assert_eq!(
                (*pin).rendered().pixels.as_chunks::<4>().0[80 * 240 + 75],
                [48, 65, 230, 255]
            );
            SendMessageW(owner, WM_COMMAND, EDIT, 0);
            click(Action::Width(12));
            assert_eq!((*pin).ink.style().width, 12);
            SendMessageW(owner, WM_COMMAND, ARROW, 0);
            click(Action::Width(5));
            assert_eq!((*pin).ink.style().width, 5);
            SendMessageW(owner, WM_COMMAND, DONE, 0);
            assert_eq!(IsWindow(bar), 0);
            DestroyWindow(owner);
        }
    }

    #[test]
    fn pin_deletes_selected_arrow_and_picks_one_mark_at_a_time_after_zoom() {
        unsafe {
            let (owner, pin) = hidden_pin();
            SendMessageW(owner, WM_COMMAND, EDIT, 0);
            SendMessageW(owner, WM_LBUTTONDOWN, 0, (10 << 16) | 100);
            SendMessageW(owner, WM_LBUTTONUP, 0, (110 << 16) | 100);
            let pen = (*pin).rendered().into_owned();
            SendMessageW(owner, WM_COMMAND, ARROW, 0);
            SendMessageW(owner, WM_LBUTTONDOWN, 0, (60 << 16) | 20);
            SendMessageW(owner, WM_LBUTTONUP, 0, (60 << 16) | 220);
            let both = (*pin).rendered().into_owned();
            assert!(both.pixels != pen.pixels);
            SendMessageW((*pin).palette, WM_KEYDOWN, VK_DELETE as usize, 0);
            assert!((*pin).rendered().pixels == pen.pixels);
            SendMessageW(owner, WM_COMMAND, UNDO, 0);
            assert!((*pin).rendered().pixels == both.pixels);

            SendMessageW(owner, WM_COMMAND, DELETE_MARK, 0);
            assert!((*pin).palette.is_null());
            SetWindowPos(
                owner,
                ptr::null_mut(),
                0,
                0,
                120,
                60,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let crossing = (30 << 16) | 50;
            for msg in [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK, WM_LBUTTONUP] {
                SendMessageW(owner, msg, 0, crossing);
            }
            assert!((*pin).rendered().pixels == pen.pixels);
            SendMessageW(owner, WM_LBUTTONDOWN, 0, (10 << 16) | 50);
            SendMessageW(owner, WM_LBUTTONUP, 0, (10 << 16) | 50);
            assert!(!(*pin).ink.marked() && (*pin).ink.can_undo());
            SendMessageW(owner, WM_COMMAND, UNDO, 0);
            assert!((*pin).rendered().pixels == pen.pixels);
            SendMessageW(owner, WM_KEYDOWN, VK_ESCAPE as usize, 0);
            assert!((*pin).ink.tool.is_none());
            DestroyWindow(owner);
        }
    }

    #[test]
    fn fractional_wheel_zoom_preserves_anchor_and_original_image() {
        let mut pin = test_pin(200, 100);
        let bounds = RECT {
            left: -640,
            top: 30,
            right: -440,
            bottom: 130,
        };
        let anchor = POINT { x: -600, y: 50 };
        assert!(pin.zoom_at(bounds, anchor, 60).is_none());
        let larger = pin.zoom_at(bounds, anchor, 60).unwrap();
        assert_eq!(pin.zoom_label(larger), "115%");
        assert_eq!(
            (larger.left, larger.top, larger.right, larger.bottom),
            (-646, 27, -416, 142)
        );
        assert!(super::super::detect::rect_eq(
            pin.zoom_at(larger, anchor, -120).unwrap(),
            bounds
        ));
        assert_eq!(pin.zoom_label(bounds), "100%");
        assert_eq!((pin.rendered().width, pin.rendered().height), (200, 100));
    }

    #[test]
    fn zoom_uses_displayed_pixels_even_for_fitted_and_tiny_pins() {
        let preview = |width, height| RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let tall = test_pin(1, 100_000);
        assert_eq!(tall.zoom_label(preview(1, 500)), "0.50%");
        assert_eq!(tall.zoom_label(preview(1, 1280)), "1.3%");
        assert_eq!(tall.zoom_label(preview(1, 8)), "<0.01%");
        let mut tiny = test_pin(3, 2);
        let larger = tiny
            .zoom_at(preview(3, 2), POINT { x: 1, y: 1 }, 120)
            .unwrap();
        assert_eq!(tiny.zoom_label(larger), "100%");
        assert_eq!(tiny.zoom_label(preview(24, 16)), "800%");
    }

    #[test]
    fn zoom_hint_stays_visible_and_clear_of_the_cursor_at_monitor_edges() {
        let area = RECT {
            left: -1600,
            top: -200,
            right: 0,
            bottom: 680,
        };
        for dpi in [96, 120, 144, 192] {
            for x in [area.left, -700, area.right - 1] {
                for y in [area.top, 200, area.bottom - 1] {
                    let r = zoom_hint_rect(POINT { x, y }, area, dpi);
                    assert!(area.left <= r.left && r.right <= area.right);
                    assert!(area.top <= r.top && r.bottom <= area.bottom);
                    assert!(r.bottom < y || y < r.top);
                    assert_eq!(rect_width(r), scale(68, dpi));
                    assert_eq!(rect_height(r), scale(28, dpi));
                }
            }
        }
    }

    #[test]
    fn zoom_hints_refresh_and_expire_independently() {
        // 在隐藏贴图上直接回放滚轮和到时消息，不操作桌面或等待真实时间。
        unsafe {
            let owner = || {
                let hwnd = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    ptr::null(),
                    WS_POPUP,
                    0,
                    0,
                    200,
                    100,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    module_handle(),
                    ptr::null(),
                );
                assert!(!hwnd.is_null());
                hwnd
            };
            let zoom = |hwnd| {
                window_proc(
                    hwnd,
                    WM_MOUSEWHEEL,
                    (120 << 16) | CONTROL_MASK,
                    (50 << 16) | 50,
                );
            };
            let (a, b) = (owner(), owner());
            let (mut first, mut second) = (test_pin(200, 100), test_pin(200, 100));
            SetWindowLongPtrW(a, GWLP_USERDATA, (&raw mut first) as isize);
            SetWindowLongPtrW(b, GWLP_USERDATA, (&raw mut second) as isize);
            zoom(a);
            let hint = first.zoom_hint;
            assert_eq!(get_window_text(hint), "115%");
            zoom(b);
            zoom(a);
            assert_eq!(first.zoom_hint, hint);
            assert_eq!(get_window_text(hint), "132%");
            assert_eq!(get_window_text(second.zoom_hint), "115%");
            assert_eq!(IsWindowVisible(hint), 0);
            assert!(matches!(first.rendered(), Cow::Borrowed(_)));
            window_proc(a, WM_TIMER, ZOOM_TIMER, 0);
            assert!(first.zoom_hint.is_null() && IsWindow(hint) == 0);
            assert_ne!(IsWindow(second.zoom_hint), 0);
            DestroyWindow(a);
            DestroyWindow(b);
            assert_eq!(IsWindow(second.zoom_hint), 0);
        }
    }
}
