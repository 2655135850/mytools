use std::cell::RefCell;
use std::{ptr, time::Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, DeleteObject, EndPaint, HBRUSH, HDC, InvalidateRect, PAINTSTRUCT, SetBkColor,
    SetTextColor,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN,
    VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, EN_CHANGE,
    ES_AUTOHSCROLL, GWLP_HWNDPARENT, GetClientRect, GetCursorPos, IDC_ARROW, IsIconic,
    IsWindowVisible, LoadCursorW, MoveWindow, RegisterClassExW, SW_RESTORE, SW_SHOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SendMessageW, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use super::workbench_style::{self as style, FADE_TIMER, Fade, SELECTION_TIMER, SelectionFeedback};
use crate::app::theme::{
    DoubleBuffer, FontSet, draw_line, draw_text, fill_rect, fill_round_rect, measure_text_width,
    pt_in_rect, scale,
};
use crate::app::ui::{
    WM_SEARCH_KEY, apply_dwm_rounded_corners, get_window_text, install_search_edit_subclass,
    module_handle, position_on_cursor_monitor, set_window_text, to_wide, window_dpi,
};
use crate::app::{AppAction, post_action};

const CLASS_NAME: &str = "PanToolsQuickLaunchWindow";
const ID_FILTER_EDIT: isize = 301;

const LAUNCHER_W: i32 = 440;
const INPUT_H: i32 = 52;
const ITEM_H: i32 = 56;
const FOOTER_HINT_H: i32 = 28;
const EMPTY_BODY_H: i32 = 76;
const MAX_VISIBLE_ITEMS: i32 = 7;

/// 快捷启动浮窗中的单个内置工具条目。
#[derive(Debug, Clone)]
pub struct QuickLaunchItem {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub hotkey: String,
}

struct QuickLaunchState {
    hwnd: HWND,
    owner: HWND,
    filter_edit: HWND,
    dpi: u32,
    work_area: Option<RECT>,
    fonts: FontSet,
    fade: Fade,
    selection: SelectionFeedback,
    pressed: Option<usize>,
    edit_bg_brush: HBRUSH,
    items: Vec<QuickLaunchItem>,
    query: String,
    selected: usize,
    hovered: Option<usize>,
    scroll_y: i32,
    tracking_mouse: bool,
    suppress_change: bool,
}

impl QuickLaunchState {
    fn new(hwnd: HWND, filter_edit: HWND, dpi: u32) -> Self {
        // SAFETY: 创建与浮窗主底色一致的画刷供顶部过滤输入框使用。
        let edit_bg_brush = unsafe { CreateSolidBrush(style::SEARCH) };
        Self {
            hwnd,
            owner: ptr::null_mut(),
            filter_edit,
            dpi,
            work_area: None,
            fonts: FontSet::new(dpi),
            fade: Fade::default(),
            selection: SelectionFeedback::default(),
            pressed: None,
            edit_bg_brush,
            items: Vec::new(),
            query: String::new(),
            selected: 0,
            hovered: None,
            scroll_y: 0,
            tracking_mouse: false,
            suppress_change: false,
        }
    }

    fn desired_pixel_size(&self) -> (i32, i32) {
        let w = scale(LAUNCHER_W, self.dpi);
        let body_h = if self.items.is_empty() {
            scale(EMPTY_BODY_H, self.dpi)
        } else {
            let visible_count = (self.items.len() as i32).min(MAX_VISIBLE_ITEMS);
            visible_count * scale(ITEM_H, self.dpi) + scale(12, self.dpi)
        };
        let h = scale(INPUT_H, self.dpi) + body_h + scale(FOOTER_HINT_H, self.dpi);
        (w, h)
    }

    fn popup_size(&self) -> (i32, i32) {
        let (w, h) = self.desired_pixel_size();
        self.work_area.map_or((w, h), |r| {
            (w.min(r.right - r.left), h.min(r.bottom - r.top))
        })
    }

    fn client_size(&self) -> (i32, i32) {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: scale(LAUNCHER_W, self.dpi),
            bottom: scale(INPUT_H + EMPTY_BODY_H + FOOTER_HINT_H, self.dpi),
        };
        // SAFETY: 读取客户区尺寸。
        unsafe {
            GetClientRect(self.hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
    }

    fn list_viewport(&self) -> RECT {
        let (w, h) = self.client_size();
        RECT {
            left: 1,
            top: scale(INPUT_H, self.dpi),
            right: w - 1,
            bottom: (h - scale(FOOTER_HINT_H, self.dpi)).max(scale(INPUT_H, self.dpi)),
        }
    }

    fn content_height(&self) -> i32 {
        if self.items.is_empty() {
            0
        } else {
            self.items.len() as i32 * scale(ITEM_H, self.dpi) + scale(12, self.dpi)
        }
    }

    fn max_scroll(&self) -> i32 {
        let vp = self.list_viewport();
        (self.content_height() - (vp.bottom - vp.top)).max(0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll_y = self.scroll_y.clamp(0, self.max_scroll());
    }

    fn row_rect(&self, vp: RECT, idx: usize) -> RECT {
        let pad_x = scale(8, self.dpi);
        let pad_top = scale(6, self.dpi);
        let item_h = scale(ITEM_H, self.dpi);
        let top = vp.top + pad_top + idx as i32 * item_h - self.scroll_y;
        RECT {
            left: vp.left + pad_x,
            top,
            right: vp.right - pad_x,
            bottom: top + item_h - scale(2, self.dpi),
        }
    }

    fn hit_test_row(&self, x: i32, y: i32) -> Option<usize> {
        let vp = self.list_viewport();
        if !pt_in_rect(vp, x, y) {
            return None;
        }
        let offset = y - vp.top + self.scroll_y - scale(6, self.dpi);
        if offset < 0 {
            return None;
        }
        let idx = (offset / scale(ITEM_H, self.dpi)) as usize;
        (idx < self.items.len() && pt_in_rect(self.row_rect(vp, idx), x, y)).then_some(idx)
    }

    fn update_hover(&mut self, x: i32, y: i32) -> bool {
        let next = self.hit_test_row(x, y);
        // 同一行内的鼠标微动不覆盖方向键刚选中的工具。
        if next == self.hovered {
            return false;
        }
        self.hovered = next;
        if let Some(idx) = next {
            self.select(idx);
        }
        true
    }

    fn select(&mut self, idx: usize) {
        if idx != self.selected {
            self.selection.change(Some(self.selected), Some(idx));
            self.selection.update(self.hwnd);
            self.selected = idx;
        }
    }

    fn icon_rect(&self, row: RECT) -> RECT {
        let size = scale(30, self.dpi);
        style::tile_rect(
            row.left + scale(12, self.dpi),
            (row.top + row.bottom - size) / 2,
            size,
        )
    }

    fn ensure_selected_visible(&mut self) {
        if self.items.is_empty() {
            return;
        }
        let vp = self.list_viewport();
        let vp_h = (vp.bottom - vp.top).max(1);
        let item_h = scale(ITEM_H, self.dpi);
        let pad_top = scale(6, self.dpi);
        let top = pad_top + self.selected as i32 * item_h;
        let bottom = top + item_h;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if bottom > self.scroll_y + vp_h {
            self.scroll_y = bottom - vp_h;
        }
        self.clamp_scroll();
    }

    fn layout_filter_edit(&self) {
        let (w, _) = self.client_size();
        let edit_h = scale(22, self.dpi);
        let top = (scale(INPUT_H, self.dpi) - edit_h) / 2;
        let pad_x = scale(76, self.dpi);
        // SAFETY: 放置快捷启动顶部过滤框。
        unsafe {
            MoveWindow(
                self.filter_edit,
                pad_x,
                top,
                (w - pad_x - scale(29, self.dpi)).max(60),
                edit_h,
                1,
            );
        }
    }

    fn paint(&self, hdc: HDC) {
        let (w, h) = self.client_size();
        let Some(buf) = DoubleBuffer::new(hdc, w, h) else {
            return;
        };
        let dc = buf.hdc;

        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            style::PAPER,
        );

        let vp = self.list_viewport();
        if self.items.is_empty() {
            let title = if self.query.trim().is_empty() {
                "暂无已加入快捷启动的内部工具"
            } else {
                "没有匹配的快捷启动工具"
            };
            draw_text(
                dc,
                title,
                RECT {
                    left: scale(16, self.dpi),
                    top: vp.top + scale(14, self.dpi),
                    right: w - scale(16, self.dpi),
                    bottom: vp.top + scale(38, self.dpi),
                },
                self.fonts.body,
                style::MUTED,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
            );
            if self.query.trim().is_empty() {
                draw_text(
                    dc,
                    "双击托盘图标在工具配置中开启“加入快捷启动菜单”",
                    RECT {
                        left: scale(16, self.dpi),
                        top: vp.top + scale(40, self.dpi),
                        right: w - scale(16, self.dpi),
                        bottom: vp.top + scale(62, self.dpi),
                    },
                    self.fonts.caption,
                    style::QUIET,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
            }
        } else {
            for (idx, item) in self.items.iter().enumerate() {
                let rc = self.row_rect(vp, idx);
                if rc.bottom < vp.top || rc.top > vp.bottom {
                    continue;
                }
                let chosen = self
                    .selection
                    .weight(idx, Some(self.selected), Instant::now());
                style::row_feedback(dc, rc, self.dpi, chosen, self.pressed == Some(idx));
                let icon = self.icon_rect(rc);
                style::tool_tile(dc, item.id, icon, true);
                let text_left = icon.right + scale(12, self.dpi);

                // 右侧快捷键为工具名称和说明留出空间。
                let mut text_right = rc.right - scale(12, self.dpi);
                if !item.hotkey.trim().is_empty() {
                    let pad_x = scale(7, self.dpi);
                    let tw = measure_text_width(dc, &item.hotkey, self.fonts.badge);
                    let pill_w = (tw + pad_x * 2).min(scale(160, self.dpi));
                    let pill_h = scale(20, self.dpi);
                    let pill_top = rc.top + ((rc.bottom - rc.top) - pill_h) / 2;
                    let pill_rc = RECT {
                        left: text_right - pill_w,
                        top: pill_top,
                        right: text_right,
                        bottom: pill_top + pill_h,
                    };
                    fill_round_rect(dc, pill_rc, scale(5, self.dpi), style::SEARCH, None);
                    draw_text(
                        dc,
                        &item.hotkey,
                        pill_rc,
                        self.fonts.badge,
                        style::MUTED,
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                    );
                    text_right = pill_rc.left - scale(10, self.dpi);
                }

                draw_text(
                    dc,
                    item.name,
                    RECT {
                        left: text_left,
                        top: rc.top + scale(7, self.dpi),
                        right: text_right,
                        bottom: rc.top + scale(29, self.dpi),
                    },
                    self.fonts.body_bold,
                    style::INK,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
                draw_text(
                    dc,
                    item.description,
                    RECT {
                        left: text_left,
                        top: rc.top + scale(29, self.dpi),
                        right: text_right,
                        bottom: rc.bottom - scale(6, self.dpi),
                    },
                    self.fonts.caption,
                    style::MUTED,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
            }

            let max_scroll = self.max_scroll();
            if max_scroll > 0 {
                let vp_h = (vp.bottom - vp.top).max(1);
                let total_h = self.content_height().max(vp_h);
                let thumb_h = ((vp_h * vp_h) / total_h).max(scale(24, self.dpi));
                let track = (vp_h - thumb_h).max(1);
                let thumb_y = vp.top + (self.scroll_y * track) / max_scroll;
                let bar_w = scale(3, self.dpi).max(2);
                fill_round_rect(
                    dc,
                    RECT {
                        left: w - scale(6, self.dpi),
                        top: thumb_y,
                        right: w - scale(6, self.dpi) + bar_w,
                        bottom: thumb_y + thumb_h,
                    },
                    bar_w / 2,
                    style::BORDER,
                    None,
                );
            }
        }

        // 顶部输入区覆盖层与分割线
        let input_h = scale(INPUT_H, self.dpi);
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: input_h,
            },
            style::PAPER,
        );
        style::search_well(
            dc,
            RECT {
                left: scale(12, self.dpi),
                top: scale(7, self.dpi),
                right: w - scale(12, self.dpi),
                bottom: input_h - scale(7, self.dpi),
            },
            self.dpi,
            self.fonts.caption,
        );
        draw_line(dc, 1, input_h - 1, w - 1, input_h - 1, style::LINE);

        // 底部操作提示条
        let footer_top = h - scale(FOOTER_HINT_H, self.dpi);
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: footer_top,
                right: w,
                bottom: h,
            },
            style::CANVAS,
        );
        draw_line(dc, 1, footer_top, w - 1, footer_top, style::LINE);
        draw_text(
            dc,
            "↑↓ 选择 · Enter 启动 · Esc 关闭",
            RECT {
                left: w / 2 - scale(20, self.dpi),
                top: footer_top,
                right: w - scale(14, self.dpi),
                bottom: h,
            },
            self.fonts.badge,
            style::QUIET,
            DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
        );

        // 极简 1px 边框（兼顾 Win10 与 Win11 浮窗边缘清晰度）
        draw_line(dc, 0, 0, w - 1, 0, style::BORDER);
        draw_line(dc, w - 1, 0, w - 1, h - 1, style::BORDER);
        draw_line(dc, w - 1, h - 1, 0, h - 1, style::BORDER);
        draw_line(dc, 0, h - 1, 0, 0, style::BORDER);

        buf.present(hdc);
    }
}

impl Drop for QuickLaunchState {
    fn drop(&mut self) {
        if !self.edit_bg_brush.is_null() {
            // SAFETY: 释放由本结构体创建的背景画刷。
            unsafe {
                DeleteObject(self.edit_bg_brush as _);
            }
        }
    }
}

thread_local! {
    static QUICK_STATE: RefCell<Option<QuickLaunchState>> = const { RefCell::new(None) };
}

pub fn ensure_created() -> Result<(), String> {
    if QUICK_STATE.with(|slot| slot.borrow().is_some()) {
        return Ok(());
    }
    let class_w = to_wide(CLASS_NAME);
    let hinstance = module_handle();

    // SAFETY: 注册无边框顶层快捷启动浮窗类并创建初始隐藏窗口。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_w.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        // 在目标屏幕创建隐藏窗口，让图标和文字一开始就使用同一显示器的 DPI。
        let mut cursor = POINT { x: 0, y: 0 };
        GetCursorPos(&mut cursor);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class_w.as_ptr(),
            ptr::null(),
            WS_POPUP | WS_CLIPCHILDREN,
            cursor.x,
            cursor.y,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建快捷启动浮窗失败".to_string());
        }

        apply_dwm_rounded_corners(hwnd);

        let dpi = window_dpi(hwnd);
        let edit_class = to_wide("EDIT");
        let filter_edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            ptr::null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            0,
            0,
            100,
            24,
            hwnd,
            ID_FILTER_EDIT as _,
            hinstance,
            ptr::null(),
        );

        let state = QuickLaunchState::new(hwnd, filter_edit, dpi);
        SendMessageW(filter_edit, WM_SETFONT, state.fonts.title as WPARAM, 1);
        install_search_edit_subclass(filter_edit);
        state.layout_filter_edit();

        QUICK_STATE.with(|slot| {
            *slot.borrow_mut() = Some(state);
        });

        Ok(())
    }
}

pub fn is_visible() -> bool {
    QUICK_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|s| unsafe {
                IsWindowVisible(s.hwnd) != 0 && IsIconic(s.hwnd) == 0 && !s.fade.closing()
            })
            .unwrap_or(false)
    })
}

pub fn current_query() -> String {
    QUICK_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|s| s.query.clone())
            .unwrap_or_default()
    })
}

pub fn open_with_items(items: Vec<QuickLaunchItem>, owner: HWND) {
    let Some(hwnd) = QUICK_STATE.with_borrow(|slot| slot.as_ref().map(|s| s.hwnd)) else {
        return;
    };
    let work_area = super::cursor_work_area();
    position_on_cursor_monitor(hwnd, 1, 1, 0.22);
    let dpi = window_dpi(hwnd);
    let prepared = QUICK_STATE.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        if state.dpi != dpi {
            state.dpi = dpi;
            state.fonts = FontSet::new(dpi);
        }
        state.work_area = work_area;
        state.items = items;
        state.owner = owner;
        state.query.clear();
        state.selected = 0;
        state.selection = SelectionFeedback::default();
        state.pressed = None;
        state.hovered = None;
        state.scroll_y = 0;
        state.suppress_change = true;
        let (w, h) = state.popup_size();
        Some((state.hwnd, state.filter_edit, state.fonts.body, w, h))
    });

    if let Some((hwnd, edit, font, w, h)) = prepared {
        set_window_text(edit, "");
        QUICK_STATE.with(|slot| {
            if let Some(state) = slot.borrow_mut().as_mut() {
                state.suppress_change = false;
            }
        });
        // SAFETY: 按当前条目数自适应浮窗高度，定位到当前光标所在屏幕并聚焦输入框。
        unsafe {
            SendMessageW(edit, WM_SETFONT, font as WPARAM, 0);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            QUICK_STATE.with(|slot| {
                if let Some(state) = slot.borrow().as_ref() {
                    state.layout_filter_edit();
                }
            });
            position_on_cursor_monitor(hwnd, w, h, 0.22);
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner as isize);
            super::popup::watch_with_main(hwnd, owner);
            QUICK_STATE.with_borrow_mut(|slot| {
                if let Some(state) = slot {
                    state.fade.begin(hwnd, false);
                }
            });
            ShowWindow(hwnd, SW_SHOW);
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
            SetFocus(edit);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn update_filtered_items(items: Vec<QuickLaunchItem>) {
    let resized = QUICK_STATE.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        state.items = items;
        state.selected = 0;
        state.selection = SelectionFeedback::default();
        state.pressed = None;
        state.hovered = None;
        state.scroll_y = 0;
        let (w, h) = state.popup_size();
        Some((state.hwnd, w, h, state.work_area))
    });

    if let Some((hwnd, w, h, work_area)) = resized {
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
            let mut current: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut current);
            let (x, y) = work_area.map_or((current.left, current.top), |r| {
                (
                    current.left.clamp(r.left, (r.right - w).max(r.left)),
                    current.top.clamp(r.top, (r.bottom - h).max(r.top)),
                )
            });
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn dismiss() {
    let animated = QUICK_STATE.with_borrow_mut(|slot| {
        slot.as_mut().is_some_and(|s| unsafe { IsWindowVisible(s.hwnd) } != 0
            && (s.fade.closing() || s.fade.begin(s.hwnd, true)))
    });
    if !animated {
        destroy();
    }
}

pub fn destroy() {
    let state = QUICK_STATE.with(|slot| slot.borrow_mut().take());
    if let Some(state) = state {
        super::popup::unwatch(state.hwnd);
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(state.hwnd) };
        if !state.owner.is_null() {
            super::main_window::restore_focus();
        }
    }
}

pub(super) fn destroy_owned(owner: HWND) {
    if QUICK_STATE.with_borrow(|slot| slot.as_ref().is_some_and(|state| state.owner == owner)) {
        destroy();
    }
}

fn trigger_launch_at(idx: usize) {
    let tool_id = QUICK_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|s| s.items.get(idx).map(|item| (item.id, s.owner)))
    });
    if let Some((id, owner)) = tool_id {
        // 先关闭浮窗再异步启动目标模块，防止遮挡截图等图形界面工具。
        destroy();
        if !owner.is_null() && owner == super::main_window::hwnd() {
            super::main_window::destroy();
        }
        post_action(AppAction::LaunchTool(id.to_owned(), None));
    }
}

#[test]
fn launcher_icons_are_distinct_clickable_and_follow_filtered_rows() {
    use crate::app::{build_quick_launch_items, build_registry, config::AppConfig};
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};

    let registry = build_registry();
    let mut cfg = AppConfig::default();
    cfg.ensure_tool_defaults(&registry);
    let items = build_quick_launch_items(&registry, &cfg, "");
    let original = items.iter().position(|i| i.id == "memory_cleaner").unwrap();
    ensure_created().unwrap();
    let (hwnd, edit) = QUICK_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        (state.hwnd, state.filter_edit)
    });
    for dpi in [96, 120, 144, 192] {
        let mut state = QuickLaunchState::new(hwnd, edit, dpi);
        state.items = items.clone();
        state.selected = original;
        let (w, h) = state.desired_pixel_size();
        let screen = unsafe { GetDC(hwnd) };
        let buf = DoubleBuffer::new(screen, w, h).unwrap();
        unsafe {
            ReleaseDC(hwnd, screen);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                0,
                0,
                w,
                h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let sample = |state: &QuickLaunchState, idx| {
            let row = state.row_rect(state.list_viewport(), idx);
            let icon = state.icon_rect(row);
            let x = (icon.left + icon.right) / 2;
            let y = (icon.top + icon.bottom) / 2;
            assert_eq!(state.hit_test_row(x, y), Some(idx));
            assert_eq!(state.hit_test_row(row.right, y), None);
            assert_eq!(state.hit_test_row(x, row.top - 1), None);
            assert_eq!(state.hit_test_row(x, row.bottom), None);
            let pixels: Vec<_> = (icon.top + 5..icon.bottom - 5)
                .flat_map(|y| {
                    (icon.left + 5..icon.right - 5).map(move |x| unsafe {
                        windows_sys::Win32::Graphics::Gdi::GetPixel(buf.hdc, x, y)
                    })
                })
                .collect();
            assert!(!pixels.is_empty(), "{}", state.items[idx].id);
            pixels
        };
        state.paint(buf.hdc);
        if dpi == 96 {
            super::main_window::capture_ui("07-quick-launch", w, h, |dc| state.paint(dc));
        }
        let icons: Vec<_> = (0..state.items.len()).map(|i| sample(&state, i)).collect();
        for (i, icon) in icons.iter().enumerate() {
            assert!(!icons[..i].contains(icon));
        }
        state.items = build_quick_launch_items(&registry, &cfg, "ncql");
        state.selected = 0;
        state.paint(buf.hdc);
        assert_eq!(sample(&state, 0), icons[original]);
    }
    destroy();
}

#[test]
fn mouse_motion_inside_one_row_preserves_the_keyboard_launch_target() {
    use crate::app::{ACTION_QUEUE, build_quick_launch_items, build_registry, config::AppConfig};

    let items = build_quick_launch_items(&build_registry(), &AppConfig::default(), "");
    let expected = items[1].id;
    ensure_created().unwrap();
    update_filtered_items(items);
    let (hwnd, point) = QUICK_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        let row = state.row_rect(state.list_viewport(), 0);
        (
            state.hwnd,
            (((row.top + 8) << 16) | (row.left + 8)) as LPARAM,
        )
    });
    unsafe {
        SendMessageW(hwnd, WM_MOUSEMOVE, 0, point);
        SendMessageW(hwnd, WM_SEARCH_KEY, VK_DOWN as WPARAM, 0);
        SendMessageW(hwnd, WM_MOUSEMOVE, 0, point + 1);
        SendMessageW(hwnd, WM_SEARCH_KEY, VK_RETURN as WPARAM, 0);
    }
    assert!(QUICK_STATE.with_borrow(Option::is_none));
    assert!(matches!(
        ACTION_QUEUE.with_borrow_mut(|queue| queue.pop_front()),
        Some(AppAction::LaunchTool(id, None)) if id == expected
    ));
}

#[test]
fn escape_in_the_search_edit_releases_windows_and_allows_reopen() {
    use super::main_window;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GW_CHILD, GetWindow, IsWindow};

    for _ in 0..3 {
        main_window::ensure_created(ptr::null_mut()).unwrap();
        let main = main_window::hwnd();
        let search = unsafe { GetWindow(main, GW_CHILD) };
        assert!(!search.is_null());
        unsafe { SendMessageW(search, WM_KEYDOWN, VK_ESCAPE as WPARAM, 0) };
        assert!(main_window::hwnd().is_null());
        assert_eq!(unsafe { IsWindow(main) }, 0);
        assert_eq!(unsafe { IsWindow(search) }, 0);

        ensure_created().unwrap();
        let (quick, edit) = QUICK_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            (state.hwnd, state.filter_edit)
        });
        unsafe { SendMessageW(edit, WM_KEYDOWN, VK_ESCAPE as WPARAM, 0) };
        assert!(QUICK_STATE.with_borrow(Option::is_none));
        assert_eq!(unsafe { IsWindow(quick) }, 0);
        assert_eq!(unsafe { IsWindow(edit) }, 0);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if matches!(
        msg,
        WM_SEARCH_KEY | WM_KEYDOWN | WM_LBUTTONDOWN | WM_LBUTTONUP
    ) && QUICK_STATE.with_borrow(|slot| slot.as_ref().is_some_and(|s| s.fade.closing()))
    {
        return 0;
    }
    match msg {
        WM_TIMER if wparam == FADE_TIMER => {
            if QUICK_STATE.with_borrow_mut(|slot| slot.as_mut().is_some_and(|s| s.fade.tick(hwnd)))
            {
                destroy();
            }
            0
        }
        WM_TIMER if wparam == SELECTION_TIMER => {
            QUICK_STATE.with_borrow_mut(|slot| {
                if let Some(s) = slot {
                    s.selection.tick(hwnd);
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                QUICK_STATE.with(|slot| {
                    if let Some(state) = slot.borrow().as_ref() {
                        state.paint(hdc);
                    }
                });
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_CTLCOLOREDIT => {
            let edit_hdc = wparam as HDC;
            let brush = QUICK_STATE.with(|slot| slot.borrow().as_ref().map(|s| s.edit_bg_brush));
            if let Some(brush) = brush {
                unsafe {
                    SetTextColor(edit_hdc, style::INK);
                    SetBkColor(edit_hdc, style::SEARCH);
                }
                return brush as LRESULT;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE => {
            destroy();
            0
        }
        WM_ACTIVATE if wparam as u16 as u32 == WA_INACTIVE => {
            super::popup::deactivated(hwnd, lparam);
            0
        }
        WM_COMMAND => {
            let ctrl_id = (wparam & 0xFFFF) as isize;
            let notify = ((wparam >> 16) & 0xFFFF) as u32;
            if ctrl_id == ID_FILTER_EDIT && notify == EN_CHANGE {
                let edit_opt = QUICK_STATE.with(|slot| {
                    let guard = slot.borrow();
                    let state = guard.as_ref()?;
                    if state.suppress_change {
                        None
                    } else {
                        Some(state.filter_edit)
                    }
                });
                if let Some(edit) = edit_opt {
                    let new_query = get_window_text(edit);
                    QUICK_STATE.with(|slot| {
                        if let Some(state) = slot.borrow_mut().as_mut() {
                            state.query = new_query;
                        }
                    });
                    post_action(AppAction::QuickLaunchQueryChanged);
                }
            }
            0
        }
        WM_SEARCH_KEY | WM_KEYDOWN => {
            let vk = wparam as u16;
            match vk {
                VK_UP | VK_DOWN => {
                    let changed = QUICK_STATE.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        let Some(state) = guard.as_mut() else {
                            return false;
                        };
                        let len = state.items.len();
                        if len == 0 {
                            return false;
                        }
                        let next = if vk == VK_DOWN {
                            (state.selected + 1) % len
                        } else {
                            (state.selected + len - 1) % len
                        };
                        state.select(next);
                        state.ensure_selected_visible();
                        true
                    });
                    if changed {
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                    0
                }
                VK_RETURN => {
                    let sel = QUICK_STATE.with(|slot| {
                        slot.borrow()
                            .as_ref()
                            .filter(|s| !s.items.is_empty())
                            .map(|s| s.selected)
                    });
                    if let Some(idx) = sel {
                        trigger_launch_at(idx);
                    }
                    0
                }
                VK_ESCAPE => {
                    dismiss();
                    0
                }
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (redraw, need_track) = QUICK_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return (false, false);
                };
                let redraw = state.update_hover(x, y);
                let track = !state.tracking_mouse;
                if track {
                    state.tracking_mouse = true;
                }
                (redraw, track)
            });
            if need_track {
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut tme);
                }
            }
            if redraw {
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            QUICK_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.tracking_mouse = false;
                    state.hovered = None;
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = QUICK_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let step = scale(42, state.dpi);
                let old = state.scroll_y;
                state.scroll_y -= (delta * step) / 120;
                state.clamp_scroll();
                state.scroll_y != old
            });
            if changed {
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = (lparam as i16 as i32, (lparam >> 16) as i16 as i32);
            let press = QUICK_STATE.with_borrow_mut(|slot| {
                let Some(s) = slot else { return false };
                s.pressed = s.hit_test_row(x, y);
                s.pressed.is_some()
            });
            if press {
                unsafe {
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = (lparam as i16 as i32, (lparam >> 16) as i16 as i32);
            let hit = QUICK_STATE.with_borrow_mut(|slot| {
                let s = slot.as_mut()?;
                let index = s.pressed.take()?;
                Some((index, s.hit_test_row(x, y) == Some(index)))
            });
            if let Some((index, same)) = hit {
                unsafe {
                    ReleaseCapture();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                if same {
                    trigger_launch_at(index);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            QUICK_STATE.with_borrow_mut(|slot| {
                if let Some(s) = slot {
                    s.pressed = None;
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
