use std::{mem, ptr};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_SELECTED, ODT_BUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

use super::detect::{contains_point, intersect_rect, rect_height, rect_width, virtual_screen_rect};
use super::output::{self, Image};
use super::toolbar::{self, fit_image};
use crate::app::theme::{DoubleBuffer, FontSet, draw_text, fill_rect, fill_round_rect, rgb, scale};
use crate::app::ui::{module_handle, set_window_text, to_wide, window_dpi};

pub const DONE: usize = 1;
pub const COPY: usize = 4;
pub const MODE: usize = 3;
const BUTTONS: [(usize, &str, i32, i32); 3] = [
    (MODE, "自动", 6, 64),
    (DONE, "完成", 70, 130),
    (COPY, "复制", 130, 190),
];
const BLUE: u32 = rgb(24, 132, 255);

/// 边框与预览独立于冻结层。取样时仅在选区内且系统无法排除的窗口需要暂时隐藏。
pub struct View {
    pub bar: HWND,
    frame: HWND,
    mode: HWND,
    hide_bar: bool,
    hide_frame: bool,
    dpi: u32,
    fonts: FontSet,
}

fn position(rect: RECT, area: RECT, width: i32, height: i32, gap: i32) -> RECT {
    let left = rect
        .left
        .clamp(area.left, (area.right - width).max(area.left));
    let top = rect
        .top
        .clamp(area.top, (area.bottom - height).max(area.top));
    let candidates = [
        (rect.right + gap, top),
        (rect.left - width - gap, top),
        (left, rect.bottom + gap),
        (left, rect.top - height - gap),
    ];
    let (x, y) = candidates
        .into_iter()
        .find(|&(x, y)| {
            x >= area.left && y >= area.top && x + width <= area.right && y + height <= area.bottom
        })
        .unwrap_or((
            (area.right - width - gap).max(area.left),
            (area.bottom - height - gap).max(area.top),
        ));
    RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

unsafe extern "system" fn frame_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCHITTEST => HTTRANSPARENT as LRESULT,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                fill_rect(dc, ps.rcPaint, BLUE);
                EndPaint(hwnd, &ps);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

impl View {
    pub fn new(owner: HWND, rect: RECT, proc: WNDPROC) -> Result<Self, String> {
        let dpi = window_dpi(owner);
        let px = |n| scale(n, dpi);
        let mut view = Self {
            bar: ptr::null_mut(),
            mode: ptr::null_mut(),
            frame: ptr::null_mut(),
            hide_frame: false,
            hide_bar: false,
            dpi,
            fonts: FontSet::new(dpi),
        };
        unsafe {
            let instance = module_handle();
            let mut wc: WNDCLASSW = mem::zeroed();
            wc.hInstance = instance;
            wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
            wc.lpszClassName = w!("PanToolsScrollFrame");
            wc.lpfnWndProc = Some(frame_proc);
            RegisterClassW(&wc);
            let mut info: MONITORINFO = mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
                return Err("无法获取长截图显示器范围".into());
            }
            let area = if intersect_rect(rect, info.rcMonitor)
                .is_some_and(|r| super::detect::rect_eq(r, rect))
            {
                info.rcMonitor
            } else {
                virtual_screen_rect()
            };
            let line = px(3).clamp(2, 3);
            let outer = RECT {
                left: (rect.left - line).max(area.left),
                top: (rect.top - line).max(area.top),
                right: (rect.right + line).min(area.right),
                bottom: (rect.bottom + line).min(area.bottom),
            };
            let (width, height) = (rect_width(outer), rect_height(outer));
            let flags = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            view.frame = CreateWindowExW(
                flags | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                wc.lpszClassName,
                w!("滚动选区"),
                WS_POPUP,
                outer.left,
                outer.top,
                width,
                height,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if view.frame.is_null()
                || SetLayeredWindowAttributes(view.frame, 0, 255, LWA_ALPHA) == 0
            {
                return Err("无法创建滚动选区边框".into());
            }
            // 中间完全挖空，鼠标直接落到原始页面，成功的 SetWindowRgn 接管外部区域。
            let ring = CreateRectRgn(0, 0, width, height);
            let hole = CreateRectRgn(line, line, width - line, height - line);
            let ok = !ring.is_null()
                && !hole.is_null()
                && CombineRgn(ring, ring, hole, RGN_DIFF) != 0
                && SetWindowRgn(view.frame, ring, 0) != 0;
            if !hole.is_null() {
                DeleteObject(hole);
            }
            if !ok {
                if !ring.is_null() {
                    DeleteObject(ring);
                }
                return Err("无法绘制滚动选区边框".into());
            }
            view.hide_frame = (width < rect_width(rect) + 2 * line
                || height < rect_height(rect) + 2 * line)
                && SetWindowDisplayAffinity(view.frame, WDA_EXCLUDEFROMCAPTURE) == 0;

            wc.lpszClassName = w!("PanToolsScrollCapture");
            wc.lpfnWndProc = proc;
            RegisterClassW(&wc);
            let panel = position(rect, info.rcWork, px(196), px(286), px(10));
            view.bar = CreateWindowExW(
                flags,
                wc.lpszClassName,
                w!("长截图"),
                WS_POPUP | WS_CLIPCHILDREN,
                panel.left,
                panel.top,
                rect_width(panel),
                rect_height(panel),
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if view.bar.is_null() {
                return Err("无法创建长截图预览".into());
            }
            view.hide_bar = intersect_rect(rect, panel).is_some()
                && SetWindowDisplayAffinity(view.bar, WDA_EXCLUDEFROMCAPTURE) == 0;
            let rounded = CreateRoundRectRgn(0, 0, px(196) + 1, px(286) + 1, px(14), px(14));
            if !rounded.is_null() && SetWindowRgn(view.bar, rounded, 0) == 0 {
                DeleteObject(rounded);
            }
            for (id, label, left, right) in BUTTONS {
                let button = CreateWindowExW(
                    0,
                    w!("BUTTON"),
                    to_wide(label).as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_OWNERDRAW as u32,
                    px(left),
                    px(250),
                    px(right) - px(left),
                    px(30),
                    view.bar,
                    id as _,
                    instance,
                    ptr::null(),
                );
                if button.is_null() {
                    return Err("无法创建长截图按钮".into());
                }
                if id == MODE {
                    view.mode = button;
                }
            }
        }
        Ok(view)
    }

    pub fn show(&self) {
        unsafe {
            ShowWindow(self.frame, SW_SHOWNOACTIVATE);
            ShowWindow(self.bar, SW_SHOWNOACTIVATE);
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        // 蓝框中间镂空，点击会落到原应用。按完整外框和含按钮的预览窗分别判断。
        [self.frame, self.bar].into_iter().any(|hwnd| unsafe {
            let mut rect = mem::zeroed();
            GetWindowRect(hwnd, &mut rect) != 0 && contains_point(rect, x, y)
        })
    }

    pub fn refresh_mode(&self) {
        unsafe {
            InvalidateRect(self.mode, ptr::null(), 0);
        }
    }

    pub fn paint_button(&self, item: &DRAWITEMSTRUCT, manual: bool) -> bool {
        if item.CtlType != ODT_BUTTON {
            return false;
        }
        let Some(&(id, label, _, _)) = BUTTONS.iter().find(|b| b.0 == item.CtlID as usize) else {
            return false;
        };
        let pressed = item.itemState & ODS_SELECTED != 0;
        let active = id == MODE && !manual;
        let selected = active != pressed;
        // 原生按钮提供的 DC 默认有不透明文字底色，绘制后还原控件的 DC。
        let saved = unsafe { SaveDC(item.hDC) };
        if saved == 0 {
            return false;
        }
        unsafe {
            SetBkMode(item.hDC, TRANSPARENT as i32);
        }
        toolbar::paint_button(
            item.hDC,
            &self.fonts,
            self.dpi,
            label,
            item.rcItem,
            selected,
            false,
        );
        unsafe {
            RestoreDC(item.hDC, saved);
        }
        true
    }

    pub fn refresh(&self, image: &Image) {
        set_window_text(
            self.bar,
            &format!("长截图 {} × {} px", image.width, image.height),
        );
        unsafe {
            InvalidateRect(self.bar, ptr::null(), 0);
        }
    }

    pub fn paint(&self, target: HDC, image: &Image, viewport: i32, status: &str) {
        let px = |n| scale(n, self.dpi);
        let box_at = |l, t, r, b| RECT {
            left: px(l),
            top: px(t),
            right: px(r),
            bottom: px(b),
        };
        let panel = box_at(0, 0, 196, 286);
        let buffer = DoubleBuffer::new(target, panel.right, panel.bottom);
        let dc = buffer.as_ref().map_or(target, |b| b.hdc);
        let divider = RECT {
            left: px(67),
            right: px(67) + 1,
            top: px(254),
            bottom: px(276),
        };
        toolbar::paint_bar(dc, panel, divider, self.dpi);
        let flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
        draw_text(
            dc,
            &format!("{} × {} px", image.width, image.height),
            box_at(4, 3, 192, 32),
            self.fonts.body_bold,
            toolbar::BAR_TEXT,
            flags,
        );
        fill_round_rect(dc, box_at(10, 34, 186, 214), px(5), rgb(18, 19, 21), None);
        let fit = fit_image(box_at(14, 38, 182, 210), image.width, image.height);
        image.paint(dc, fit.left, fit.top, rect_width(fit), rect_height(fit));
        let current =
            (i64::from(rect_height(fit)) * i64::from(viewport) / i64::from(image.height)) as i32;
        fill_rect(
            dc,
            RECT {
                left: fit.right + 1,
                right: fit.right + px(3),
                top: fit.bottom - current.max(2),
                bottom: fit.bottom,
            },
            BLUE,
        );
        draw_text(
            dc,
            status,
            box_at(4, 216, 192, 245),
            self.fonts.caption,
            rgb(200, 204, 210),
            flags,
        );
        if let Some(buffer) = buffer {
            buffer.present(target);
        }
    }

    pub fn sample(&self, r: RECT) -> Result<Image, String> {
        unsafe {
            if self.hide_frame {
                ShowWindow(self.frame, SW_HIDE);
            }
            if self.hide_bar {
                ShowWindow(self.bar, SW_HIDE);
            }
            if self.hide_frame || self.hide_bar {
                DwmFlush();
            }
            let screen = GetDC(ptr::null_mut());
            let image = if screen.is_null() {
                Err("获取屏幕设备上下文失败".into())
            } else {
                let result = output::from_dc(screen, r.left, r.top, rect_width(r), rect_height(r));
                ReleaseDC(ptr::null_mut(), screen);
                result
            };
            if self.hide_frame {
                ShowWindow(self.frame, SW_SHOWNOACTIVATE);
            }
            if self.hide_bar {
                ShowWindow(self.bar, SW_SHOWNOACTIVATE);
            }
            image
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        unsafe {
            if !self.bar.is_null() {
                SetWindowLongPtrW(self.bar, GWLP_USERDATA, 0);
                KillTimer(self.bar, 1);
                DestroyWindow(self.bar);
            }
            if !self.frame.is_null() {
                DestroyWindow(self.frame);
            }
        }
    }
}
