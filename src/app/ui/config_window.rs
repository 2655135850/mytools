use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_PATH_ELLIPSIS, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DeleteObject, EndPaint, GetMonitorInfoW, HBRUSH, HDC, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, SetFocus, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CB_GETCOUNT, CB_SHOWDROPDOWN, CBN_DROPDOWN, CBN_EDITCHANGE, CBN_SELCHANGE, CBS_AUTOHSCROLL,
    CBS_DROPDOWN, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    EN_CHANGE, ES_AUTOHSCROLL, GetClientRect, GetForegroundWindow, GetWindowRect, HICON, IDC_ARROW,
    IsChild, IsWindowVisible, KillTimer, LoadCursorW, MoveWindow, PostMessageW, RegisterClassExW,
    SW_HIDE, SW_RESTORE, SW_SHOW, SendMessageW, SetForegroundWindow, SetTimer, ShowWindow,
    WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WM_SETFONT, WM_SYSCHAR, WM_SYSKEYDOWN, WM_TIMER, WM_XBUTTONDOWN, WNDCLASSEXW,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE, WS_VSCROLL,
};

use super::choices;
use crate::app::hotkey::{
    MouseButtonKind, ParsedHotkey, ParsedMouseTrigger, format_trigger_for_display, is_modifier_vk,
    vk_to_name,
};
use crate::app::module::{ChoiceKey, SelectOption, SettingKind, SettingSpec, SettingValue};
use crate::app::theme::{
    ACCENT, ACCENT_HOVER, ACCENT_TEXT, BG_DANGER, BG_HOVER, BG_SURFACE, BG_WINDOW, BORDER_FOCUS,
    BORDER_LIGHT, BORDER_STRONG, DoubleBuffer, FontSet, SCROLLBAR_THUMB, TEXT_DANGER, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY, draw_line, draw_text, draw_toggle, fill_rect, fill_round_rect,
    pt_in_rect, scale,
};
use crate::app::ui::{
    apply_dwm_rounded_corners, get_window_text, module_handle, open_directory_in_explorer,
    position_on_cursor_monitor, set_edit_placeholder, set_window_text, to_wide, window_dpi,
};
use crate::app::{AppAction, post_action};

const CLASS_NAME: &str = "PanToolsUnifiedConfigWindow";
const TIMER_RECORD_RHOLD: usize = 7101;
const RECORD_RHOLD_MS: u32 = 280;

const WINDOW_STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
const CLIENT_W: i32 = 450;
// 工具配置沿用固定高度，本体配置按内容和显示器工作区调整。
const CLIENT_H: i32 = 520;
const HEADER_H: i32 = 64;
const FOOTER_H: i32 = 64;

/// 统一配置窗口当前正在编辑的目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigTarget {
    AppCore,
    Tool(String),
}

struct RowLayout {
    spec_idx: usize,
    row_rect: RECT,
    primary_ctrl: RECT,
    secondary_ctrl: Option<RECT>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTarget {
    None,
    RowPrimary(usize),
    RowSecondary(usize),
    ResetBtn,
    CancelBtn,
    SaveBtn,
}

struct ConfigWindowState {
    hwnd: HWND,
    dpi: u32,
    fonts: FontSet,
    edit_bg_brush: HBRUSH,
    target: Option<ConfigTarget>,
    title: String,
    subtitle: String,
    specs: Vec<SettingSpec>,
    values: BTreeMap<String, SettingValue>,
    text_edits: BTreeMap<String, HWND>,
    choices: BTreeMap<usize, choices::Choices>,
    expand_when_ready: Option<usize>,
    recording_key: Option<String>,
    recording_allow_mouse: bool,
    recording_rdown_mods: Option<u32>,
    suppress_next_syschar: bool,
    suppress_next_rbutton_up: bool,
    status_message: Option<(String, bool)>,
    scroll_y: i32,
    hover: HoverTarget,
    tracking_mouse: bool,
}

impl ConfigWindowState {
    fn new(hwnd: HWND, dpi: u32) -> Self {
        // SAFETY: 创建文本框背景画刷，在 Drop 中释放。
        let edit_bg_brush = unsafe { CreateSolidBrush(BG_WINDOW) };
        Self {
            hwnd,
            dpi,
            fonts: FontSet::new(dpi),
            edit_bg_brush,
            target: None,
            title: String::new(),
            subtitle: String::new(),
            specs: Vec::new(),
            values: BTreeMap::new(),
            text_edits: BTreeMap::new(),
            choices: BTreeMap::new(),
            expand_when_ready: None,
            recording_key: None,
            recording_allow_mouse: false,
            recording_rdown_mods: None,
            suppress_next_syschar: false,
            suppress_next_rbutton_up: false,
            status_message: None,
            scroll_y: 0,
            hover: HoverTarget::None,
            tracking_mouse: false,
        }
    }

    fn clear_text_edits(&mut self) {
        self.choices.clear();
        self.expand_when_ready = None;
        for edit_hwnd in self.text_edits.values().copied() {
            if !edit_hwnd.is_null() {
                // SAFETY: 销毁当前配置窗创建的子 EDIT 控件。
                unsafe {
                    DestroyWindow(edit_hwnd);
                }
            }
        }
        self.text_edits.clear();
    }

    fn load(
        &mut self,
        target: ConfigTarget,
        title: String,
        subtitle: String,
        specs: Vec<SettingSpec>,
        values: BTreeMap<String, SettingValue>,
    ) {
        self.clear_text_edits();
        self.target = Some(target);
        self.title = title;
        self.subtitle = subtitle;
        self.specs = specs;
        self.values = values;
        self.recording_key = None;
        self.recording_allow_mouse = false;
        self.recording_rdown_mods = None;
        self.suppress_next_syschar = false;
        self.suppress_next_rbutton_up = false;
        self.status_message = None;
        self.scroll_y = 0;
        self.hover = HoverTarget::None;
        self.fit_window();

        let edit_class = to_wide("EDIT");
        let combo_class = to_wide("COMBOBOX");
        let hinstance = module_handle();
        for (idx, spec) in self.specs.iter().enumerate() {
            if matches!(spec.kind, SettingKind::Unavailable) {
                self.values.remove(spec.key);
                continue;
            }
            if let SettingKind::Text { .. }
            | SettingKind::Secret
            | SettingKind::EditableSelect { .. } = spec.kind
            {
                let combo = matches!(spec.kind, SettingKind::EditableSelect { .. });
                let (style, placeholder) = match spec.kind {
                    SettingKind::Text { placeholder } => (ES_AUTOHSCROLL as u32, placeholder),
                    SettingKind::EditableSelect { .. } => (
                        WS_VSCROLL | (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32,
                        match &spec.default {
                            SettingValue::Text(s) => s.as_str(),
                            _ => "",
                        },
                    ),
                    _ => (
                        (windows_sys::Win32::UI::WindowsAndMessaging::ES_PASSWORD | ES_AUTOHSCROLL)
                            as u32,
                        "粘贴 API Key",
                    ),
                };
                // SAFETY: 文本和可编辑下拉框均由配置窗持有，保持原生输入法支持。
                unsafe {
                    let edit = CreateWindowExW(
                        0,
                        if combo {
                            combo_class.as_ptr()
                        } else {
                            edit_class.as_ptr()
                        },
                        ptr::null(),
                        WS_CHILD | WS_VISIBLE | style,
                        0,
                        0,
                        100,
                        24,
                        self.hwnd,
                        (400 + idx) as isize as _,
                        hinstance,
                        ptr::null(),
                    );
                    if !edit.is_null() {
                        SendMessageW(edit, WM_SETFONT, self.fonts.body as WPARAM, 1);
                        if combo {
                            choices::setup(edit, self.dpi, placeholder);
                        } else {
                            set_edit_placeholder(edit, placeholder);
                        }
                        if let Some(SettingValue::Text(v)) = self.values.get(spec.key) {
                            set_window_text(edit, v);
                        }
                        self.text_edits.insert(spec.key.to_string(), edit);
                    }
                }
            }
        }

        self.sync_text_edit_positions();
    }

    fn refresh_choices(&mut self, idx: usize) {
        let SettingKind::EditableSelect { secret_key, fetch } = self.specs[idx].kind else {
            return;
        };
        let Some(&edit) = self.text_edits.get(secret_key) else {
            return;
        };
        let Some(ConfigTarget::Tool(id)) = &self.target else {
            return;
        };
        self.expand_when_ready = Some(idx);
        let list = self.choices.entry(idx).or_default();
        if list.busy() {
            return;
        }
        let input = get_window_text(edit);
        let key = match input.trim() {
            crate::app::config::SECRET_MASK => {
                let saved = crate::app::tool_config(id)
                    .and_then(|cfg| cfg.settings.get(secret_key)?.as_str().map(str::to_owned))
                    .unwrap_or_default();
                ChoiceKey::Saved(saved)
            }
            value => ChoiceKey::Entered(value.to_owned()),
        };
        list.start(self.hwnd, idx, key, fetch);
    }

    fn clear_choices(&mut self, changed: Option<HWND>) {
        self.expand_when_ready = None;
        for (idx, spec) in self.specs.iter().enumerate() {
            if let SettingKind::EditableSelect { secret_key, .. } = spec.kind
                && changed.is_none_or(|edit| self.text_edits.get(secret_key) == Some(&edit))
                && self.choices.remove(&idx).is_some()
                && let Some(&combo) = self.text_edits.get(spec.key)
            {
                choices::replace_options(combo, &[]);
            }
        }
    }

    fn collect_values_with_edits(&self) -> BTreeMap<String, SettingValue> {
        let mut out = self.values.clone();
        for (key, &edit_hwnd) in &self.text_edits {
            out.insert(key.clone(), SettingValue::Text(get_window_text(edit_hwnd)));
        }
        out
    }

    fn path_target(&self, idx: usize) -> Option<PathBuf> {
        let spec = self.specs.get(idx)?;
        let SettingValue::ReadOnlyPath(file) = self.values.get(spec.key).unwrap_or(&spec.default)
        else {
            return None;
        };
        let path = Path::new(file);
        path.is_absolute().then(|| path.to_path_buf())
    }

    fn fit_window(&mut self) {
        let dpi = window_dpi(self.hwnd);
        if dpi != self.dpi {
            self.dpi = dpi;
            self.fonts = FontSet::new(dpi);
        }
        let core = self.target == Some(ConfigTarget::AppCore);
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: scale(CLIENT_W, dpi),
            bottom: if core {
                scale(HEADER_H, dpi) + self.compute_rows().1 + scale(FOOTER_H, dpi)
            } else {
                scale(CLIENT_H, dpi)
            },
        };
        // 在创建子控件之前调整窗口。切换页面时保留位置，小屏用原有滚动区。
        unsafe {
            AdjustWindowRectExForDpi(&mut frame, WINDOW_STYLE, 0, 0, dpi);
            let mut current: RECT = std::mem::zeroed();
            GetWindowRect(self.hwnd, &mut current);
            let mut height = frame.bottom - frame.top;
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(monitor, &mut info) != 0 {
                let work = info.rcWork;
                if core {
                    height = height.min(work.bottom - work.top);
                }
                current.top = current.top.clamp(work.top, (work.bottom - height).max(work.top));
            }
            MoveWindow(self.hwnd, current.left, current.top, frame.right - frame.left, height, 0);
        }
    }

    fn client_size(&self) -> (i32, i32) {
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: scale(CLIENT_W, self.dpi),
            bottom: scale(CLIENT_H, self.dpi),
        };
        // SAFETY: 读取客户区尺寸。
        unsafe {
            GetClientRect(self.hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
    }

    fn body_viewport(&self) -> RECT {
        let (w, h) = self.client_size();
        let top = scale(HEADER_H, self.dpi);
        let bottom = (h - scale(FOOTER_H, self.dpi)).max(top);
        RECT {
            left: 0,
            top,
            right: w,
            bottom,
        }
    }

    fn row_height_for(&self, kind: &SettingKind) -> i32 {
        match kind {
            SettingKind::Unavailable
            | SettingKind::Toggle
            | SettingKind::Hotkey { .. }
            | SettingKind::Select { .. } => {
                let height = if self.target == Some(ConfigTarget::AppCore) { 62 } else { 72 };
                scale(height, self.dpi)
            }
            SettingKind::Text { .. }
            | SettingKind::Secret
            | SettingKind::EditableSelect { .. }
            | SettingKind::ReadOnlyPath => scale(92, self.dpi),
        }
    }

    fn compute_rows(&self) -> (Vec<RowLayout>, i32) {
        let vp = self.body_viewport();
        let pad_x = scale(16, self.dpi);
        let (gap, pad_y) = if self.target == Some(ConfigTarget::AppCore) {
            (scale(6, self.dpi), scale(8, self.dpi))
        } else {
            (scale(8, self.dpi), scale(12, self.dpi))
        };
        let mut y = vp.top + pad_y - self.scroll_y;
        let mut content_h = pad_y;
        let mut rows = Vec::with_capacity(self.specs.len());

        for (idx, spec) in self.specs.iter().enumerate() {
            let h = self.row_height_for(&spec.kind);
            let row_rect = RECT {
                left: pad_x,
                top: y,
                right: vp.right - pad_x,
                bottom: y + h,
            };

            let (primary_ctrl, secondary_ctrl) = match spec.kind {
                SettingKind::Toggle => {
                    let tw = scale(42, self.dpi);
                    let th = scale(24, self.dpi);
                    let top = row_rect.top + (h - th) / 2;
                    let toggle = RECT {
                        left: row_rect.right - scale(14, self.dpi) - tw,
                        top,
                        right: row_rect.right - scale(14, self.dpi),
                        bottom: top + th,
                    };
                    (toggle, None)
                }
                SettingKind::Hotkey { .. } => {
                    let ctrl_h = scale(30, self.dpi);
                    let top = row_rect.top + (h - ctrl_h) / 2;
                    let clear_w = scale(26, self.dpi);
                    let clear_rc = RECT {
                        left: row_rect.right - scale(12, self.dpi) - clear_w,
                        top,
                        right: row_rect.right - scale(12, self.dpi),
                        bottom: top + ctrl_h,
                    };
                    let pill_w = scale(142, self.dpi);
                    let pill_rc = RECT {
                        left: clear_rc.left - scale(6, self.dpi) - pill_w,
                        top,
                        right: clear_rc.left - scale(6, self.dpi),
                        bottom: top + ctrl_h,
                    };
                    (pill_rc, Some(clear_rc))
                }
                SettingKind::Select { .. } | SettingKind::Unavailable => {
                    let ctrl_h = scale(30, self.dpi);
                    let ctrl_w = scale(150, self.dpi);
                    let top = row_rect.top + (h - ctrl_h) / 2;
                    (
                        RECT {
                            left: row_rect.right - scale(14, self.dpi) - ctrl_w,
                            top,
                            right: row_rect.right - scale(14, self.dpi),
                            bottom: top + ctrl_h,
                        },
                        None,
                    )
                }
                SettingKind::Text { .. }
                | SettingKind::Secret
                | SettingKind::EditableSelect { .. } => {
                    let box_h = scale(30, self.dpi);
                    let mut box_rc = RECT {
                        left: row_rect.left + scale(12, self.dpi),
                        top: row_rect.bottom - scale(10, self.dpi) - box_h,
                        right: row_rect.right - scale(12, self.dpi),
                        bottom: row_rect.bottom - scale(10, self.dpi),
                    };
                    if matches!(spec.kind, SettingKind::EditableSelect { .. }) {
                        let refresh = RECT {
                            left: box_rc.right - scale(70, self.dpi),
                            ..box_rc
                        };
                        box_rc.right = refresh.left - scale(8, self.dpi);
                        (box_rc, Some(refresh))
                    } else {
                        (box_rc, None)
                    }
                }
                SettingKind::ReadOnlyPath => {
                    let btn_w = scale(74, self.dpi);
                    let ctrl_h = scale(28, self.dpi);
                    let bottom = row_rect.bottom - scale(10, self.dpi);
                    let btn_rc = RECT {
                        left: row_rect.right - scale(12, self.dpi) - btn_w,
                        top: bottom - ctrl_h,
                        right: row_rect.right - scale(12, self.dpi),
                        bottom,
                    };
                    let path_rc = RECT {
                        left: row_rect.left + scale(12, self.dpi),
                        top: bottom - ctrl_h,
                        right: btn_rc.left - scale(8, self.dpi),
                        bottom,
                    };
                    (btn_rc, Some(path_rc))
                }
            };

            rows.push(RowLayout {
                spec_idx: idx,
                row_rect,
                primary_ctrl,
                secondary_ctrl,
            });
            y += h + gap;
            content_h += h + gap;
        }

        content_h += pad_y;
        (rows, content_h)
    }

    fn max_scroll(&self) -> i32 {
        let vp = self.body_viewport();
        let (_, content_h) = self.compute_rows();
        (content_h - (vp.bottom - vp.top)).max(0)
    }

    fn clamp_scroll(&mut self) {
        self.scroll_y = self.scroll_y.clamp(0, self.max_scroll());
    }

    fn sync_text_edit_positions(&self) {
        if self.text_edits.is_empty() {
            return;
        }
        let vp = self.body_viewport();
        let (rows, _) = self.compute_rows();
        for row in rows {
            let spec = &self.specs[row.spec_idx];
            if let Some(&edit_hwnd) = self.text_edits.get(spec.key) {
                let box_rc = row.primary_ctrl;
                let visible = box_rc.top >= vp.top && box_rc.bottom <= vp.bottom;
                // SAFETY: 按滚动位置同步嵌入文本框的位置与可见性。
                unsafe {
                    if visible && matches!(spec.kind, SettingKind::EditableSelect { .. }) {
                        choices::position(edit_hwnd, box_rc, self.dpi);
                        ShowWindow(edit_hwnd, SW_SHOW);
                    } else if visible {
                        let pad_x = scale(8, self.dpi);
                        let edit_h = scale(20, self.dpi);
                        let top = box_rc.top + ((box_rc.bottom - box_rc.top) - edit_h) / 2;
                        MoveWindow(
                            edit_hwnd,
                            box_rc.left + pad_x,
                            top,
                            (box_rc.right - box_rc.left - pad_x * 2).max(40),
                            edit_h,
                            1,
                        );
                        ShowWindow(edit_hwnd, SW_SHOW);
                    } else {
                        ShowWindow(edit_hwnd, SW_HIDE);
                    }
                }
            }
        }
    }

    fn footer_buttons(&self) -> (RECT, RECT, RECT) {
        let (w, h) = self.client_size();
        let footer_top = h - scale(FOOTER_H, self.dpi);
        let btn_h = scale(34, self.dpi);
        let top = footer_top + (scale(FOOTER_H, self.dpi) - btn_h) / 2;

        let save_w = scale(76, self.dpi);
        let cancel_w = scale(68, self.dpi);
        let reset_w = scale(78, self.dpi);

        let save_rc = RECT {
            left: w - scale(16, self.dpi) - save_w,
            top,
            right: w - scale(16, self.dpi),
            bottom: top + btn_h,
        };
        let cancel_rc = RECT {
            left: save_rc.left - scale(8, self.dpi) - cancel_w,
            top,
            right: save_rc.left - scale(8, self.dpi),
            bottom: top + btn_h,
        };
        let reset_rc = RECT {
            left: scale(16, self.dpi),
            top,
            right: scale(16, self.dpi) + reset_w,
            bottom: top + btn_h,
        };
        (reset_rc, cancel_rc, save_rc)
    }

    fn hit_test(&self, x: i32, y: i32) -> HoverTarget {
        let (reset_rc, cancel_rc, save_rc) = self.footer_buttons();
        if pt_in_rect(save_rc, x, y) {
            return HoverTarget::SaveBtn;
        }
        if pt_in_rect(cancel_rc, x, y) {
            return HoverTarget::CancelBtn;
        }
        if pt_in_rect(reset_rc, x, y) {
            return HoverTarget::ResetBtn;
        }

        let vp = self.body_viewport();
        if !pt_in_rect(vp, x, y) {
            return HoverTarget::None;
        }

        let (rows, _) = self.compute_rows();
        for row in rows {
            if row.row_rect.bottom < vp.top || row.row_rect.top > vp.bottom {
                continue;
            }
            if matches!(self.specs[row.spec_idx].kind, SettingKind::Unavailable) {
                continue;
            }
            if pt_in_rect(row.primary_ctrl, x, y) {
                return HoverTarget::RowPrimary(row.spec_idx);
            }
            if let Some(sec) = row.secondary_ctrl
                && pt_in_rect(sec, x, y)
            {
                return HoverTarget::RowSecondary(row.spec_idx);
            }
        }
        HoverTarget::None
    }

    fn selected_value(&self, idx: usize) -> &str {
        let spec = &self.specs[idx];
        match (self.values.get(spec.key), &spec.default) {
            (Some(SettingValue::Select(value)), _) | (_, SettingValue::Select(value)) => value,
            _ => "",
        }
    }

    fn stop_recording(&mut self) {
        if self.recording_key.take().is_some() {
            self.status_message = None;
            unsafe { KillTimer(self.hwnd, TIMER_RECORD_RHOLD) };
        }
        self.recording_allow_mouse = false;
        self.recording_rdown_mods = None;
    }

    fn paint(&self, hdc: HDC) {
        let (w, h) = self.client_size();
        let Some(buf) = DoubleBuffer::new(hdc, w, h) else {
            return;
        };
        let dc = buf.hdc;

        // 背景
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

        // 中部滚动设置项
        let vp = self.body_viewport();
        let (rows, content_h) = self.compute_rows();
        for row in &rows {
            if row.row_rect.bottom < vp.top || row.row_rect.top > vp.bottom {
                continue;
            }
            let spec = &self.specs[row.spec_idx];
            fill_round_rect(
                dc,
                row.row_rect,
                scale(8, self.dpi),
                BG_SURFACE,
                Some(BORDER_LIGHT),
            );

            let text_right = match spec.kind {
                SettingKind::Unavailable
                | SettingKind::Toggle
                | SettingKind::Hotkey { .. }
                | SettingKind::Select { .. } => {
                    row.primary_ctrl.left - scale(10, self.dpi)
                }
                SettingKind::Text { .. }
                | SettingKind::Secret
                | SettingKind::EditableSelect { .. }
                | SettingKind::ReadOnlyPath => row.row_rect.right - scale(12, self.dpi),
            };
            let text_left = row.row_rect.left + scale(14, self.dpi);

            draw_text(
                dc,
                spec.label,
                RECT {
                    left: text_left,
                    top: row.row_rect.top + scale(12, self.dpi),
                    right: text_right.max(text_left + scale(60, self.dpi)),
                    bottom: row.row_rect.top + scale(34, self.dpi),
                },
                self.fonts.body_bold,
                TEXT_PRIMARY,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            let (description, desc_color) = self
                .choices
                .get(&row.spec_idx)
                .and_then(|list| list.hint.as_ref())
                .map(|(hint, error)| {
                    (
                        hint.as_str(),
                        if *error { TEXT_DANGER } else { TEXT_SECONDARY },
                    )
                })
                .unwrap_or((spec.description, TEXT_SECONDARY));
            draw_text(
                dc,
                description,
                RECT {
                    left: text_left,
                    top: row.row_rect.top + scale(34, self.dpi),
                    right: text_right.max(text_left + scale(60, self.dpi)),
                    bottom: row.row_rect.top + scale(54, self.dpi),
                },
                self.fonts.caption,
                desc_color,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );

            // 按控件类型渲染
            let val = self.values.get(spec.key).unwrap_or(&spec.default);
            match &spec.kind {
                SettingKind::Unavailable => {
                    if let SettingValue::Text(status) = val {
                        draw_text(
                            dc, status, row.primary_ctrl, self.fonts.caption, TEXT_SECONDARY,
                            DT_RIGHT | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                SettingKind::Toggle => {
                    let on = matches!(val, SettingValue::Bool(true));
                    draw_toggle(dc, row.primary_ctrl, on, self.dpi);
                }
                SettingKind::Hotkey { allow_mouse } => {
                    let is_recording = self.recording_key.as_deref() == Some(spec.key);
                    let hk_raw = match val {
                        SettingValue::Hotkey(s) => s.as_str(),
                        _ => "",
                    };
                    let hk_display = format_trigger_for_display(hk_raw);
                    let display = if is_recording {
                        if *allow_mouse {
                            "请按按键/侧键..."
                        } else {
                            "请按组合键..."
                        }
                    } else if hk_display.is_empty() {
                        "未设置"
                    } else {
                        hk_display.as_str()
                    };
                    let hovered = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    fill_round_rect(
                        dc,
                        row.primary_ctrl,
                        scale(6, self.dpi),
                        if hovered { BG_HOVER } else { BG_WINDOW },
                        Some(if is_recording {
                            BORDER_FOCUS
                        } else {
                            BORDER_STRONG
                        }),
                    );
                    draw_text(
                        dc,
                        display,
                        row.primary_ctrl,
                        self.fonts.caption,
                        if is_recording {
                            ACCENT
                        } else if hk_display.is_empty() {
                            TEXT_MUTED
                        } else {
                            TEXT_PRIMARY
                        },
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                    );

                    if let Some(clear_rc) = row.secondary_ctrl {
                        let clr_hover = self.hover == HoverTarget::RowSecondary(row.spec_idx);
                        fill_round_rect(
                            dc,
                            clear_rc,
                            scale(6, self.dpi),
                            if clr_hover { BG_HOVER } else { BG_WINDOW },
                            Some(BORDER_LIGHT),
                        );
                        draw_text(
                            dc,
                            "×",
                            clear_rc,
                            self.fonts.body,
                            if hk_display.is_empty() {
                                TEXT_MUTED
                            } else {
                                TEXT_SECONDARY
                            },
                            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                SettingKind::Select { options } => {
                    let value = self.selected_value(row.spec_idx);
                    let label = options
                        .iter()
                        .find(|o| o.value == value)
                        .map_or(value, |o| o.label);
                    let hovered = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    draw_select(dc, row.primary_ctrl, label, hovered, self.dpi, &self.fonts);
                }
                SettingKind::EditableSelect { .. } => {
                    if let Some(btn) = row.secondary_ctrl {
                        let pending = self
                            .choices
                            .get(&row.spec_idx)
                            .is_some_and(choices::Choices::busy);
                        let hovered = self.hover == HoverTarget::RowSecondary(row.spec_idx);
                        fill_round_rect(
                            dc,
                            btn,
                            scale(6, self.dpi),
                            if hovered && !pending {
                                BG_HOVER
                            } else {
                                BG_WINDOW
                            },
                            Some(BORDER_STRONG),
                        );
                        draw_text(
                            dc,
                            if pending { "刷新中" } else { "刷新" },
                            btn,
                            self.fonts.body,
                            if pending { TEXT_MUTED } else { TEXT_PRIMARY },
                            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                        );
                    }
                }
                SettingKind::Text { .. } | SettingKind::Secret => {
                    fill_round_rect(
                        dc,
                        row.primary_ctrl,
                        scale(6, self.dpi),
                        BG_WINDOW,
                        Some(BORDER_STRONG),
                    );
                }
                SettingKind::ReadOnlyPath => {
                    let path_text = match val {
                        SettingValue::ReadOnlyPath(s) => s.as_str(),
                        _ => "",
                    };
                    if let Some(path_rc) = row.secondary_ctrl {
                        fill_round_rect(
                            dc,
                            path_rc,
                            scale(6, self.dpi),
                            BG_WINDOW,
                            Some(BORDER_LIGHT),
                        );
                        draw_text(
                            dc,
                            path_text,
                            RECT {
                                left: path_rc.left + scale(8, self.dpi),
                                top: path_rc.top,
                                right: path_rc.right - scale(8, self.dpi),
                                bottom: path_rc.bottom,
                            },
                            self.fonts.caption,
                            TEXT_SECONDARY,
                            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_PATH_ELLIPSIS | DT_END_ELLIPSIS,
                        );
                    }
                    let btn_hover = self.hover == HoverTarget::RowPrimary(row.spec_idx);
                    fill_round_rect(
                        dc,
                        row.primary_ctrl,
                        scale(6, self.dpi),
                        if btn_hover { BG_HOVER } else { BG_SURFACE },
                        Some(BORDER_STRONG),
                    );
                    draw_text(
                        dc,
                        "打开目录",
                        row.primary_ctrl,
                        self.fonts.caption,
                        TEXT_PRIMARY,
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                    );
                }
            }
        }

        // 极简滚动条
        let vp_h = (vp.bottom - vp.top).max(1);
        let max_scroll = (content_h - vp_h).max(0);
        if max_scroll > 0 {
            let thumb_h = ((vp_h * vp_h) / content_h.max(vp_h)).max(scale(28, self.dpi));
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

        // 固定顶部标题栏
        let header_h = scale(HEADER_H, self.dpi);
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
        draw_text(
            dc,
            &self.title,
            RECT {
                left: scale(18, self.dpi),
                top: scale(10, self.dpi),
                right: w - scale(18, self.dpi),
                bottom: scale(34, self.dpi),
            },
            self.fonts.title,
            TEXT_PRIMARY,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        draw_text(
            dc,
            &self.subtitle,
            RECT {
                left: scale(18, self.dpi),
                top: scale(35, self.dpi),
                right: w - scale(18, self.dpi),
                bottom: scale(55, self.dpi),
            },
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );

        // 状态/告警条（如有）
        let footer_top = h - scale(FOOTER_H, self.dpi);
        if let Some((msg, is_error)) = &self.status_message {
            let banner_h = scale(26, self.dpi);
            let banner_rc = RECT {
                left: 0,
                top: footer_top - banner_h,
                right: w,
                bottom: footer_top,
            };
            fill_rect(dc, banner_rc, if *is_error { BG_DANGER } else { BG_HOVER });
            draw_line(dc, 0, banner_rc.top, w, banner_rc.top, BORDER_LIGHT);
            draw_text(
                dc,
                msg,
                RECT {
                    left: scale(16, self.dpi),
                    top: banner_rc.top,
                    right: w - scale(16, self.dpi),
                    bottom: banner_rc.bottom,
                },
                self.fonts.caption,
                if *is_error { TEXT_DANGER } else { TEXT_PRIMARY },
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }

        // 固定底部操作栏
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: footer_top,
                right: w,
                bottom: h,
            },
            BG_SURFACE,
        );
        draw_line(dc, 0, footer_top, w, footer_top, BORDER_LIGHT);

        let (reset_rc, cancel_rc, save_rc) = self.footer_buttons();
        // 恢复默认
        if self.hover == HoverTarget::ResetBtn {
            fill_round_rect(dc, reset_rc, scale(6, self.dpi), BG_HOVER, None);
        }
        draw_text(
            dc,
            "恢复默认",
            reset_rc,
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        // 取消
        fill_round_rect(
            dc,
            cancel_rc,
            scale(7, self.dpi),
            if self.hover == HoverTarget::CancelBtn {
                BG_HOVER
            } else {
                BG_SURFACE
            },
            Some(BORDER_STRONG),
        );
        draw_text(
            dc,
            "取消",
            cancel_rc,
            self.fonts.body,
            TEXT_PRIMARY,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
        // 保存
        fill_round_rect(
            dc,
            save_rc,
            scale(7, self.dpi),
            if self.hover == HoverTarget::SaveBtn {
                ACCENT_HOVER
            } else {
                ACCENT
            },
            None,
        );
        draw_text(
            dc,
            "保存",
            save_rc,
            self.fonts.body_bold,
            ACCENT_TEXT,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );

        buf.present(hdc);
    }
}

impl Drop for ConfigWindowState {
    fn drop(&mut self) {
        if !self.edit_bg_brush.is_null() {
            // SAFETY: 释放由本窗口创建的文本框背景画刷。
            unsafe {
                DeleteObject(self.edit_bg_brush as _);
            }
        }
    }
}

thread_local! {
    static CONFIG_STATE: RefCell<Option<ConfigWindowState>> = const { RefCell::new(None) };
}

pub fn ensure_created(icon: HICON) -> Result<(), String> {
    if CONFIG_STATE.with(|slot| slot.borrow().is_some()) {
        return Ok(());
    }
    let class_w = to_wide(CLASS_NAME);
    let title_w = to_wide("设置");
    let hinstance = module_handle();

    // SAFETY: 注册统一极简配置窗口类并创建初始隐藏窗口。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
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

        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            title_w.as_ptr(),
            WINDOW_STYLE,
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
            return Err("创建统一配置窗口失败".to_string());
        }

        apply_dwm_rounded_corners(hwnd);

        // 先移到目标屏再读取 DPI，加载具体页面时计算实际尺寸。
        position_on_cursor_monitor(hwnd, CLIENT_W, CLIENT_H, 0.22);
        let dpi = window_dpi(hwnd);

        CONFIG_STATE.with(|slot| {
            *slot.borrow_mut() = Some(ConfigWindowState::new(hwnd, dpi));
        });

        Ok(())
    }
}

/// 以统一配置窗口样式打开 App 本体设置或指定工具模块配置。
pub fn open(
    target: ConfigTarget,
    window_title: &str,
    header_title: &str,
    header_subtitle: &str,
    specs: Vec<SettingSpec>,
    values: BTreeMap<String, SettingValue>,
) {
    // 复用同一个配置窗口前，先丢弃上一页尚未确认的选项。
    super::select::dismiss();
    let hwnd_opt = CONFIG_STATE.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        if state.recording_key.is_some() {
            state.stop_recording();
            post_action(AppAction::SetHotkeyCapture(false));
        }
        state.load(
            target,
            header_title.to_string(),
            header_subtitle.to_string(),
            specs,
            values,
        );
        Some(state.hwnd)
    });

    if let Some(hwnd) = hwnd_opt {
        set_window_text(hwnd, window_title);
        // SAFETY: 居中显示并聚焦统一配置窗口。
        unsafe {
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetWindowRect(hwnd, &mut rc);
            if IsWindowVisible(hwnd) == 0 {
                position_on_cursor_monitor(hwnd, rc.right - rc.left, rc.bottom - rc.top, 0.22);
            }
            super::popup::watch_with_main(hwnd, super::main_window::hwnd());
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn set_status(message: Option<(String, bool)>) {
    let hwnd = CONFIG_STATE.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        state.status_message = message;
        Some(state.hwnd)
    });
    if let Some(hwnd) = hwnd {
        unsafe {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
}

pub fn destroy() {
    // 先移出线程状态再销毁子控件，避免同步通知重入借用。后台查询的接收端也随之释放。
    let state = CONFIG_STATE.with(|slot| slot.borrow_mut().take());
    if let Some(state) = state {
        super::popup::unwatch(state.hwnd);
        if state.recording_key.is_some() {
            post_action(AppAction::SetHotkeyCapture(false));
        }
        unsafe {
            KillTimer(state.hwnd, TIMER_RECORD_RHOLD);
            DestroyWindow(state.hwnd);
        }
    }
}

pub(crate) fn draw_select(
    dc: HDC,
    rect: RECT,
    label: &str,
    hovered: bool,
    dpi: u32,
    fonts: &FontSet,
) {
    fill_round_rect(
        dc,
        rect,
        scale(6, dpi),
        if hovered { BG_HOVER } else { BG_WINDOW },
        Some(BORDER_STRONG),
    );
    draw_text(
        dc,
        label,
        RECT {
            left: rect.left + scale(10, dpi),
            top: rect.top,
            right: rect.right - scale(22, dpi),
            bottom: rect.bottom,
        },
        fonts.caption,
        TEXT_PRIMARY,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );
    draw_text(
        dc,
        "▾",
        RECT {
            left: rect.right - scale(20, dpi),
            top: rect.top,
            right: rect.right - scale(6, dpi),
            bottom: rect.bottom,
        },
        fonts.caption,
        TEXT_SECONDARY,
        DT_CENTER | DT_SINGLELINE | DT_VCENTER,
    );
}

fn current_modifiers() -> u32 {
    // SAFETY: 查询当前键盘修饰键按下状态。
    unsafe {
        let mut mods = 0u32;
        if (GetKeyState(VK_CONTROL as i32) as u16) & 0x8000 != 0 {
            mods |= MOD_CONTROL;
        }
        if (GetKeyState(VK_MENU as i32) as u16) & 0x8000 != 0 {
            mods |= MOD_ALT;
        }
        if (GetKeyState(VK_SHIFT as i32) as u16) & 0x8000 != 0 {
            mods |= MOD_SHIFT;
        }
        if ((GetKeyState(VK_LWIN as i32) as u16) & 0x8000 != 0)
            || ((GetKeyState(VK_RWIN as i32) as u16) & 0x8000 != 0)
        {
            mods |= MOD_WIN;
        }
        mods
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        choices::READY => {
            let ready = CONFIG_STATE.with_borrow_mut(|slot| {
                let state = slot.as_mut()?;
                let key = state.specs.get(wparam)?.key;
                let combo = *state.text_edits.get(key)?;
                let list = state.choices.get_mut(&wparam)?;
                if list.finish(combo) && state.expand_when_ready == Some(wparam) {
                    state.expand_when_ready = None;
                    Some(combo)
                } else {
                    None
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
                let focus = GetFocus();
                if let Some(combo) = ready
                    && GetForegroundWindow() == hwnd
                    && IsWindowVisible(combo) != 0
                    && (focus == hwnd || focus == combo || IsChild(combo, focus) != 0)
                {
                    SetFocus(combo);
                    SendMessageW(combo, CB_SHOWDROPDOWN, 1, 0);
                }
            }
            0
        }
        WM_COMMAND
            if matches!(
                (wparam >> 16) as u32,
                EN_CHANGE | CBN_EDITCHANGE | CBN_SELCHANGE
            ) =>
        {
            // 加载和恢复默认值也会同步触发 EN_CHANGE，届时列表已由调用方清空。
            CONFIG_STATE.with(|slot| {
                let Ok(mut guard) = slot.try_borrow_mut() else {
                    return;
                };
                if let Some(state) = guard.as_mut()
                    && !state.choices.is_empty()
                {
                    if (wparam >> 16) as u32 == EN_CHANGE {
                        state.clear_choices(Some(lparam as HWND));
                    } else {
                        state.expand_when_ready = None;
                        if let Some(idx) = state
                            .specs
                            .iter()
                            .position(|s| state.text_edits.get(s.key) == Some(&(lparam as HWND)))
                            && let Some(list) = state.choices.get_mut(&idx)
                            && !list.busy()
                        {
                            list.hint = None;
                        }
                    }
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
            });
            0
        }
        WM_COMMAND if (wparam >> 16) as u32 == CBN_DROPDOWN => {
            let combo = lparam as HWND;
            if unsafe { SendMessageW(combo, CB_GETCOUNT, 0, 0) } == 0 {
                CONFIG_STATE.with(|slot| {
                    let Ok(mut guard) = slot.try_borrow_mut() else {
                        return;
                    };
                    let Some(state) = guard.as_mut() else { return };
                    let Some(idx) = state
                        .specs
                        .iter()
                        .position(|s| state.text_edits.get(s.key) == Some(&combo))
                    else {
                        return;
                    };
                    unsafe {
                        PostMessageW(combo, CB_SHOWDROPDOWN, 0, 0);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    state.refresh_choices(idx);
                });
            }
            0
        }
        WM_COMMAND
            if (wparam >> 16) as u32
                == windows_sys::Win32::UI::WindowsAndMessaging::EN_SETFOCUS =>
        {
            let edit = lparam as HWND;
            if !edit.is_null() && get_window_text(edit) == crate::app::config::SECRET_MASK {
                // 已保存的密钥仅显示掩码，聚焦后可直接粘贴新值。
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        edit,
                        windows_sys::Win32::UI::Controls::EM_SETSEL,
                        0,
                        -1,
                    );
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            // SAFETY: 双缓冲绘制统一配置窗口。
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                CONFIG_STATE.with(|slot| {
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
            // 滚动时 MoveWindow 可能同步请求子控件颜色，此时布局仍持有可变借用。
            let brush =
                CONFIG_STATE.with(|slot| slot.try_borrow().ok()?.as_ref().map(|s| s.edit_bg_brush));
            if let Some(brush) = brush {
                // SAFETY: 设置内嵌单行文本框配色。
                unsafe {
                    SetTextColor(edit_hdc, TEXT_PRIMARY);
                    SetBkColor(edit_hdc, BG_WINDOW);
                }
                return brush as LRESULT;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SYSCHAR => {
            // 吞掉刚录制完 Alt+Space 等系统组合键后的 WM_SYSCHAR，避免弹出窗口系统菜单与提示音。
            let swallow = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                if state.recording_key.is_some() || state.suppress_next_syschar {
                    state.suppress_next_syschar = false;
                    true
                } else {
                    false
                }
            });
            if swallow {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam as u32;
            let recording = CONFIG_STATE.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .and_then(|s| s.recording_key.clone())
            });

            if let Some(rec_key) = recording {
                if vk == VK_ESCAPE as u32 {
                    CONFIG_STATE.with(|slot| {
                        if let Some(state) = slot.borrow_mut().as_mut() {
                            state.stop_recording();
                            state.suppress_next_syschar = false;
                        }
                    });
                    post_action(AppAction::SetHotkeyCapture(false));
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    return 0;
                }
                if vk == VK_BACK as u32 || vk == VK_DELETE as u32 {
                    CONFIG_STATE.with(|slot| {
                        if let Some(state) = slot.borrow_mut().as_mut() {
                            state
                                .values
                                .insert(rec_key, SettingValue::Hotkey(String::new()));
                            state.recording_key = None;
                            state.recording_allow_mouse = false;
                            state.recording_rdown_mods = None;
                            state.suppress_next_syschar = false;
                            state.status_message = None;
                        }
                    });
                    unsafe {
                        KillTimer(hwnd, TIMER_RECORD_RHOLD);
                    }
                    post_action(AppAction::SetHotkeyCapture(false));
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    return 0;
                }
                if is_modifier_vk(vk) {
                    return 0;
                }

                let mods = current_modifiers();
                let is_fn_key = (0x70..=0x7B).contains(&vk); // F1-F12
                if vk_to_name(vk).is_some() && (mods != 0 || is_fn_key) {
                    let formatted = ParsedHotkey { modifiers: mods, vk }.format_canonical();
                    CONFIG_STATE.with(|slot| {
                        if let Some(state) = slot.borrow_mut().as_mut() {
                            state.values.insert(rec_key, SettingValue::Hotkey(formatted));
                            state.recording_key = None;
                            state.recording_allow_mouse = false;
                            state.recording_rdown_mods = None;
                            state.suppress_next_syschar = (mods & MOD_ALT) != 0;
                            state.status_message = None;
                        }
                    });
                    unsafe {
                        KillTimer(hwnd, TIMER_RECORD_RHOLD);
                    }
                    post_action(AppAction::SetHotkeyCapture(false));
                } else {
                    CONFIG_STATE.with(|slot| {
                        if let Some(state) = slot.borrow_mut().as_mut() {
                            state.status_message = Some((
                                "快捷键需要搭配 Ctrl / Alt / Shift / Win（或 F1-F12）".to_string(),
                                true,
                            ));
                        }
                    });
                }
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                return 0;
            }

            // 非录制状态快捷键：Ctrl+S 保存，Esc 取消并关闭
            if vk == VK_ESCAPE as u32 {
                destroy();
                return 0;
            }
            if vk == b'S' as u32 && (current_modifiers() & MOD_CONTROL) != 0 {
                trigger_save();
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (redraw, need_track) = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return (false, false);
                };
                let new_hover = state.hit_test(x, y);
                let redraw = new_hover != state.hover;
                state.hover = new_hover;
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
            CONFIG_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.tracking_mouse = false;
                    state.hover = HoverTarget::None;
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                state.expand_when_ready = None;
                let step = scale(42, state.dpi);
                let old = state.scroll_y;
                state.scroll_y -= (delta * step) / 120;
                state.clamp_scroll();
                if state.scroll_y != old {
                    state.sync_text_edit_positions();
                    true
                } else {
                    false
                }
            });
            if changed {
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_MBUTTONDOWN => {
            let captured = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                if !state.recording_allow_mouse {
                    return false;
                }
                let Some(rec_key) = state.recording_key.take() else {
                    return false;
                };
                let trigger = ParsedMouseTrigger {
                    modifiers: current_modifiers(),
                    button: MouseButtonKind::Middle,
                };
                state
                    .values
                    .insert(rec_key, SettingValue::Hotkey(trigger.format_canonical()));
                state.recording_allow_mouse = false;
                state.recording_rdown_mods = None;
                state.status_message = None;
                true
            });
            if captured {
                post_action(AppAction::SetHotkeyCapture(false));
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_XBUTTONDOWN => {
            let xbtn = ((wparam >> 16) & 0xFFFF) as u16;
            let btn_kind = match xbtn {
                1 => Some(MouseButtonKind::X1),
                2 => Some(MouseButtonKind::X2),
                _ => None,
            };
            let captured = if let Some(button) = btn_kind {
                CONFIG_STATE.with(|slot| {
                    let mut guard = slot.borrow_mut();
                    let Some(state) = guard.as_mut() else {
                        return false;
                    };
                    if !state.recording_allow_mouse {
                        return false;
                    }
                    let Some(rec_key) = state.recording_key.take() else {
                        return false;
                    };
                    let trigger = ParsedMouseTrigger {
                        modifiers: current_modifiers(),
                        button,
                    };
                    state
                        .values
                        .insert(rec_key, SettingValue::Hotkey(trigger.format_canonical()));
                    state.recording_allow_mouse = false;
                    state.recording_rdown_mods = None;
                    state.status_message = None;
                    true
                })
            } else {
                false
            };
            if captured {
                post_action(AppAction::SetHotkeyCapture(false));
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                // Win32 规范：处理 WM_XBUTTONDOWN 后返回 TRUE(1) 避免穿透触发后退/前进。
                return 1;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_RBUTTONDOWN => {
            let start_timer = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                if state.recording_key.is_some() && state.recording_allow_mouse {
                    state.recording_rdown_mods = Some(current_modifiers());
                    true
                } else {
                    false
                }
            });
            if start_timer {
                unsafe {
                    SetTimer(hwnd, TIMER_RECORD_RHOLD, RECORD_RHOLD_MS, None);
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER => {
            if wparam == TIMER_RECORD_RHOLD {
                unsafe {
                    KillTimer(hwnd, TIMER_RECORD_RHOLD);
                }
                let captured = CONFIG_STATE.with(|slot| {
                    let mut guard = slot.borrow_mut();
                    let Some(state) = guard.as_mut() else {
                        return false;
                    };
                    let Some(mods) = state.recording_rdown_mods.take() else {
                        return false;
                    };
                    if !state.recording_allow_mouse {
                        return false;
                    }
                    let Some(rec_key) = state.recording_key.take() else {
                        return false;
                    };
                    let trigger = ParsedMouseTrigger {
                        modifiers: mods,
                        button: MouseButtonKind::RightLongPress,
                    };
                    state
                        .values
                        .insert(rec_key, SettingValue::Hotkey(trigger.format_canonical()));
                    state.recording_allow_mouse = false;
                    state.suppress_next_rbutton_up = true;
                    state.status_message = None;
                    true
                });
                if captured {
                    post_action(AppAction::SetHotkeyCapture(false));
                    unsafe {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_RBUTTONUP => {
            let (swallow, short_click_hint) = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return (false, false);
                };
                if state.suppress_next_rbutton_up {
                    state.suppress_next_rbutton_up = false;
                    return (true, false);
                }
                if state.recording_rdown_mods.take().is_some() {
                    state.status_message = Some((
                        "请长按鼠标右键约 0.3 秒以录制“长按鼠标右键”，或直接按侧键/中键/组合键"
                            .to_string(),
                        false,
                    ));
                    return (true, true);
                }
                (false, false)
            });
            if swallow {
                unsafe {
                    KillTimer(hwnd, TIMER_RECORD_RHOLD);
                    if short_click_hint {
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;

            enum ClickOutcome {
                None,
                Redraw,
                RedrawWithCapture(bool),
                Save,
                Cancel,
                RevealFile(PathBuf),
                SelectPopup {
                    key: String,
                    anchor: RECT,
                    options: &'static [SelectOption],
                    current: String,
                    stop_capture: bool,
                },
            }

            let outcome = CONFIG_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return ClickOutcome::None;
                };

                let was_recording = state.recording_key.is_some();
                state.expand_when_ready = None;
                let hit = state.hit_test(x, y);
                match hit {
                    HoverTarget::SaveBtn => {
                        if was_recording {
                            state.stop_recording();
                            post_action(AppAction::SetHotkeyCapture(false));
                        }
                        ClickOutcome::Save
                    }
                    HoverTarget::CancelBtn => ClickOutcome::Cancel,
                    HoverTarget::ResetBtn => {
                        state.clear_choices(None);
                        for spec in &state.specs {
                            if matches!(spec.kind, SettingKind::Unavailable) {
                                continue;
                            }
                            state.values.insert(spec.key.to_string(), spec.default.clone());
                            if let (SettingValue::Text(v), Some(&edit_hwnd)) =
                                (&spec.default, state.text_edits.get(spec.key))
                            {
                                set_window_text(edit_hwnd, v);
                            }
                        }
                        state.stop_recording();
                        state.status_message = Some(("已还原默认值，点击“保存”生效".to_string(), false));
                        if was_recording {
                            ClickOutcome::RedrawWithCapture(false)
                        } else {
                            ClickOutcome::Redraw
                        }
                    }
                    HoverTarget::RowPrimary(idx) => {
                        let key = state.specs[idx].key;
                        match &state.specs[idx].kind {
                            SettingKind::Unavailable => ClickOutcome::None,
                            SettingKind::Toggle => {
                                let value = state.values.get(key).unwrap_or(&state.specs[idx].default);
                                let cur = matches!(value, SettingValue::Bool(true));
                                state.values.insert(key.into(), SettingValue::Bool(!cur));
                                state.stop_recording();
                                state.status_message = None;
                                if was_recording {
                                    ClickOutcome::RedrawWithCapture(false)
                                } else {
                                    ClickOutcome::Redraw
                                }
                            }
                            SettingKind::Hotkey { allow_mouse } => {
                                if state.recording_key.as_deref() == Some(key) {
                                    state.stop_recording();
                                    ClickOutcome::RedrawWithCapture(false)
                                } else {
                                    state.recording_key = Some(key.into());
                                    state.recording_allow_mouse = *allow_mouse;
                                    state.recording_rdown_mods = None;
                                    state.status_message = Some((
                                        if *allow_mouse {
                                            "请按组合键、鼠标侧键/中键，或长按鼠标右键（Esc 取消）"
                                        } else {
                                            "请直接按下目标组合键（Esc 取消，Backspace 清除）"
                                        }
                                        .to_string(),
                                        false,
                                    ));
                                    ClickOutcome::RedrawWithCapture(true)
                                }
                            }
                            SettingKind::Select { options } => {
                                let options = *options;
                                state.stop_recording();
                                ClickOutcome::SelectPopup {
                                    key: key.to_string(),
                                    anchor: state.compute_rows().0[idx].primary_ctrl,
                                    options,
                                    current: state.selected_value(idx).to_owned(),
                                    stop_capture: was_recording,
                                }
                            }
                            SettingKind::ReadOnlyPath => {
                                if was_recording {
                                    state.stop_recording();
                                    post_action(AppAction::SetHotkeyCapture(false));
                                }
                                state.path_target(idx)
                                    .map_or(ClickOutcome::None, ClickOutcome::RevealFile)
                            }
                            SettingKind::Text { .. } | SettingKind::Secret | SettingKind::EditableSelect { .. } => ClickOutcome::None,
                        }
                    }
                    HoverTarget::RowSecondary(idx) => {
                        let key = state.specs[idx].key.to_string();
                        if matches!(state.specs[idx].kind, SettingKind::EditableSelect { .. }) {
                            state.refresh_choices(idx);
                            ClickOutcome::Redraw
                        } else if matches!(state.specs[idx].kind, SettingKind::Hotkey { .. }) {
                            state
                                .values
                                .insert(key, SettingValue::Hotkey(String::new()));
                            state.stop_recording();
                            state.status_message = None;
                            if was_recording {
                                ClickOutcome::RedrawWithCapture(false)
                            } else {
                                ClickOutcome::Redraw
                            }
                        } else {
                            ClickOutcome::None
                        }
                    }
                    HoverTarget::None => {
                        if was_recording {
                            state.stop_recording();
                            ClickOutcome::RedrawWithCapture(false)
                        } else {
                            ClickOutcome::None
                        }
                    }
                }
            });

            match outcome {
                ClickOutcome::None => {}
                ClickOutcome::Redraw => {
                    unsafe {
                        SetFocus(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                ClickOutcome::RedrawWithCapture(active) => {
                    post_action(AppAction::SetHotkeyCapture(active));
                    unsafe {
                        SetFocus(hwnd);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                ClickOutcome::Save => trigger_save(),
                ClickOutcome::Cancel => destroy(),
                ClickOutcome::RevealFile(file) => {
                    if let Err(err) = reveal_setting_file(&file) {
                        super::show_info_message(hwnd, "打开目录", &err);
                    }
                }
                ClickOutcome::SelectPopup {
                    key,
                    anchor,
                    options,
                    current,
                    stop_capture,
                } => {
                    if stop_capture {
                        post_action(AppAction::SetHotkeyCapture(false));
                        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                    }
                    super::select::open(hwnd, anchor, options, &current, move |chosen| {
                        CONFIG_STATE.with_borrow_mut(|slot| {
                            if let Some(state) = slot
                                && state.hwnd == hwnd
                            {
                                state.values.insert(key, SettingValue::Select(chosen.value.into()));
                                state.status_message = None;
                            }
                        });
                        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
                    });
                }
            }
            0
        }
        WM_ACTIVATE if wparam as u16 as u32 == WA_INACTIVE => {
            super::popup::deactivated(hwnd, lparam);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            destroy();
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn reveal_setting_file(file: &Path) -> Result<(), String> {
    if file.is_file() && crate::mouse_actions::reveal(file).is_ok() {
        return Ok(());
    }
    // 未保存过待办时文件可能尚不存在。只保证目录可用，文件仍由各模块写入。
    let dir = file.parent().ok_or("无法确定文件所在目录")?;
    if !dir.is_dir() {
        std::fs::create_dir_all(dir).map_err(|err| format!("无法创建目录：{err}"))?;
    }
    open_directory_in_explorer(dir)
}

fn trigger_save() {
    let payload = CONFIG_STATE.with(|slot| {
        let guard = slot.borrow();
        let state = guard.as_ref()?;
        let target = state.target.clone()?;
        Some((target, state.collect_values_with_edits()))
    });
    if let Some((target, values)) = payload {
        post_action(AppAction::ConfigSaved { target, values });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::config::{
        CoreSettings, app_setting_specs, apply_app_setting_values, extract_app_setting_values,
    };
    use crate::app::module::ToolModule;
    use crate::app::startup::Registration;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ES_PASSWORD, GWL_STYLE, GetWindowLongW};

    const CONFIG_FILE: &str = r"C:\Users\Example\.PanTools\config.json";
    const DATA_FILE: &str = r"C:\Users\Example\.PanTools\tasks.json";

    fn load_core(settings: &CoreSettings, startup: Option<Registration>) {
        ensure_created(ptr::null_mut()).unwrap();
        let path = Path::new(CONFIG_FILE);
        let data = Path::new(DATA_FILE);
        CONFIG_STATE.with_borrow_mut(|slot| {
            slot.as_mut().unwrap().load(
                ConfigTarget::AppCore,
                "App 本体设置".into(),
                String::new(),
                app_setting_specs(path, data, startup),
                extract_app_setting_values(settings, path, data, startup),
            );
        });
    }

    #[test]
    fn core_path_buttons_target_distinct_files_in_the_same_directory() {
        load_core(&CoreSettings::default(), Some(Registration::Current));
        CONFIG_STATE.with_borrow_mut(|slot| {
            let state = slot.as_mut().unwrap();
            assert_eq!(state.specs.len(), 6);
            assert_eq!(state.values["auto_start"], SettingValue::Bool(true));
            let viewport = state.body_viewport();
            state.scroll_y = state.max_scroll();
            let (rows, _) = state.compute_rows();
            assert!(rows[4].primary_ctrl.bottom < rows[5].primary_ctrl.top);
            assert_eq!(rows[4].primary_ctrl.left, rows[5].primary_ctrl.left);
            assert!(rows[5].row_rect.bottom <= viewport.bottom);
            for (idx, key, file) in [(4, "config_path", CONFIG_FILE), (5, "data_path", DATA_FILE)] {
                assert_eq!(state.specs[idx].key, key);
                let button = rows[idx].primary_ctrl;
                assert!(rows[idx].secondary_ctrl.unwrap().right < button.left);
                let hit = state.hit_test(button.left + 5, button.top + 5);
                assert_eq!(hit, HoverTarget::RowPrimary(idx));
                assert_eq!(state.path_target(idx).as_deref(), Some(Path::new(file)));
            }
            state.load(
                ConfigTarget::Tool("test".into()),
                String::new(),
                String::new(),
                Vec::new(),
                BTreeMap::new(),
            );
            assert_eq!(state.client_size().1, scale(CLIENT_H, state.dpi));
            assert_eq!(state.scroll_y, 0);
        });
        destroy();
    }

    #[test]
    fn core_startup_toggle_ends_recording_and_reset_restores_defaults() {
        let settings = CoreSettings::default();
        load_core(&settings, Some(Registration::Off));
        let (hwnd, hotkey, toggle, reset) = CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            let (rows, _) = state.compute_rows();
            (
                state.hwnd,
                rows[1].primary_ctrl,
                rows[0].primary_ctrl,
                state.footer_buttons().0,
            )
        });
        let click = |rect: RECT| {
            let pt = (rect.left + 5) | ((rect.top + 5) << 16);
            unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pt as isize) };
        };
        click(hotkey);
        CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            assert_eq!(state.recording_key.as_deref(), Some("main_window_hotkey"));
            assert!(state.recording_allow_mouse && state.status_message.is_some());
        });
        click(toggle);
        CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            assert!(state.recording_key.is_none() && state.status_message.is_none());
            assert!(!state.recording_allow_mouse && state.recording_rdown_mods.is_none());
            assert_eq!(state.collect_values_with_edits()["auto_start"], SettingValue::Bool(true));
        });
        click(reset);
        CONFIG_STATE.with_borrow(|slot| {
            let values = slot.as_ref().unwrap().collect_values_with_edits();
            assert_eq!(values.len(), 6);
            assert_eq!(values["auto_start"], SettingValue::Bool(false));
            assert_eq!(
                values["config_path"],
                SettingValue::ReadOnlyPath(CONFIG_FILE.into())
            );
            assert_eq!(values["data_path"], SettingValue::ReadOnlyPath(DATA_FILE.into()));
            assert_eq!(values["show_settings_on_relaunch"], SettingValue::Bool(true));
            assert!(values.contains_key("main_window_hotkey"));
            assert!(values.contains_key("quick_launch_hotkey"));
        });
        destroy();
    }

    #[test]
    fn core_records_keyboard_and_both_side_buttons_before_save() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F9;

        let mut settings = CoreSettings::default();
        load_core(&settings, None);
        let (hwnd, main, quick, reset, save) = CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            let (rows, _) = state.compute_rows();
            let disabled = rows[0].primary_ctrl;
            assert_eq!(state.hit_test(disabled.left + 5, disabled.top + 5), HoverTarget::None);
            (
                state.hwnd,
                rows[1].primary_ctrl,
                rows[2].primary_ctrl,
                state.footer_buttons().0,
                state.footer_buttons().2,
            )
        });
        let click = |rect: RECT| {
            let pt = (rect.left + 5) | ((rect.top + 5) << 16);
            unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pt as isize) };
        };
        let next = || crate::app::ACTION_QUEUE.with_borrow_mut(|q| q.pop_front());
        click(reset);
        for (rect, message, param, expected) in [
            (main, WM_KEYDOWN, VK_F9 as usize, "F9"),
            (quick, WM_XBUTTONDOWN, 1 << 16, "MouseX1"),
            (quick, WM_XBUTTONDOWN, 2 << 16, "MouseX2"),
        ] {
            click(rect);
            assert!(matches!(next(), Some(AppAction::SetHotkeyCapture(true))));
            // 只向隐藏的配置窗口发消息，不合成系统输入，也不占用真实按键。
            unsafe { SendMessageW(hwnd, message, param, 0) };
            assert!(matches!(next(), Some(AppAction::SetHotkeyCapture(false))));
            CONFIG_STATE.with_borrow(|slot| {
                let state = slot.as_ref().unwrap();
                assert!(state.recording_key.is_none() && state.status_message.is_none());
                apply_app_setting_values(&mut settings, &state.collect_values_with_edits());
                assert!(settings.main_window_hotkey.ends_with("F9"));
                if message == WM_XBUTTONDOWN {
                    assert!(settings.quick_launch_hotkey.ends_with(expected));
                }
            });
        }
        click(save);
        let Some(AppAction::ConfigSaved {
            target: ConfigTarget::AppCore,
            values,
        }) = next() else {
            panic!("未收到本体设置保存请求");
        };
        assert!(!values.contains_key("auto_start"));
        assert_eq!(
            values,
            extract_app_setting_values(&settings, Path::new(CONFIG_FILE), Path::new(DATA_FILE), None)
        );
        destroy();
    }

    #[test]
    fn hidden_ai_window_masks_secrets_and_clears_edits_on_close() {
        ensure_created(ptr::null_mut()).unwrap();
        let specs = crate::ai::Assistant.config_specs();
        let values = specs
            .iter()
            .map(|s| (s.key.to_string(), s.default.clone()))
            .collect();
        CONFIG_STATE.with_borrow_mut(|slot| {
            let state = slot.as_mut().unwrap();
            state.load(
                ConfigTarget::Tool("ai".into()),
                "AI 助手".into(),
                String::new(),
                specs,
                values,
            );
            assert_eq!(state.text_edits.len(), 4);
            for key in ["openai_key", "deepseek_key"] {
                let edit = state.text_edits[key];
                assert_ne!(unsafe { GetWindowLongW(edit, GWL_STYLE) } & ES_PASSWORD, 0);
                set_window_text(edit, "dummy-text");
            }
            state.scroll_y = state.max_scroll();
            state.sync_text_edit_positions();
            assert_eq!(
                state.collect_values_with_edits()["openai_key"],
                SettingValue::Text("dummy-text".into())
            );
        });
        let edit = CONFIG_STATE.with_borrow(|slot| slot.as_ref().unwrap().text_edits["openai_key"]);
        destroy();
        assert_eq!(unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(edit) }, 0);
        CONFIG_STATE.with_borrow(|slot| assert!(slot.is_none()));
    }

    #[test]
    fn editable_lists_refresh_independently_and_keep_manual_input() {
        use std::time::{Duration, Instant};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CB_SETCURSEL, DispatchMessageW, PM_REMOVE, PeekMessageW,
        };

        ensure_created(ptr::null_mut()).unwrap();
        let mut specs = crate::ai::Assistant.config_specs();
        for spec in &mut specs {
            if let SettingKind::EditableSelect { fetch, .. } = &mut spec.kind {
                *fetch = |key| match key {
                    ChoiceKey::Entered(value) if value == "first-key" => Ok(vec!["first".into()]),
                    ChoiceKey::Entered(value) if value == "second-key" => {
                        Ok(vec!["second".into(), "other".into()])
                    }
                    _ => Err("无有效密钥".into()),
                };
            }
        }
        let values = specs
            .iter()
            .map(|s| (s.key.to_string(), s.default.clone()))
            .collect();
        let (hwnd, a, b, first, second, key, button) = CONFIG_STATE.with_borrow_mut(|slot| {
            let state = slot.as_mut().unwrap();
            state.load(
                ConfigTarget::Tool("ai".into()),
                "AI".into(),
                String::new(),
                specs,
                values,
            );
            state.scroll_y = state.max_scroll();
            state.sync_text_edit_positions();
            let a = state
                .specs
                .iter()
                .position(|s| s.key == "deepseek_model")
                .unwrap();
            let b = state
                .specs
                .iter()
                .position(|s| s.key == "openai_model")
                .unwrap();
            let rows = state.compute_rows().0;
            let button = rows[b].secondary_ctrl.unwrap();
            assert!(button.left > rows[b].primary_ctrl.right);
            assert_eq!(
                state.hit_test(button.left + 1, button.top + 1),
                HoverTarget::RowSecondary(b)
            );
            set_window_text(state.text_edits["deepseek_key"], "first-key");
            set_window_text(state.text_edits["openai_key"], "second-key");
            (
                state.hwnd,
                a,
                b,
                state.text_edits["deepseek_model"],
                state.text_edits["openai_model"],
                state.text_edits["openai_key"],
                button,
            )
        });
        let count = |combo| unsafe { SendMessageW(combo, CB_GETCOUNT, 0, 0) };
        let click = || unsafe {
            let pt = (button.left + 5) | ((button.top + 5) << 16);
            SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pt as isize);
        };
        let wait = || unsafe {
            let start = Instant::now();
            let mut msg = std::mem::zeroed();
            while CONFIG_STATE.with_borrow(|slot| {
                slot.as_ref()
                    .unwrap()
                    .choices
                    .values()
                    .any(choices::Choices::busy)
            }) {
                assert!(start.elapsed() < Duration::from_secs(3));
                while PeekMessageW(&mut msg, hwnd, choices::READY, choices::READY, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        assert_eq!(get_window_text(second), "gpt-5-mini");
        set_window_text(second, "custom-model");
        unsafe {
            SendMessageW(
                hwnd,
                WM_COMMAND,
                (CBN_DROPDOWN as usize) << 16,
                first as isize,
            );
        }
        click();
        wait();
        assert_eq!((count(first), count(second)), (1, 2));
        assert_eq!(get_window_text(second), "custom-model");
        CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            assert!(
                state.choices[&b]
                    .hint
                    .as_ref()
                    .unwrap()
                    .0
                    .contains("不在列表中")
            );
            unsafe {
                let screen = windows_sys::Win32::Graphics::Gdi::GetDC(ptr::null_mut());
                let (width, height) = state.client_size();
                let canvas = DoubleBuffer::new(screen, width, height).unwrap();
                windows_sys::Win32::Graphics::Gdi::ReleaseDC(ptr::null_mut(), screen);
                state.paint(canvas.hdc);
            }
        });
        unsafe {
            SendMessageW(second, CB_SETCURSEL, 1, 0);
        }
        CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            assert_eq!(
                state.collect_values_with_edits()["openai_model"],
                SettingValue::Text("other".into())
            );
            assert!(
                state.choices[&a]
                    .hint
                    .as_ref()
                    .is_some_and(|(_, error)| !*error)
            );
        });
        click();
        set_window_text(key, "");
        unsafe {
            SendMessageW(hwnd, choices::READY, b, 0);
        }
        assert_eq!((count(first), count(second)), (1, 0));
        assert_eq!(get_window_text(second), "other");
        click();
        wait();
        CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            assert!(
                state.choices[&b]
                    .hint
                    .as_ref()
                    .is_some_and(|(_, error)| *error)
            );
        });
        assert_eq!(get_window_text(second), "other");
        destroy();
        CONFIG_STATE.with_borrow(|slot| assert!(slot.is_none()));
    }
}
