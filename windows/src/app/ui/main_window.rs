use std::cell::RefCell;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    EndPaint, HBRUSH, HDC, InvalidateRect, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, EN_CHANGE,
    ES_AUTOHSCROLL, GetClientRect, HICON, IDC_ARROW, LoadCursorW, MoveWindow, RegisterClassExW,
    PostMessageW, SIZE_MINIMIZED, SW_RESTORE, SW_SHOW, SendMessageW, SetForegroundWindow, ShowWindow,
    WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_SIZE,
    WM_COMMAND, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETFONT, WNDCLASSEXW, WS_CAPTION,
    WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

use super::tool_icons::ToolIcons;
use crate::app::{AppAction, post_action};
use crate::app::theme::{
    self, ACCENT, BG_BADGE, BG_HOVER, BG_SELECTED, BG_SURFACE, BG_WINDOW, BORDER_FOCUS,
    BORDER_LIGHT, DoubleBuffer, FontSet, SCROLLBAR_THUMB, STATUS_OFF, STATUS_ON, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, draw_circle, draw_line, draw_text, fill_rect, fill_round_rect,
    measure_text_width, pt_in_rect, scale,
};
use crate::app::ui::{
    WM_SEARCH_KEY, apply_dwm_rounded_corners, get_window_text, install_search_edit_subclass,
    module_handle, position_on_cursor_monitor, set_edit_placeholder, set_window_text, to_wide,
    window_dpi,
};

const CLASS_NAME: &str = "PanToolsMainSettingsWindow";
const ID_SEARCH_EDIT: isize = 201;

// 固定逻辑尺寸（DIP）
const CLIENT_W: i32 = 420;
const CLIENT_H: i32 = 560;
const HEADER_H: i32 = 64;
const FOOTER_H: i32 = 60;
const SECTION_H: i32 = 30;
const ROW_H: i32 = 66;
const ROW_GAP: i32 = 6;

/// 主设置窗列表中的单个工具展示项。
#[derive(Debug, Clone)]
pub struct ToolRowItem {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub enabled: bool,
    pub quick_launch: bool,
    pub hotkey: String,
}

struct MainWindowState {
    hwnd: HWND,
    search_edit: HWND,
    dpi: u32,
    fonts: FontSet,
    icons: ToolIcons,
    search_bg_brush: HBRUSH,
    all_items: Vec<ToolRowItem>,
    filtered_indices: Vec<usize>,
    query: String,
    selected: Option<usize>,
    hovered_row: Option<usize>,
    hovered_footer: bool,
    hovered_clear: bool,
    tracking_mouse: bool,
    scroll_y: i32,
}

impl MainWindowState {
    fn new(hwnd: HWND, search_edit: HWND, dpi: u32) -> Self {
        // SAFETY: 创建单色画刷供搜索框背景复用，在 Drop 中释放。
        let search_bg_brush = unsafe { CreateSolidBrush(BG_WINDOW) };
        Self {
            hwnd,
            search_edit,
            dpi,
            fonts: FontSet::new(dpi),
            icons: ToolIcons::default(),
            search_bg_brush,
            all_items: Vec::new(),
            filtered_indices: Vec::new(),
            query: String::new(),
            selected: None,
            hovered_row: None,
            hovered_footer: false,
            hovered_clear: false,
            tracking_mouse: false,
            scroll_y: 0,
        }
    }

    fn set_items(&mut self, items: Option<Vec<ToolRowItem>>, filter_indices: Vec<usize>) {
        let prev_id = self.selected_tool_id();
        // 输入时只更新索引，打开窗口或保存设置时才替换工具行。
        if let Some(items) = items {
            self.all_items = items;
        }
        self.filtered_indices = filter_indices;
        self.hovered_row = None;
        self.selected = prev_id
            .and_then(|id| {
                self.filtered_indices
                    .iter()
                    .position(|&idx| self.all_items[idx].id == id)
            })
            .or_else(|| (!self.filtered_indices.is_empty()).then_some(0));
        self.ensure_selected_visible();
    }

    fn client_size(&self) -> (i32, i32) {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: scale(CLIENT_W, self.dpi),
            bottom: scale(CLIENT_H, self.dpi),
        };
        // SAFETY: 获取已创建窗口的客户区矩形。
        unsafe {
            GetClientRect(self.hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
    }

    fn list_viewport_rect(&self) -> RECT {
        let (w, h) = self.client_size();
        let top = scale(HEADER_H + SECTION_H, self.dpi);
        let bottom = (h - scale(FOOTER_H, self.dpi)).max(top);
        RECT {
            left: 0,
            top,
            right: w,
            bottom,
        }
    }

    fn footer_rect(&self) -> RECT {
        let (w, h) = self.client_size();
        let top = (h - scale(FOOTER_H, self.dpi)).max(0);
        RECT {
            left: 0,
            top,
            right: w,
            bottom: h,
        }
    }

    fn search_box_rect(&self) -> RECT {
        let (w, _) = self.client_size();
        let pad_x = scale(16, self.dpi);
        let pad_y = scale(13, self.dpi);
        RECT {
            left: pad_x,
            top: pad_y,
            right: w - pad_x,
            bottom: scale(HEADER_H, self.dpi) - pad_y,
        }
    }

    fn clear_button_rect(&self) -> RECT {
        let box_rc = self.search_box_rect();
        let size = scale(24, self.dpi);
        let top = box_rc.top + ((box_rc.bottom - box_rc.top) - size) / 2;
        RECT {
            left: box_rc.right - scale(8, self.dpi) - size,
            top,
            right: box_rc.right - scale(8, self.dpi),
            bottom: top + size,
        }
    }

    fn content_height(&self) -> i32 {
        let count = self.filtered_indices.len() as i32;
        if count == 0 {
            return 0;
        }
        let row_h = scale(ROW_H, self.dpi);
        let gap = scale(ROW_GAP, self.dpi);
        let pad_bottom = scale(12, self.dpi);
        count * row_h + (count - 1).max(0) * gap + pad_bottom
    }

    fn max_scroll(&self) -> i32 {
        let vp = self.list_viewport_rect();
        (self.content_height() - (vp.bottom - vp.top)).max(0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll_y = self.scroll_y.clamp(0, self.max_scroll());
    }

    fn row_rect(&self, vp: RECT, visible_idx: usize) -> RECT {
        let pad_x = scale(14, self.dpi);
        let row_h = scale(ROW_H, self.dpi);
        let gap = scale(ROW_GAP, self.dpi);
        let top = vp.top + (visible_idx as i32) * (row_h + gap) - self.scroll_y;
        RECT {
            left: pad_x,
            top,
            right: vp.right - pad_x,
            bottom: top + row_h,
        }
    }

    fn hit_test_row(&self, x: i32, y: i32) -> Option<usize> {
        let vp = self.list_viewport_rect();
        if !pt_in_rect(vp, x, y) {
            return None;
        }
        let step = scale(ROW_H, self.dpi) + scale(ROW_GAP, self.dpi);
        let pos = ((y - vp.top + self.scroll_y) / step) as usize;
        (pos < self.filtered_indices.len() && pt_in_rect(self.row_rect(vp, pos), x, y))
            .then_some(pos)
    }

    fn ensure_selected_visible(&mut self) {
        let Some(pos) = self.selected else {
            self.scroll_y = 0;
            return;
        };
        let vp = self.list_viewport_rect();
        let row_h = scale(ROW_H, self.dpi);
        let gap = scale(ROW_GAP, self.dpi);
        let item_top = (pos as i32) * (row_h + gap);
        let item_bottom = item_top + row_h;
        let vp_h = (vp.bottom - vp.top).max(1);
        if item_top < self.scroll_y {
            self.scroll_y = item_top;
        } else if item_bottom > self.scroll_y + vp_h {
            self.scroll_y = item_bottom - vp_h;
        }
        self.clamp_scroll();
    }

    fn selected_tool_id(&self) -> Option<&'static str> {
        self.selected
            .and_then(|pos| self.filtered_indices.get(pos))
            .and_then(|&idx| self.all_items.get(idx))
            .map(|item| item.id)
    }

    fn layout_search_edit(&self) {
        let box_rc = self.search_box_rect();
        let edit_h = scale(20, self.dpi);
        let top = box_rc.top + ((box_rc.bottom - box_rc.top) - edit_h) / 2;
        let left = box_rc.left + scale(12, self.dpi);
        let right = box_rc.right - scale(36, self.dpi);
        // SAFETY: 定位子 EDIT 搜索框在顶部固定圆角框内部。
        unsafe {
            MoveWindow(
                self.search_edit,
                left,
                top,
                (right - left).max(40),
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

        // 1. 整体背景
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            BG_WINDOW,
        );

        // 2. 中部滚动工具列表区域（先画列表，再画固定顶栏与底栏覆盖滚动边界，天然实现干净裁剪）
        let vp = self.list_viewport_rect();
        if self.filtered_indices.is_empty() {
            let empty_msg = if self.query.trim().is_empty() {
                "暂无已集成的内置工具"
            } else {
                "未找到匹配的内置工具"
            };
            draw_text(
                dc,
                empty_msg,
                RECT {
                    left: scale(20, self.dpi),
                    top: vp.top + scale(48, self.dpi),
                    right: w - scale(20, self.dpi),
                    bottom: vp.top + scale(80, self.dpi),
                },
                self.fonts.body,
                TEXT_MUTED,
                DT_SINGLELINE | DT_VCENTER | windows_sys::Win32::Graphics::Gdi::DT_CENTER,
            );
        } else {
            for (pos, &idx) in self.filtered_indices.iter().enumerate() {
                let rc = self.row_rect(vp, pos);
                if rc.bottom < vp.top || rc.top > vp.bottom {
                    continue;
                }
                let item = &self.all_items[idx];
                let is_selected = self.selected == Some(pos);
                let is_hovered = self.hovered_row == Some(pos);
                let card_bg = if is_selected {
                    BG_SELECTED
                } else if is_hovered {
                    BG_HOVER
                } else {
                    BG_SURFACE
                };
                let border = if is_selected {
                    Some(theme::BORDER_STRONG)
                } else {
                    Some(BORDER_LIGHT)
                };
                fill_round_rect(dc, rc, scale(8, self.dpi), card_bg, border);

                let icon = self.icons.draw(dc, item.id, rc, self.dpi);
                let title_left = icon.right + scale(12, self.dpi);
                // 用当前行底色描边，使启停状态在选中和悬停时仍然清晰。
                let dot_x = icon.right + scale(1, self.dpi);
                let dot_y = icon.bottom - scale(1, self.dpi);
                draw_circle(dc, dot_x, dot_y, scale(5, self.dpi), card_bg);
                draw_circle(
                    dc,
                    dot_x,
                    dot_y,
                    scale(3, self.dpi),
                    if item.enabled { STATUS_ON } else { STATUS_OFF },
                );

                // 右侧状态/热键徽章（从右向左排版）
                let mut badge_right = rc.right - scale(12, self.dpi);
                let badge_h = scale(20, self.dpi);
                let badge_top = rc.top + scale(14, self.dpi);
                if !item.enabled {
                    badge_right -= self.draw_pill(
                        dc,
                        badge_right,
                        badge_top,
                        badge_h,
                        "已停用",
                        TEXT_MUTED,
                    );
                } else {
                    if !item.hotkey.trim().is_empty() {
                        badge_right -= self.draw_pill(
                            dc,
                            badge_right,
                            badge_top,
                            badge_h,
                            &item.hotkey,
                            TEXT_SECONDARY,
                        ) + scale(6, self.dpi);
                    }
                    if item.quick_launch {
                        badge_right -= self.draw_pill(
                            dc,
                            badge_right,
                            badge_top,
                            badge_h,
                            "快捷启动",
                            TEXT_PRIMARY,
                        ) + scale(6, self.dpi);
                    }
                }

                // 工具标题
                draw_text(
                    dc,
                    item.name,
                    RECT {
                        left: title_left,
                        top: rc.top + scale(11, self.dpi),
                        right: badge_right - scale(8, self.dpi),
                        bottom: rc.top + scale(35, self.dpi),
                    },
                    self.fonts.body_bold,
                    if item.enabled { TEXT_PRIMARY } else { TEXT_MUTED },
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );

                // 简短描述
                draw_text(
                    dc,
                    item.description,
                    RECT {
                        left: title_left,
                        top: rc.top + scale(36, self.dpi),
                        right: rc.right - scale(14, self.dpi),
                        bottom: rc.bottom - scale(8, self.dpi),
                    },
                    self.fonts.caption,
                    TEXT_SECONDARY,
                    DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
            }

            // 极简滚动条指示器
            let max_scroll = self.max_scroll();
            if max_scroll > 0 {
                let vp_h = (vp.bottom - vp.top).max(1);
                let total_h = self.content_height().max(vp_h);
                let thumb_h = ((vp_h * vp_h) / total_h).max(scale(28, self.dpi));
                let track_range = (vp_h - thumb_h).max(1);
                let thumb_y = vp.top + (self.scroll_y * track_range) / max_scroll;
                let bar_w = scale(4, self.dpi).max(3);
                fill_round_rect(
                    dc,
                    RECT {
                        left: w - scale(7, self.dpi),
                        top: thumb_y,
                        right: w - scale(7, self.dpi) + bar_w,
                        bottom: thumb_y + thumb_h,
                    },
                    bar_w / 2,
                    SCROLLBAR_THUMB,
                    None,
                );
            }
        }

        // 3. 列表顶部分组提示条（覆盖滚动内容顶部溢出）
        let header_h = scale(HEADER_H, self.dpi);
        let section_h = scale(SECTION_H, self.dpi);
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: header_h,
                right: w,
                bottom: header_h + section_h,
            },
            BG_WINDOW,
        );
        draw_text(
            dc,
            "内置工具（双击进入配置）",
            RECT {
                left: scale(16, self.dpi),
                top: header_h + scale(4, self.dpi),
                right: w - scale(80, self.dpi),
                bottom: header_h + section_h,
            },
            self.fonts.caption,
            TEXT_MUTED,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        let count_text = format!("{} 项", self.filtered_indices.len());
        draw_text(
            dc,
            &count_text,
            RECT {
                left: w - scale(80, self.dpi),
                top: header_h + scale(4, self.dpi),
                right: w - scale(16, self.dpi),
                bottom: header_h + section_h,
            },
            self.fonts.caption,
            TEXT_MUTED,
            windows_sys::Win32::Graphics::Gdi::DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
        );

        // 4. 顶部固定搜索区
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: header_h,
            },
            BG_SURFACE,
        );
        draw_line(dc, 0, header_h - 1, w, header_h - 1, BORDER_LIGHT);

        let search_rc = self.search_box_rect();
        fill_round_rect(
            dc,
            search_rc,
            scale(8, self.dpi),
            BG_WINDOW,
            Some(if self.query.is_empty() {
                BORDER_LIGHT
            } else {
                BORDER_FOCUS
            }),
        );
        if !self.query.is_empty() {
            let clr_rc = self.clear_button_rect();
            if self.hovered_clear {
                fill_round_rect(dc, clr_rc, scale(6, self.dpi), BG_SELECTED, None);
            }
            draw_text(
                dc,
                "×",
                clr_rc,
                self.fonts.body_bold,
                TEXT_SECONDARY,
                DT_SINGLELINE | DT_VCENTER | windows_sys::Win32::Graphics::Gdi::DT_CENTER,
            );
        }

        // 5. 底部固定 App 本体设置区
        let footer = self.footer_rect();
        fill_rect(dc, footer, BG_SURFACE);
        draw_line(dc, 0, footer.top, w, footer.top, BORDER_LIGHT);

        let btn_rc = RECT {
            left: scale(12, self.dpi),
            top: footer.top + scale(8, self.dpi),
            right: w - scale(12, self.dpi),
            bottom: footer.bottom - scale(8, self.dpi),
        };
        if self.hovered_footer {
            fill_round_rect(dc, btn_rc, scale(8, self.dpi), BG_HOVER, None);
        }
        draw_text(
            dc,
            "App 本体设置",
            RECT {
                left: btn_rc.left + scale(10, self.dpi),
                top: btn_rc.top + scale(3, self.dpi),
                right: btn_rc.right - scale(34, self.dpi),
                bottom: btn_rc.top + scale(24, self.dpi),
            },
            self.fonts.body_bold,
            ACCENT,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        draw_text(
            dc,
            crate::app::VERSION_LABEL,
            RECT {
                left: btn_rc.left + scale(10, self.dpi),
                top: btn_rc.top + scale(3, self.dpi),
                right: btn_rc.right - scale(34, self.dpi),
                bottom: btn_rc.top + scale(24, self.dpi),
            },
            self.fonts.caption,
            TEXT_MUTED,
            windows_sys::Win32::Graphics::Gdi::DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
        );
        draw_text(
            dc,
            "开机启动 · 全局快捷键 · 重复启动 · 配置和数据目录",
            RECT {
                left: btn_rc.left + scale(10, self.dpi),
                top: btn_rc.top + scale(22, self.dpi),
                right: btn_rc.right - scale(34, self.dpi),
                bottom: btn_rc.bottom - scale(2, self.dpi),
            },
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER,
        );
        draw_text(
            dc,
            "›",
            RECT {
                left: btn_rc.right - scale(26, self.dpi),
                top: btn_rc.top,
                right: btn_rc.right - scale(8, self.dpi),
                bottom: btn_rc.bottom,
            },
            self.fonts.title,
            TEXT_MUTED,
            DT_SINGLELINE | DT_VCENTER | windows_sys::Win32::Graphics::Gdi::DT_CENTER,
        );

        buf.present(hdc);
    }

    fn draw_pill(
        &self,
        hdc: HDC,
        right_x: i32,
        top: i32,
        height: i32,
        text: &str,
        fg: u32,
    ) -> i32 {
        let pad_x = scale(7, self.dpi);
        let text_w = measure_text_width(hdc, text, self.fonts.badge);
        let pill_w = (text_w + pad_x * 2).min(scale(160, self.dpi));
        let rect = RECT {
            left: right_x - pill_w,
            top,
            right: right_x,
            bottom: top + height,
        };
        fill_round_rect(hdc, rect, scale(5, self.dpi), BG_BADGE, None);
        draw_text(
            hdc,
            text,
            rect,
            self.fonts.badge,
            fg,
            DT_SINGLELINE
                | DT_VCENTER
                | DT_END_ELLIPSIS
                | windows_sys::Win32::Graphics::Gdi::DT_CENTER,
        );
        pill_w
    }
}

impl Drop for MainWindowState {
    fn drop(&mut self) {
        if !self.search_bg_brush.is_null() {
            // SAFETY: 释放由本结构体创建的背景画刷。
            unsafe {
                DeleteObject(self.search_bg_brush as _);
            }
        }
    }
}

thread_local! {
    static MAIN_STATE: RefCell<Option<MainWindowState>> = const { RefCell::new(None) };
}

pub fn ensure_created(icon: HICON) -> Result<(), String> {
    if MAIN_STATE.with(|slot| slot.borrow().is_some()) {
        return Ok(());
    }
    let class_w = to_wide(CLASS_NAME);
    let title_w = to_wide("PanTools");
    let hinstance = module_handle();

    // SAFETY: 注册固定大小主设置窗口类并创建初始隐藏窗口。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: icon,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_w.as_ptr(),
            hIconSm: icon,
        };
        RegisterClassExW(&wc);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            title_w.as_ptr(),
            style,
            0,
            0,
            CLIENT_W,
            CLIENT_H,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建主设置窗口失败".to_string());
        }

        apply_dwm_rounded_corners(hwnd);

        let dpi = window_dpi(hwnd);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(CLIENT_W, dpi),
            bottom: scale(CLIENT_H, dpi),
        };
        AdjustWindowRectExForDpi(&mut rect, style, 0, 0, dpi);
        let win_w = rect.right - rect.left;
        let win_h = rect.bottom - rect.top;
        MoveWindow(hwnd, 0, 0, win_w, win_h, 0);

        let edit_class = to_wide("EDIT");
        let search_edit = CreateWindowExW(
            0,
            edit_class.as_ptr(),
            ptr::null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            0,
            0,
            100,
            24,
            hwnd,
            ID_SEARCH_EDIT as _,
            hinstance,
            ptr::null(),
        );

        let state = MainWindowState::new(hwnd, search_edit, dpi);
        SendMessageW(search_edit, WM_SETFONT, state.fonts.body as WPARAM, 1);
        set_edit_placeholder(search_edit, "搜索内置工具...");
        install_search_edit_subclass(search_edit);
        state.layout_search_edit();

        MAIN_STATE.with(|slot| {
            *slot.borrow_mut() = Some(state);
        });

        Ok(())
    }
}

pub fn refresh_items(items: Option<Vec<ToolRowItem>>, filtered_indices: Vec<usize>) {
    let hwnd = MAIN_STATE.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(state) = guard.as_mut() {
            state.set_items(items, filtered_indices);
            Some(state.hwnd)
        } else {
            None
        }
    });
    if let Some(hwnd) = hwnd {
        // SAFETY: 标记窗口客户区重绘。
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn current_query() -> String {
    MAIN_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|s| s.query.clone())
            .unwrap_or_default()
    })
}

pub fn show_and_focus() {
    let info = MAIN_STATE.with(|slot| {
        slot.borrow().as_ref().map(|s| {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: 读取窗口当前尺寸用于居中定位。
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(s.hwnd, &mut rc);
            }
            (
                s.hwnd,
                s.search_edit,
                rc.right - rc.left,
                rc.bottom - rc.top,
            )
        })
    });

    if let Some((hwnd, search_edit, win_w, win_h)) = info {
        // SAFETY: 居中显示主设置窗并将焦点交给顶部搜索框。
        unsafe {
            let visible = windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd) != 0;
            if !visible {
                position_on_cursor_monitor(hwnd, win_w, win_h, 0.20);
            }
            super::popup::watch(hwnd);
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(search_edit);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn hwnd() -> HWND {
    MAIN_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|s| s.hwnd)
            .unwrap_or(ptr::null_mut())
    })
}

pub fn destroy() {
    let state = MAIN_STATE.with(|slot| slot.borrow_mut().take());
    if let Some(state) = state {
        super::popup::unwatch(state.hwnd);
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(state.hwnd) };
    }
}

#[test]
fn built_in_tool_icons_follow_rows_when_scrolling_and_filtering() {
    use crate::app::{build_main_window_items, build_registry, config::AppConfig};
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let registry = build_registry();
    let mut cfg = AppConfig::default();
    cfg.ensure_tool_defaults(&registry);
    cfg.tools.get_mut("ai").unwrap().enabled = false;
    let (items, indices) = build_main_window_items(&registry, &cfg, "");
    ensure_created(ptr::null_mut()).unwrap();
    let hwnd = hwnd();
    let mut frame: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetWindowRect(hwnd, &mut frame) };
    let (cw, ch) = MAIN_STATE.with_borrow(|slot| slot.as_ref().unwrap().client_size());
    let extra_w = frame.right - frame.left - cw;
    let extra_h = frame.bottom - frame.top - ch;
    for dpi in [96, 120, 144, 192] {
        let (w, h) = (scale(CLIENT_W, dpi), scale(CLIENT_H, dpi));
        unsafe { MoveWindow(hwnd, 0, 0, w + extra_w, h + extra_h, 0) };
        let mut state = MainWindowState::new(hwnd, ptr::null_mut(), dpi);
        state.set_items(Some(items.clone()), indices.clone());
        let screen = unsafe { GetDC(hwnd) };
        let buf = DoubleBuffer::new(screen, w, h).unwrap();
        unsafe { ReleaseDC(hwnd, screen) };
        let sample = |state: &MainWindowState, pos: usize| {
            let row = state.row_rect(state.list_viewport_rect(), pos);
            let icon = ToolIcons::bounds(row, dpi);
            let x = (icon.left + icon.right) / 2;
            let y = (icon.top + icon.bottom) / 2;
            assert_eq!(state.hit_test_row(x, y), Some(pos));
            assert_eq!(state.hit_test_row(row.left - 1, y), None);
            assert_eq!(state.hit_test_row(x, row.bottom), None);
            let item = &state.all_items[state.filtered_indices[pos]];
            let status = if item.enabled { STATUS_ON } else { STATUS_OFF };
            let dot = unsafe {
                GetPixel(
                    buf.hdc,
                    icon.right + scale(1, dpi),
                    icon.bottom - scale(1, dpi),
                )
            };
            assert_eq!(dot, status);
            let colors = ToolIcons::sample(buf.hdc, icon);
            assert!(!colors.is_empty(), "{}", item.id);
            colors
        };
        let mut icons = Vec::new();
        for pos in 0..indices.len() {
            state.selected = Some(pos);
            state.ensure_selected_visible();
            state.paint(buf.hdc);
            let icon = sample(&state, pos);
            assert!(!icons.contains(&icon));
            icons.push(icon);
        }
        let idx = indices.iter().position(|&i| items[i].id == "todo").unwrap();
        let rows = state.all_items.as_ptr();
        state.hovered_row = Some(0);
        state.set_items(None, registry.search("待办管理"));
        state.paint(buf.hdc);
        assert_eq!(state.selected_tool_id(), Some("todo"));
        assert!(state.hovered_row.is_none());
        assert_eq!(sample(&state, 0), icons[idx]);
        state.set_items(None, registry.search(""));
        assert_eq!(state.all_items.as_ptr(), rows);
        assert_eq!(state.selected_tool_id(), Some("todo"));
        let vp = state.list_viewport_rect();
        assert!(state.row_rect(vp, idx).bottom <= vp.bottom);
        state.set_items(None, registry.search("无此工具"));
        assert_eq!(state.scroll_y, 0);
        assert_eq!(state.selected_tool_id(), None);
        assert_eq!(state.hit_test_row(vp.left + 50, vp.top + 20), None);
    }
    destroy();
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            // SAFETY: 在 BeginPaint / EndPaint 范围内完成双缓冲绘制。
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                MAIN_STATE.with(|slot| {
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
            let brush = MAIN_STATE.with(|slot| {
                slot.borrow().as_ref().map(|s| s.search_bg_brush)
            });
            if let Some(brush) = brush {
                // SAFETY: 设置搜索 EDIT 文本前景色与背景色，使其自然融入圆角搜索框。
                unsafe {
                    SetTextColor(edit_hdc, TEXT_PRIMARY);
                    SetBkColor(edit_hdc, BG_WINDOW);
                }
                return brush as LRESULT;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COMMAND => {
            let ctrl_id = (wparam & 0xFFFF) as isize;
            let notify = ((wparam >> 16) & 0xFFFF) as u32;
            if ctrl_id == ID_SEARCH_EDIT && notify == EN_CHANGE {
                let search_edit = MAIN_STATE.with(|slot| {
                    slot.borrow().as_ref().map(|s| s.search_edit)
                });
                if let Some(edit) = search_edit {
                    let new_query = get_window_text(edit);
                    MAIN_STATE.with(|slot| {
                        if let Some(state) = slot.borrow_mut().as_mut() {
                            state.query = new_query;
                            state.scroll_y = 0;
                        }
                    });
                    post_action(AppAction::MainSearchChanged);
                }
            }
            0
        }
        WM_SEARCH_KEY | WM_KEYDOWN => {
            let vk = wparam as u16;
            match vk {
                VK_UP | VK_DOWN => {
                    let changed = MAIN_STATE.with(|slot| {
                        let mut guard = slot.borrow_mut();
                        let Some(state) = guard.as_mut() else {
                            return false;
                        };
                        let len = state.filtered_indices.len();
                        if len == 0 {
                            return false;
                        }
                        let next = match state.selected {
                            None => 0,
                            Some(cur) if vk == VK_DOWN => (cur + 1) % len,
                            Some(cur) => (cur + len - 1) % len,
                        };
                        state.selected = Some(next);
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
                    let target = MAIN_STATE.with(|slot| {
                        slot.borrow().as_ref().and_then(|s| s.selected_tool_id())
                    });
                    if let Some(id) = target {
                        post_action(AppAction::OpenToolConfig(id.to_owned()));
                    }
                    0
                }
                VK_ESCAPE => {
                    destroy();
                    0
                }
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (need_redraw, need_track) = MAIN_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return (false, false);
                };
                let new_row = state.hit_test_row(x, y);
                let new_footer = pt_in_rect(state.footer_rect(), x, y);
                let new_clear = !state.query.is_empty() && pt_in_rect(state.clear_button_rect(), x, y);
                let redraw = new_row != state.hovered_row
                    || new_footer != state.hovered_footer
                    || new_clear != state.hovered_clear;
                state.hovered_row = new_row;
                state.hovered_footer = new_footer;
                state.hovered_clear = new_clear;
                let track = !state.tracking_mouse;
                if track {
                    state.tracking_mouse = true;
                }
                (redraw, track)
            });
            if need_track {
                // SAFETY: 订阅鼠标移出窗口事件，及时清除悬停高亮。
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
            if need_redraw {
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            MAIN_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.tracking_mouse = false;
                    state.hovered_row = None;
                    state.hovered_footer = false;
                    state.hovered_clear = false;
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = MAIN_STATE.with(|slot| {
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
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            enum ClickHit {
                ClearSearch(HWND),
                FocusSearch(HWND),
                Footer,
                Row,
                None,
            }
            let hit = MAIN_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return ClickHit::None;
                };
                if !state.query.is_empty() && pt_in_rect(state.clear_button_rect(), x, y) {
                    return ClickHit::ClearSearch(state.search_edit);
                }
                if pt_in_rect(state.search_box_rect(), x, y) {
                    return ClickHit::FocusSearch(state.search_edit);
                }
                if pt_in_rect(state.footer_rect(), x, y) {
                    return ClickHit::Footer;
                }
                if let Some(pos) = state.hit_test_row(x, y) {
                    state.selected = Some(pos);
                    return ClickHit::Row;
                }
                ClickHit::None
            });
            match hit {
                ClickHit::ClearSearch(edit) => {
                    set_window_text(edit, "");
                    unsafe {
                        SetFocus(edit);
                    }
                }
                ClickHit::FocusSearch(edit) => unsafe {
                    SetFocus(edit);
                },
                ClickHit::Footer => post_action(AppAction::OpenAppConfig),
                ClickHit::Row => unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                },
                ClickHit::None => {}
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let target = MAIN_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let state = guard.as_mut()?;
                let pos = state.hit_test_row(x, y)?;
                state.selected = Some(pos);
                state.selected_tool_id()
            });
            if let Some(id) = target {
                post_action(AppAction::OpenToolConfig(id.to_owned()));
            }
            0
        }
        WM_ACTIVATE if wparam as u16 as u32 == WA_INACTIVE => {
            super::popup::deactivated(hwnd, lparam);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SIZE if wparam as u32 == SIZE_MINIMIZED => {
            unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
            0
        }
        WM_CLOSE => {
            // 托盘由独立宿主维护，关闭设置窗可直接回收控件和字体。
            destroy();
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
