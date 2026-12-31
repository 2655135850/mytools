use std::{
    cell::RefCell,
    ptr,
    time::{Duration, Instant},
};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, GetMonitorInfoW, HBRUSH, HDC,
    InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, PAINTSTRUCT,
    ScreenToClient, SetBkColor, SetTextColor,
};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, EN_CHANGE,
    ES_AUTOHSCROLL, GetClientRect, GetForegroundWindow, GetWindowRect, HICON, IDC_ARROW, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, MINMAXINFO, MoveWindow, RegisterClassExW,
    SIZE_MINIMIZED, SPI_GETCLIENTAREAANIMATION, SW_RESTORE, SW_SHOW, SendMessageW,
    SetForegroundWindow, SetTimer, ShowWindow, SystemParametersInfoW, WA_INACTIVE, WM_ACTIVATE,
    WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETFOCUS, WM_SETFONT, WM_SETTINGCHANGE,
    WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_MINIMIZEBOX,
    WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};

use crate::app::theme::{DoubleBuffer, FontSet, pt_in_rect, scale};
use crate::app::{AppAction, post_action};

use super::{
    apply_dwm_rounded_corners, get_window_text, module_handle, position_on_cursor_monitor,
    set_edit_placeholder, set_window_text, to_wide, window_dpi,
};

mod paint;
pub(super) use paint::{draw_focus_outline, tool_tile};
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::capture_config;

const CLASS_NAME: &str = "PanToolsMainSettingsWindow";
const WINDOW_STYLE: u32 =
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME | WS_CLIPCHILDREN;
const CLIENT_W: i32 = 1020;
const CLIENT_H: i32 = 682;
const MIN_W: i32 = 600;
const MIN_H: i32 = 400;
const HEADER_H: i32 = 62;
const FOOTER_H: i32 = 34;
const NAV_TOP: i32 = 164;
const NAV_STEP: i32 = 43;
const TIMER_MOTION: usize = 7240;
const WM_EDIT_KEY: u32 = WM_APP + 26;
const PAGE_TIME: Duration = Duration::from_millis(235);
const NAV_TIME: Duration = Duration::from_millis(205);
const HOVER_TIME: Duration = Duration::from_millis(115);

#[derive(Debug, Clone)]
pub struct ToolRowItem {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub enabled: bool,
    pub can_launch: bool,
    pub quick_launch: bool,
    pub hotkey: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Page {
    #[default]
    Overview,
    Tool(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Search,
    Clear,
    Quick,
    Home,
    Nav(usize),
    Card(usize),
    Back,
    Settings,
    Launch,
    Core,
}

struct Tween {
    from: f32,
    to: f32,
    start: Instant,
}

fn fraction(start: Instant, now: Instant, duration: Duration) -> f32 {
    (now.saturating_duration_since(start).as_secs_f32() / duration.as_secs_f32()).clamp(0.0, 1.0)
}

fn ease(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

impl Tween {
    fn sample(&self, now: Instant, duration: Duration) -> f32 {
        self.from + (self.to - self.from) * ease(fraction(self.start, now, duration))
    }
}

struct Transition {
    outgoing: DoubleBuffer,
    start: Instant,
    direction: i32,
}

fn animations_enabled() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast(),
            0,
        ) != 0
            && enabled != 0
    }
}

#[derive(Clone, Copy)]
struct Layout {
    w: i32,
    h: i32,
    dpi: u32,
    sidebar: i32,
}

impl Layout {
    fn s(self, dip: i32) -> i32 {
        if dip < 0 {
            -scale(-dip, self.dpi)
        } else {
            scale(dip, self.dpi)
        }
    }

    fn pane(self) -> RECT {
        rect(
            self.sidebar,
            self.s(HEADER_H),
            self.w,
            (self.h - self.s(FOOTER_H)).max(self.s(HEADER_H)),
        )
    }

    fn nav_viewport(self) -> RECT {
        rect(
            0,
            self.s(NAV_TOP),
            self.sidebar,
            (self.h - self.s(64)).max(self.s(NAV_TOP)),
        )
    }

    fn nav_row(self, pos: usize, scroll: i32) -> RECT {
        let y = self.s(NAV_TOP + NAV_STEP * pos as i32) - scroll;
        rect(self.s(12), y, self.sidebar - self.s(12), y + self.s(39))
    }

    fn home(self) -> RECT {
        rect(
            self.s(12),
            self.s(88),
            self.sidebar - self.s(12),
            self.s(130),
        )
    }

    fn core(self) -> RECT {
        rect(
            self.s(12),
            self.h - self.s(52),
            self.sidebar - self.s(12),
            self.h - self.s(10),
        )
    }

    fn quick(self) -> RECT {
        rect(
            self.w - self.s(136),
            self.s(13),
            self.w - self.s(19),
            self.s(49),
        )
    }

    fn search(self) -> RECT {
        let right = self.quick().left - self.s(10);
        let left = (self.w - self.s(377)).max(self.sidebar + self.s(110));
        rect(left, self.s(13), right, self.s(49))
    }

    fn clear(self) -> RECT {
        let box_rc = self.search();
        rect(
            box_rc.right - self.s(30),
            box_rc.top + self.s(4),
            box_rc.right - self.s(4),
            box_rc.bottom - self.s(4),
        )
    }

    fn back(self) -> RECT {
        rect(
            self.sidebar + self.s(17),
            self.s(13),
            self.sidebar + self.s(94),
            self.s(49),
        )
    }

    fn pane_width(self) -> i32 {
        self.w - self.sidebar
    }

    fn pane_height(self) -> i32 {
        height(self.pane())
    }

    fn page_padding(self) -> i32 {
        self.s(if self.pane_width() < self.s(560) {
            22
        } else {
            30
        })
    }

    fn page_scroll_max(self, page: Page, count: usize) -> i32 {
        let content_h = match page {
            Page::Overview if count == 0 => 328,
            Page::Overview => 258 + 69 * count.div_ceil(2) as i32 + 24,
            Page::Tool(_) => 371,
        };
        (self.s(content_h) - self.pane_height()).max(0)
    }

    fn card(self, pos: usize, scroll: i32) -> RECT {
        let pad = self.page_padding();
        let half = self.pane_width() / 2;
        let top = self.s(258 + 69 * (pos / 2) as i32) - scroll;
        let (left, right) = if pos.is_multiple_of(2) {
            (pad, half - self.s(6))
        } else {
            (half + self.s(6), self.pane_width() - pad)
        };
        rect(left, top, right, top + self.s(60))
    }

    fn settings(self, scroll: i32) -> RECT {
        let x = self.page_padding() + self.s(20);
        rect(
            x,
            self.s(178) - scroll,
            x + self.s(102),
            self.s(216) - scroll,
        )
    }

    fn launch(self, scroll: i32) -> RECT {
        let settings = self.settings(scroll);
        rect(
            settings.right + self.s(9),
            settings.top,
            settings.right + self.s(132),
            settings.bottom,
        )
    }
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

fn width(r: RECT) -> i32 {
    r.right - r.left
}
fn height(r: RECT) -> i32 {
    r.bottom - r.top
}

fn offset(r: RECT, x: i32, y: i32) -> RECT {
    rect(r.left + x, r.top + y, r.right + x, r.bottom + y)
}

struct MainWindowState {
    hwnd: HWND,
    search_edit: HWND,
    dpi: u32,
    fonts: FontSet,
    display: paint::DisplayFont,
    search_brush: HBRUSH,
    all_items: Vec<ToolRowItem>,
    filtered: Vec<usize>,
    query: String,
    quick_hotkey: String,
    page: Page,
    nav_scroll: i32,
    overview_scroll: i32,
    detail_scroll: i32,
    focus: Target,
    keyboard: bool,
    hover: Option<Target>,
    previous_hover: Option<Target>,
    hover_start: Option<Instant>,
    pressed: Option<Target>,
    tracking: bool,
    animate: bool,
    indicator: Option<Tween>,
    transition: Option<Transition>,
    timer_running: bool,
    buffers: Option<paint::Buffers>,
    #[cfg(test)]
    offscreen_client: Option<(i32, i32)>,
}

impl MainWindowState {
    fn new(hwnd: HWND, search_edit: HWND, dpi: u32) -> Self {
        Self {
            hwnd,
            search_edit,
            dpi,
            fonts: FontSet::new(dpi),
            display: paint::DisplayFont::new(dpi),
            search_brush: unsafe { CreateSolidBrush(paint::SEARCH) },
            all_items: Vec::new(),
            filtered: Vec::new(),
            query: String::new(),
            quick_hotkey: String::new(),
            page: Page::Overview,
            nav_scroll: 0,
            overview_scroll: 0,
            detail_scroll: 0,
            focus: Target::Search,
            keyboard: true,
            hover: None,
            previous_hover: None,
            hover_start: None,
            pressed: None,
            tracking: false,
            animate: animations_enabled(),
            indicator: None,
            transition: None,
            timer_running: false,
            buffers: None,
            #[cfg(test)]
            offscreen_client: None,
        }
    }

    fn layout(&self) -> Layout {
        let mut rc = rect(0, 0, scale(CLIENT_W, self.dpi), scale(CLIENT_H, self.dpi));
        unsafe { GetClientRect(self.hwnd, &mut rc) };
        #[cfg(test)]
        if let Some((w, h)) = self.offscreen_client {
            rc = rect(0, 0, w, h);
        }
        Layout {
            w: rc.right.max(1),
            h: rc.bottom.max(1),
            dpi: self.dpi,
            sidebar: scale(
                if rc.right < scale(760, self.dpi) {
                    168
                } else {
                    210
                },
                self.dpi,
            ),
        }
    }

    fn set_items(&mut self, items: Option<Vec<ToolRowItem>>, filtered: Vec<usize>) {
        let old = self.item(self.page).map(|item| item.id);
        let data_changed = self.filtered != filtered;
        if let Some(items) = items {
            self.all_items = items;
        }
        self.filtered = filtered;
        self.page = old
            .and_then(|id| {
                self.filtered
                    .iter()
                    .copied()
                    .find(|&i| self.all_items[i].id == id)
            })
            .map_or(Page::Overview, Page::Tool);
        if data_changed {
            self.nav_scroll = 0;
            self.overview_scroll = 0;
            self.hover = None;
            self.pressed = None;
            self.stop_motion();
        }
        self.relayout();
        if !self.targets().contains(&self.focus) {
            self.focus = if self.page == Page::Overview {
                Target::Home
            } else {
                Target::Settings
            };
        }
    }

    fn item(&self, page: Page) -> Option<&ToolRowItem> {
        match page {
            Page::Overview => None,
            Page::Tool(idx) => self.all_items.get(idx),
        }
    }

    fn nav_max(&self, layout: Layout) -> i32 {
        (layout.s(self.filtered.len() as i32 * NAV_STEP) - height(layout.nav_viewport())).max(0)
    }

    fn page_scroll(&self) -> i32 {
        match self.page {
            Page::Overview => self.overview_scroll,
            Page::Tool(_) => self.detail_scroll,
        }
    }

    fn set_page_scroll(&mut self, value: i32, layout: Layout) {
        let max = layout.page_scroll_max(self.page, self.filtered.len());
        match self.page {
            Page::Overview => self.overview_scroll = value.clamp(0, max),
            Page::Tool(_) => self.detail_scroll = value.clamp(0, max),
        }
    }

    fn relayout(&mut self) {
        let layout = self.layout();
        self.nav_scroll = self.nav_scroll.clamp(0, self.nav_max(layout));
        self.set_page_scroll(self.page_scroll(), layout);
    }

    fn edit_position(&self) -> RECT {
        let l = self.layout();
        let rc = l.search();
        let left = rc.left + l.s(28);
        rect(
            left,
            rc.top + l.s(8),
            (rc.right - l.s(32)).max(left + 8),
            rc.bottom - l.s(6),
        )
    }

    fn target_rect(&self, target: Target, l: Layout) -> Option<RECT> {
        let pos = |idx| self.filtered.iter().position(|&i| i == idx);
        let pane = l.pane();
        let page_rect = |r| offset(r, pane.left, pane.top);
        Some(match target {
            Target::Search => l.search(),
            Target::Clear if !self.query.is_empty() => l.clear(),
            Target::Quick => l.quick(),
            Target::Home => l.home(),
            Target::Nav(idx) => l.nav_row(pos(idx)?, self.nav_scroll),
            Target::Core => l.core(),
            Target::Card(idx) if self.page == Page::Overview => {
                page_rect(l.card(pos(idx)?, self.overview_scroll))
            }
            Target::Back if self.page != Page::Overview => l.back(),
            Target::Settings if self.page != Page::Overview => {
                page_rect(l.settings(self.detail_scroll))
            }
            Target::Launch
                if self
                    .item(self.page)
                    .is_some_and(|i| i.enabled && i.can_launch) =>
            {
                page_rect(l.launch(self.detail_scroll))
            }
            _ => return None,
        })
    }

    fn targets(&self) -> Vec<Target> {
        let mut order = vec![Target::Search, Target::Quick, Target::Home];
        order.extend(self.filtered.iter().copied().map(Target::Nav));
        order.push(Target::Core);
        match self.page {
            Page::Overview => order.extend(self.filtered.iter().copied().map(Target::Card)),
            Page::Tool(_) => {
                order.extend([Target::Back, Target::Settings]);
                if self
                    .item(self.page)
                    .is_some_and(|i| i.enabled && i.can_launch)
                {
                    order.push(Target::Launch);
                }
            }
        }
        order
    }

    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        let l = self.layout();
        if self
            .target_rect(Target::Clear, l)
            .is_some_and(|r| pt_in_rect(r, x, y))
        {
            return Some(Target::Clear);
        }
        self.targets().into_iter().find(|&target| {
            let clip = match target {
                Target::Nav(_) => Some(l.nav_viewport()),
                Target::Card(_) | Target::Settings | Target::Launch => Some(l.pane()),
                _ => None,
            };
            clip.is_none_or(|r| pt_in_rect(r, x, y))
                && self
                    .target_rect(target, l)
                    .is_some_and(|r| pt_in_rect(r, x, y))
        })
    }

    fn ensure_visible(&mut self, target: Target) {
        let l = self.layout();
        let Some(rc) = self.target_rect(target, l) else {
            return;
        };
        let delta = |vp: RECT| {
            if rc.top < vp.top {
                rc.top - vp.top
            } else if rc.bottom > vp.bottom {
                rc.bottom - vp.bottom
            } else {
                0
            }
        };
        match target {
            Target::Nav(_) => {
                self.nav_scroll =
                    (self.nav_scroll + delta(l.nav_viewport())).clamp(0, self.nav_max(l))
            }
            Target::Card(_) | Target::Settings | Target::Launch => {
                self.set_page_scroll(self.page_scroll() + delta(l.pane()), l)
            }
            _ => {}
        }
    }

    fn selection_y(&self, page: Page, l: Layout) -> f32 {
        match page {
            Page::Overview => l.home().top as f32,
            Page::Tool(idx) => self
                .filtered
                .iter()
                .position(|&i| i == idx)
                .map_or(l.home().top, |pos| l.nav_row(pos, self.nav_scroll).top)
                as f32,
        }
    }

    fn navigation_order(&self, page: Page) -> usize {
        match page {
            Page::Overview => 0,
            Page::Tool(idx) => idx + 1,
        }
    }

    fn navigate(&mut self, next: Page, now: Instant) {
        if self.page == next {
            return;
        }
        let l = self.layout();
        let old = self.page;
        let from = self
            .indicator
            .as_ref()
            .map_or_else(|| self.selection_y(old, l), |t| t.sample(now, NAV_TIME));
        let outgoing = if self.animate {
            self.capture_pane(l, now)
        } else {
            None
        };
        self.page = next;
        self.detail_scroll = 0;
        let selected = match next {
            Page::Overview => Target::Home,
            Page::Tool(idx) => Target::Nav(idx),
        };
        self.ensure_visible(selected);
        self.hover = None;
        self.previous_hover = None;
        self.hover_start = None;
        let to = self.selection_y(next, l);
        let direction = if self.navigation_order(next) > self.navigation_order(old) {
            1
        } else {
            -1
        };
        self.indicator = (self.animate && (from - to).abs() > 0.5).then_some(Tween {
            from,
            to,
            start: now,
        });
        self.transition = outgoing.map(|outgoing| Transition {
            outgoing,
            start: now,
            direction,
        });
    }

    fn update_hover(&mut self, next: Option<Target>, now: Instant) {
        if self.hover != next {
            self.previous_hover = self.hover;
            self.hover = next;
            self.hover_start = self.animate.then_some(now);
        }
    }

    fn hover_amount(&self, target: Target, now: Instant) -> f32 {
        let t = self
            .hover_start
            .map_or(1.0, |start| ease(fraction(start, now, HOVER_TIME)));
        if self.hover == Some(target) {
            t
        } else if self.previous_hover == Some(target) {
            1.0 - t
        } else {
            0.0
        }
    }

    fn settle(&mut self, now: Instant) {
        if self
            .transition
            .as_ref()
            .is_some_and(|t| fraction(t.start, now, PAGE_TIME) >= 1.0)
        {
            self.transition = None;
        }
        if self
            .indicator
            .as_ref()
            .is_some_and(|t| fraction(t.start, now, NAV_TIME) >= 1.0)
        {
            self.indicator = None;
        }
        if self
            .hover_start
            .is_some_and(|t| fraction(t, now, HOVER_TIME) >= 1.0)
        {
            self.previous_hover = None;
            self.hover_start = None;
        }
    }

    fn stop_motion(&mut self) {
        self.transition = None;
        self.indicator = None;
        self.previous_hover = None;
        self.hover_start = None;
        self.sync_timer();
    }

    fn sync_timer(&mut self) {
        let moving =
            self.transition.is_some() || self.indicator.is_some() || self.hover_start.is_some();
        if moving && !self.timer_running {
            self.timer_running = unsafe { SetTimer(self.hwnd, TIMER_MOTION, 15, None) } != 0;
            if !self.timer_running {
                self.transition = None;
                self.indicator = None;
                self.previous_hover = None;
                self.hover_start = None;
            }
        } else if !moving && self.timer_running {
            unsafe { KillTimer(self.hwnd, TIMER_MOTION) };
            self.timer_running = false;
        }
    }

    fn activate(&mut self, target: Target, now: Instant) -> Effect {
        match target {
            Target::Search => Effect::Focus(self.search_edit),
            Target::Clear => Effect::Clear(self.search_edit),
            Target::Quick => Effect::Action(AppAction::ShowWorkspaceQuickLaunch),
            Target::Home | Target::Back => {
                self.navigate(Page::Overview, now);
                self.focus = Target::Home;
                Effect::None
            }
            Target::Nav(idx) | Target::Card(idx) => {
                if self.page == Page::Tool(idx) && target == Target::Nav(idx) && self.keyboard {
                    Effect::Action(AppAction::OpenToolConfig(self.all_items[idx].id.into()))
                } else {
                    self.navigate(Page::Tool(idx), now);
                    self.focus = Target::Nav(idx);
                    Effect::None
                }
            }
            Target::Settings => self.item(self.page).map_or(Effect::None, |item| {
                Effect::Action(AppAction::OpenToolConfig(item.id.into()))
            }),
            Target::Launch => self
                .item(self.page)
                .filter(|i| i.enabled && i.can_launch)
                .map_or(Effect::None, |item| Effect::Launch(item.id)),
            Target::Core => Effect::Action(AppAction::OpenAppConfig),
        }
    }

    fn handle_key(&mut self, vk: u16, from_edit: bool, reverse: bool, now: Instant) -> Effect {
        self.keyboard = true;
        match vk {
            VK_TAB => {
                let order = self.targets();
                let pos = order
                    .iter()
                    .position(|&target| target == self.focus)
                    .unwrap_or(0);
                let next = if reverse {
                    (pos + order.len() - 1) % order.len()
                } else {
                    (pos + 1) % order.len()
                };
                self.focus = order[next];
                self.ensure_visible(self.focus);
                Effect::Focus(if self.focus == Target::Search {
                    self.search_edit
                } else {
                    self.hwnd
                })
            }
            VK_UP | VK_DOWN if !self.filtered.is_empty() => {
                let current = match self.focus {
                    Target::Nav(idx) | Target::Card(idx) => {
                        self.filtered.iter().position(|&i| i == idx)
                    }
                    _ => None,
                };
                let len = self.filtered.len();
                let pos = match (current, vk) {
                    (Some(pos), VK_DOWN) => (pos + 1) % len,
                    (Some(pos), _) => (pos + len - 1) % len,
                    (None, VK_UP) => len - 1,
                    _ => 0,
                };
                let idx = self.filtered[pos];
                self.focus = Target::Nav(idx);
                self.navigate(Page::Tool(idx), now);
                Effect::Focus(self.hwnd)
            }
            VK_RETURN if from_edit => {
                if let Some(&idx) = self.filtered.first() {
                    self.navigate(Page::Tool(idx), now);
                    self.focus = Target::Nav(idx);
                    Effect::Focus(self.hwnd)
                } else {
                    Effect::None
                }
            }
            VK_RETURN | VK_SPACE => self.activate(self.focus, now),
            VK_ESCAPE if from_edit && !self.query.is_empty() => Effect::Clear(self.search_edit),
            VK_ESCAPE if self.page != Page::Overview => self.activate(Target::Back, now),
            VK_ESCAPE => Effect::Close,
            0x46 => {
                self.focus = Target::Search;
                Effect::Focus(self.search_edit)
            }
            _ => Effect::None,
        }
    }
}

impl Drop for MainWindowState {
    fn drop(&mut self) {
        unsafe {
            if self.timer_running {
                KillTimer(self.hwnd, TIMER_MOTION);
            }
            DeleteObject(self.search_brush);
        }
    }
}

enum Effect {
    None,
    Focus(HWND),
    Clear(HWND),
    Action(AppAction),
    Launch(&'static str),
    Close,
}

impl Effect {
    fn run(self) {
        match self {
            Self::None => {}
            Self::Focus(hwnd) => unsafe {
                SetFocus(hwnd);
            },
            Self::Clear(hwnd) => {
                set_window_text(hwnd, "");
                unsafe {
                    SetFocus(hwnd);
                }
            }
            Self::Action(action) => post_action(action),
            Self::Launch(tool) => {
                destroy();
                post_action(AppAction::LaunchTool(tool.into(), None));
            }
            Self::Close => destroy(),
        }
    }
}

thread_local! {
    static MAIN_STATE: RefCell<Option<MainWindowState>> = const { RefCell::new(None) };
}

fn mutate<T>(f: impl FnOnce(&mut MainWindowState) -> T) -> Option<T> {
    MAIN_STATE.with_borrow_mut(|slot| slot.as_mut().map(f))
}

fn inspect<T>(f: impl FnOnce(&MainWindowState) -> T) -> Option<T> {
    MAIN_STATE.with_borrow(|slot| slot.as_ref().map(f))
}

fn redraw(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

fn position_edit() {
    if let Some((edit, rc)) = inspect(|state| (state.search_edit, state.edit_position())) {
        unsafe {
            MoveWindow(edit, rc.left, rc.top, width(rc), height(rc), 1);
        }
    }
}

pub fn ensure_created(icon: HICON) -> Result<(), String> {
    if !hwnd().is_null() {
        return Ok(());
    }
    let class = to_wide(CLASS_NAME);
    let title = to_wide("PanTools");
    let instance = module_handle();
    unsafe {
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            hIcon: icon,
            hIconSm: icon,
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        });
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WINDOW_STYLE,
            0,
            0,
            CLIENT_W,
            CLIENT_H,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建 PanTools 工作台失败".into());
        }
        let mut frame = rect(0, 0, CLIENT_W, CLIENT_H);
        GetWindowRect(hwnd, &mut frame);
        position_on_cursor_monitor(hwnd, width(frame), height(frame), 0.15);
        let dpi = window_dpi(hwnd);
        frame = rect(0, 0, scale(CLIENT_W, dpi), scale(CLIENT_H, dpi));
        AdjustWindowRectExForDpi(&mut frame, WINDOW_STYLE, 0, 0, dpi);
        let mut monitor: MONITORINFO = std::mem::zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        let (mut w, mut h) = (width(frame), height(frame));
        if GetMonitorInfoW(
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        ) != 0
        {
            w = w.min(width(monitor.rcWork));
            h = h.min(height(monitor.rcWork));
        }
        let mut current = rect(0, 0, w, h);
        GetWindowRect(hwnd, &mut current);
        MoveWindow(hwnd, current.left, current.top, w, h, 0);
        position_on_cursor_monitor(hwnd, w, h, 0.15);
        apply_dwm_rounded_corners(hwnd);

        let edit = CreateWindowExW(
            0,
            to_wide("EDIT").as_ptr(),
            ptr::null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
            0,
            0,
            1,
            1,
            hwnd,
            ptr::null_mut(),
            instance,
            ptr::null(),
        );
        if edit.is_null() {
            DestroyWindow(hwnd);
            return Err("创建工具搜索框失败".into());
        }
        let state = MainWindowState::new(hwnd, edit, dpi);
        SendMessageW(edit, WM_SETFONT, state.fonts.body as WPARAM, 0);
        set_edit_placeholder(edit, "搜索工具");
        SetWindowSubclass(edit, Some(edit_proc), 1, hwnd as usize);
        MAIN_STATE.with_borrow_mut(|slot| *slot = Some(state));
    }
    position_edit();
    Ok(())
}

pub fn refresh_items(
    items: Option<Vec<ToolRowItem>>,
    filtered: Vec<usize>,
    quick_hotkey: Option<String>,
) {
    if let Some(hwnd) = mutate(|state| {
        state.set_items(items, filtered);
        if let Some(hotkey) = quick_hotkey {
            state.quick_hotkey = hotkey;
        }
        state.hwnd
    }) {
        redraw(hwnd);
    }
}

pub fn current_query() -> String {
    inspect(|s| s.query.clone()).unwrap_or_default()
}

pub fn hwnd() -> HWND {
    inspect(|state| state.hwnd).unwrap_or(ptr::null_mut())
}

pub fn show_and_focus() {
    let Some((hwnd, edit)) = mutate(|s| {
        s.focus = Target::Search;
        s.keyboard = true;
        (s.hwnd, s.search_edit)
    }) else {
        return;
    };
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            let mut frame = rect(0, 0, CLIENT_W, CLIENT_H);
            GetWindowRect(hwnd, &mut frame);
            position_on_cursor_monitor(hwnd, width(frame), height(frame), 0.15);
        }
        super::popup::watch(hwnd);
        ShowWindow(
            hwnd,
            if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        SetForegroundWindow(hwnd);
        SetFocus(edit);
    }
    redraw(hwnd);
}

pub(super) fn restore_focus() {
    if let Some((hwnd, focus)) = inspect(|s| {
        (
            s.hwnd,
            if s.focus == Target::Search {
                s.search_edit
            } else {
                s.hwnd
            },
        )
    }) && unsafe { GetForegroundWindow() } == hwnd
    {
        unsafe { SetFocus(focus) };
        redraw(hwnd);
    }
}

pub fn destroy() {
    if let Some(state) = MAIN_STATE.with_borrow_mut(Option::take) {
        super::config_window::destroy_owned(state.hwnd);
        super::quick_launch::destroy_owned(state.hwnd);
        super::popup::unwatch(state.hwnd);
        unsafe { DestroyWindow(state.hwnd) };
    }
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}

fn key_shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}

fn ctrl_f(vk: u16) -> bool {
    vk == 0x46 && unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}

unsafe extern "system" fn edit_proc(
    edit: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    parent: usize,
) -> LRESULT {
    let hwnd = parent as HWND;
    match msg {
        WM_KEYDOWN
            if matches!(wp as u16, VK_TAB | VK_UP | VK_DOWN | VK_RETURN | VK_ESCAPE)
                || ctrl_f(wp as u16) =>
        {
            unsafe { SendMessageW(hwnd, WM_EDIT_KEY, wp, 0) };
            return 0;
        }
        WM_CHAR if matches!(wp, 6 | 9 | 13 | 27) => return 0,
        WM_SETFOCUS => {
            mutate(|s| s.focus = Target::Search);
            redraw(hwnd);
        }
        WM_KILLFOCUS => redraw(hwnd),
        WM_MOUSEMOVE
            if mutate(|s| {
                let change = s.hover != Some(Target::Search);
                s.update_hover(Some(Target::Search), Instant::now());
                s.sync_timer();
                change
            }) == Some(true) =>
        {
            redraw(hwnd);
        }
        _ => {}
    }
    unsafe { DefSubclassProc(edit, msg, wp, lp) }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            mutate(|s| s.paint(dc, Instant::now()));
            EndPaint(hwnd, &ps);
        },
        WM_CTLCOLOREDIT => {
            if let Some(brush) = inspect(|s| s.search_brush) {
                unsafe {
                    SetTextColor(wp as HDC, paint::INK);
                    SetBkColor(wp as HDC, paint::SEARCH);
                }
                return brush as LRESULT;
            }
        }
        WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
            if inspect(|s| s.search_edit) == Some(lp as HWND) {
                let query = get_window_text(lp as HWND);
                mutate(|s| s.query = query);
                post_action(AppAction::MainSearchChanged);
            }
        }
        WM_EDIT_KEY | WM_KEYDOWN
            if matches!(
                wp as u16,
                VK_TAB | VK_UP | VK_DOWN | VK_RETURN | VK_ESCAPE | VK_SPACE
            ) || ctrl_f(wp as u16) =>
        {
            if let Some(effect) = mutate(|s| {
                let effect =
                    s.handle_key(wp as u16, msg == WM_EDIT_KEY, key_shift(), Instant::now());
                s.sync_timer();
                effect
            }) {
                redraw(hwnd);
                effect.run();
            }
        }
        WM_CHAR if matches!(wp, 6 | 9 | 13 | 27 | 32) => {}
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            if let Some((changed, track)) = mutate(|s| {
                let target = s.hit(x, y);
                let changed = target != s.hover;
                s.update_hover(target, Instant::now());
                s.sync_timer();
                (changed, !std::mem::replace(&mut s.tracking, true))
            }) {
                if track {
                    unsafe {
                        TrackMouseEvent(&mut TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        });
                    }
                }
                if changed {
                    redraw(hwnd);
                }
            }
        }
        WM_MOUSELEAVE => {
            mutate(|s| {
                s.tracking = false;
                s.update_hover(None, Instant::now());
                s.sync_timer();
            });
            redraw(hwnd);
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = point(lp);
            if let Some(Some(id)) = inspect(|s| match s.hit(x, y) {
                Some(Target::Nav(idx)) if s.page == Page::Tool(idx) => Some(s.all_items[idx].id),
                _ => None,
            }) {
                post_action(AppAction::OpenToolConfig(id.into()));
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lp);
            if let Some(Some((target, edit))) = mutate(|s| {
                let target = s.hit(x, y)?;
                s.keyboard = false;
                s.focus = target;
                s.pressed = (target != Target::Search).then_some(target);
                Some((target, s.search_edit))
            }) {
                unsafe {
                    if target == Target::Search {
                        SetFocus(edit);
                    } else {
                        SetFocus(hwnd);
                        SetCapture(hwnd);
                    }
                }
                redraw(hwnd);
            }
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            if let Some(Some(effect)) = mutate(|s| {
                let pressed = s.pressed.take()?;
                let effect = if s.hit(x, y) == Some(pressed) {
                    s.activate(pressed, Instant::now())
                } else {
                    Effect::None
                };
                s.sync_timer();
                Some(effect)
            }) {
                unsafe { ReleaseCapture() };
                redraw(hwnd);
                effect.run();
            }
        }
        WM_CAPTURECHANGED => {
            mutate(|s| s.pressed = None);
            redraw(hwnd);
        }
        WM_MOUSEWHEEL => {
            let (x, y) = point(lp);
            let mut point = windows_sys::Win32::Foundation::POINT { x, y };
            unsafe { ScreenToClient(hwnd, &mut point) };
            mutate(|s| {
                let l = s.layout();
                let delta = (wp >> 16) as i16 as i32 * l.s(52) / 120;
                if pt_in_rect(l.nav_viewport(), point.x, point.y) {
                    s.nav_scroll = (s.nav_scroll - delta).clamp(0, s.nav_max(l));
                    s.indicator = None;
                } else if pt_in_rect(l.pane(), point.x, point.y) {
                    s.set_page_scroll(s.page_scroll() - delta, l);
                }
                s.update_hover(s.hit(point.x, point.y), Instant::now());
                s.sync_timer();
            });
            redraw(hwnd);
        }
        WM_TIMER if wp == TIMER_MOTION => {
            mutate(|s| {
                s.settle(Instant::now());
                s.sync_timer();
            });
            redraw(hwnd);
        }
        WM_SETTINGCHANGE => {
            mutate(|s| {
                s.animate = animations_enabled();
                if !s.animate {
                    s.stop_motion();
                }
            });
            redraw(hwnd);
        }
        WM_GETMINMAXINFO => {
            let dpi = window_dpi(hwnd);
            let mut frame = rect(0, 0, scale(MIN_W, dpi), scale(MIN_H, dpi));
            unsafe {
                AdjustWindowRectExForDpi(&mut frame, WINDOW_STYLE, 0, 0, dpi);
                let info = &mut *(lp as *mut MINMAXINFO);
                info.ptMinTrackSize.x = width(frame);
                info.ptMinTrackSize.y = height(frame);
            }
        }
        WM_DPICHANGED => {
            let dpi = (wp as u16) as u32;
            if let Some((edit, font)) = mutate(|s| {
                let previous = s.dpi as i32;
                s.dpi = dpi;
                s.nav_scroll = s.nav_scroll * dpi as i32 / previous;
                s.overview_scroll = s.overview_scroll * dpi as i32 / previous;
                s.detail_scroll = s.detail_scroll * dpi as i32 / previous;
                s.fonts = FontSet::new(dpi);
                s.display = paint::DisplayFont::new(dpi);
                s.buffers = None;
                s.stop_motion();
                (s.search_edit, s.fonts.body)
            }) {
                unsafe {
                    SendMessageW(edit, WM_SETFONT, font as WPARAM, 0);
                    let frame = *(lp as *const RECT);
                    MoveWindow(hwnd, frame.left, frame.top, width(frame), height(frame), 1);
                }
                position_edit();
            }
        }
        WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
            mutate(MainWindowState::stop_motion);
        }
        WM_SIZE => {
            mutate(|s| {
                s.buffers = None;
                s.stop_motion();
                s.relayout();
                s.hover = None;
                s.ensure_visible(s.focus);
            });
            position_edit();
        }
        WM_SETFOCUS | WM_KILLFOCUS => redraw(hwnd),
        WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => {
            super::popup::deactivated(hwnd, lp);
            redraw(hwnd);
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        WM_CLOSE => destroy(),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    0
}
