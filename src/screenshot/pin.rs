use std::borrow::Cow;
use std::path::PathBuf;
use std::{mem, ptr};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, EndPaint, GetMonitorInfoW, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, ScreenToClient,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_ESCAPE, VK_Z,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::output::{self, Image};
use super::toolbar::{Action, Ink, InkView, fit_image};
use crate::app::ui::{module_handle, show_info_message, to_wide, window_dpi};

const CLASS: &str = "MyToolsPinnedScreenshot";
const EDIT: usize = 1;
const UNDO: usize = 2;
const COPY: usize = 3;
const SAVE: usize = 4;
const CLOSE: usize = 5;
const BOX: usize = 6;
const DONE: usize = 7;
const CONTROL_MASK: usize = 0x0008;

struct Pin {
    image: Image,
    save_dir: Option<PathBuf>,
    ink: Ink,
    drag: Option<POINT>,
    zoom: f64,
    fit_zoom: f64,
    wheel: i32,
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
    let name = to_wide("mytools 贴图");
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

unsafe fn popup(hwnd: HWND, tool: Option<Action>, can_undo: bool) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (id, label, action) in [
            (EDIT, "编辑 · 自由涂鸦", Action::Pen),
            (BOX, "编辑 · 矩形", Action::Box),
        ] {
            let style = if tool == Some(action) {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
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
                if (*state).drag.is_some() || (*state).ink.drawing() {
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
                {
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_LBUTTONDBLCLK if (*state).ink.tool.is_none() => {
                DestroyWindow(hwnd);
            }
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
                    if (*state).ink.begin(cursor, view) {
                        SetCapture(hwnd);
                    }
                } else {
                    (*state).ink.extend(cursor, view);
                }
                if msg == WM_LBUTTONUP {
                    (*state).ink.finish();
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
                popup(hwnd, (*state).ink.tool, (*state).ink.marked());
            }
            WM_COMMAND => match w & 0xffff {
                EDIT | BOX | DONE => {
                    let tool = match w & 0xffff {
                        EDIT => Some(Action::Pen),
                        BOX => Some(Action::Box),
                        _ => None,
                    };
                    (*state).ink.set_tool(tool);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                UNDO => {
                    (*state).ink.undo();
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
            WM_KEYDOWN if w == VK_Z as usize && GetKeyState(VK_CONTROL as i32) < 0 => {
                if !(*state).ink.drawing() {
                    (*state).ink.undo();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_KEYDOWN if w == VK_ESCAPE as usize => {
                if (*state).ink.tool.is_some() {
                    let drawing = (*state).ink.drawing();
                    (*state).ink.set_tool(None);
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

    #[test]
    fn fractional_wheel_zoom_preserves_anchor_and_original_image() {
        let mut pin = Pin {
            image: Image {
                width: 200,
                height: 100,
                pixels: vec![0; 200 * 100 * 4],
            },
            save_dir: None,
            ink: Ink::default(),
            drag: None,
            zoom: 1.0,
            fit_zoom: 1.0,
            wheel: 0,
        };
        let bounds = RECT {
            left: -640,
            top: 30,
            right: -440,
            bottom: 130,
        };
        let anchor = POINT { x: -600, y: 50 };
        assert!(pin.zoom_at(bounds, anchor, 60).is_none());
        let larger = pin.zoom_at(bounds, anchor, 60).unwrap();
        assert_eq!(
            (larger.left, larger.top, larger.right, larger.bottom),
            (-646, 27, -416, 142)
        );
        assert!(super::super::detect::rect_eq(
            pin.zoom_at(larger, anchor, -120).unwrap(),
            bounds
        ));
        assert_eq!((pin.rendered().width, pin.rendered().height), (200, 100));
    }
}
