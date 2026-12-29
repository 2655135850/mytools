//! 预览由 DWM 合成。卡片只在可见时持有缩略图，后台无截图或绘制循环。
use super::{
    desktop::*,
    frames::{FRAME, Frames},
    glass::{self, Glass},
    layout::*,
    style::{Icon, Palette, expand},
    with_session,
};
use crate::app::{theme::*, ui::module_handle};
use std::time::{Duration, Instant};
use std::{cell::Cell, mem::zeroed, ptr};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            Controls::WM_MOUSELEAVE,
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            Shell::{ABN_FULLSCREENAPP, ABN_POSCHANGED, ABN_STATECHANGE},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

mod paint;

pub(super) const APPBAR: u32 = WM_APP + 31;
pub(super) const MANUAL: u32 = WM_APP + 32;
pub(super) const FOREGROUND: u32 = WM_APP + 33;
const REFRESH: usize = 1;
const ARRANGE: usize = 2;
const EDGE: usize = 4;
pub(super) const CHECK_FOCUS: usize = 5;
const SCROLL_TIME: Duration = Duration::from_millis(210);
const HOVER_TIME: Duration = Duration::from_millis(160);
const OPEN_TIME: Duration = Duration::from_millis(320);
const CLOSE_TIME: Duration = Duration::from_millis(300);
const LEAVE_DELAY: Duration = Duration::from_millis(600);
const GRIP: i32 = 5;
thread_local! {static PENDING:Cell<bool>=const{Cell::new(false)};}
pub(super) fn schedule(h: HWND) {
    if !PENDING.replace(true) && unsafe { SetTimer(h, REFRESH, 45, None) } == 0 {
        PENDING.set(false)
    }
}

struct Thumb(isize);
impl Drop for Thumb {
    fn drop(&mut self) {
        unsafe {
            DwmUnregisterThumbnail(self.0);
        }
    }
}
impl Thumb {
    fn new(dst: HWND, src: HWND) -> Option<Self> {
        let mut handle = 0;
        if unsafe { DwmRegisterThumbnail(dst, src, &mut handle) } < 0 {
            return None;
        }
        Some(Self(handle))
    }
    fn size(&self) -> Option<SIZE> {
        let mut size: SIZE = unsafe { zeroed() };
        (unsafe { DwmQueryThumbnailSourceSize(self.0, &mut size) } >= 0
            && size.cx > 0
            && size.cy > 0)
            .then_some(size)
    }
    fn show(&self, area: RECT, clip: RECT, size: SIZE, opacity: u8) -> bool {
        let Some((dest, source)) = projection(area, clip, size) else {
            return false;
        };
        self.present(dest, Some(source), opacity)
    }
    fn present(&self, dest: RECT, source: Option<RECT>, opacity: u8) -> bool {
        unsafe {
            let mut flags = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                opacity,
                rcDestination: dest,
                fVisible: 1,
                ..zeroed()
            };
            if let Some(source) = source {
                flags.dwFlags |= DWM_TNP_RECTSOURCE;
                flags.rcSource = source;
            }
            DwmUpdateThumbnailProperties(self.0, &flags) >= 0
        }
    }
}
// 先按原始宽高比等比缩放，再反算滚动时仍位于视口内的源区域。
fn projection(area: RECT, clip: RECT, size: SIZE) -> Option<(RECT, RECT)> {
    if size.cx <= 0 || size.cy <= 0 || width(area) <= 0 || height(area) <= 0 {
        return None;
    }
    let ratio = (width(area) as f64 / size.cx as f64).min(height(area) as f64 / size.cy as f64);
    let w = (size.cx as f64 * ratio).round().max(1.) as i32;
    let h = (size.cy as f64 * ratio).round().max(1.) as i32;
    let x = area.left + (width(area) - w) / 2;
    let y = area.top + (height(area) - h) / 2;
    let dest = RECT {
        left: x.max(clip.left),
        right: (x + w).min(clip.right),
        top: y.max(clip.top),
        bottom: (y + h).min(clip.bottom),
    };
    if height(dest) <= 0 || width(dest) <= 0 {
        return None;
    }
    let source = RECT {
        left: (dest.left - x) * size.cx / w,
        right: (dest.right - x) * size.cx / w,
        top: (dest.top - y) * size.cy / h,
        bottom: (dest.bottom - y) * size.cy / h,
    };
    Some((dest, source))
}

struct Card {
    id: Id,
    text: String,
    thumb: Option<Thumb>,
    icon: Option<Icon>,
    preview: RECT,
    emphasis: f32,
}

// 透明合成层只显示 DWM 预览，不接收鼠标，也不覆盖桌面空白处。
struct Flight {
    hwnd: HWND,
    thumb: Option<Thumb>,
    size: SIZE,
    bounds: RECT,
    from: RECT,
    to: RECT,
}
impl Flight {
    fn new(id: Id, from: RECT, to: RECT) -> Option<Self> {
        let screen = monitor_info().rcMonitor;
        if !id.alive()
            || [from, to].iter().any(|&r| {
                width(r) <= 0
                    || height(r) <= 0
                    || r.left < screen.left - 16
                    || r.right > screen.right + 16
                    || r.top < screen.top - 16
                    || r.bottom > screen.bottom + 16
            })
        {
            return None;
        }
        unsafe {
            // 外层只创建一次，空白处完全透明。避免逐帧缩放系统 STATIC 控件时
            // 默认底色先于 DWM 预览重绘，缩回把手时尤其明显。
            let wc = WNDCLASSW {
                lpszClassName: w!("PanTools.WindowManager.Flight"),
                lpfnWndProc: Some(DefWindowProcW),
                hbrBackground: GetStockObject(BLACK_BRUSH),
                hInstance: module_handle(),
                ..zeroed()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return None;
            }
            let bounds = RECT {
                left: from.left.min(to.left),
                top: from.top.min(to.top),
                right: from.right.max(to.right),
                bottom: from.bottom.max(to.bottom),
            };
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                wc.lpszClassName,
                ptr::null(),
                WS_POPUP,
                bounds.left,
                bounds.top,
                width(bounds),
                height(bounds),
                ptr::null_mut(),
                ptr::null_mut(),
                module_handle(),
                ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let mut f = Self {
                hwnd,
                thumb: None,
                size: zeroed(),
                bounds,
                from,
                to,
            };
            if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_COLORKEY) == 0 {
                return None;
            }
            let border = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR as _,
                ptr::from_ref(&border).cast(),
                size_of_val(&border) as _,
            );
            let thumb = Thumb::new(hwnd, id.hwnd)?;
            f.size = thumb.size()?;
            f.thumb = Some(thumb);
            Some(f)
        }
    }
    fn draw(&self, t: f32, entering: bool) -> bool {
        let alpha = if entering {
            (255.0 * ease(t / 0.48)) as u8
        } else {
            (242.0 * (1.0 - ease((t - 0.4) / 0.6))) as u8
        };
        self.render(t, entering, alpha)
    }
    fn render(&self, t: f32, entering: bool, alpha: u8) -> bool {
        let r = travel(self.from, self.to, t);
        let local = RECT {
            left: r.left - self.bounds.left,
            top: r.top - self.bounds.top,
            right: r.right - self.bounds.left,
            bottom: r.bottom - self.bounds.top,
        };
        let Some(thumb) = &self.thumb else {
            return false;
        };
        // 展开层始终使用完整源。让 DWM 随还原自动更新，避免沿用旧尺寸裁切新画面。
        let shown = if entering {
            thumb.present(local, None, alpha)
        } else {
            thumb.show(local, local, self.size, alpha)
        };
        if !shown {
            return false;
        }
        unsafe {
            if IsWindowVisible(self.hwnd) == 0 {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                UpdateWindow(self.hwnd);
            }
        }
        true
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
            self.thumb.take();
            DestroyWindow(self.hwnd);
        }
    }
}
// 起止速度均为零，前半程略快，给落位和淡出留足时间。
fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t) + 1.4 * (t * (1. - t)).powi(2)
}
fn travel(from: RECT, to: RECT, t: f32) -> RECT {
    let progress = ease(t);
    let lerp = |start: i32, end: i32| start + ((end - start) as f32 * progress).round() as i32;
    RECT {
        left: lerp(from.left, to.left),
        right: lerp(from.right, to.right),
        top: lerp(from.top, to.top),
        bottom: lerp(from.bottom, to.bottom),
    }
}
struct Transition {
    id: Id,
    start: Instant,
    duration: Duration,
    flight: Option<Flight>,
}
impl Transition {
    fn progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.start).as_secs_f32() / self.duration.as_secs_f32())
            .min(1.)
    }
}
// IsIconic 和窗口边界会先于系统的任务栏还原动画到位。只在自绘展开交接时
// 抑制目标窗口的 DWM 过渡，取消、打断和正常结束都由同一条释放路径处理。
struct RestoreGuard(Id);
impl RestoreGuard {
    fn acquire(id: Id) -> Option<Self> {
        if !id.alive() || unsafe { IsIconic(id.hwnd) == 0 } {
            return None;
        }
        Self::set(id.hwnd, TRUE).then(|| Self(id))
    }
    fn set(hwnd: HWND, disabled: BOOL) -> bool {
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED as _,
                ptr::from_ref(&disabled).cast(),
                size_of::<BOOL>() as _,
            ) >= 0
        }
    }
}
impl Drop for RestoreGuard {
    fn drop(&mut self) {
        if self.0.alive() {
            // 此属性只支持写入。撤销强制禁用，交回系统控制。
            Self::set(self.0.hwnd, FALSE);
        }
    }
}

struct Handoff {
    start: Instant,
    restore: Option<RestoreGuard>,
    native_transition: bool,
    positioned: bool,
    stable: Option<(RECT, Instant)>,
    fading: Option<Instant>,
}
impl Handoff {
    fn new(start: Instant) -> Self {
        Self {
            start,
            restore: None,
            native_transition: false,
            positioned: false,
            stable: None,
            fading: None,
        }
    }
    fn begin(start: Instant, id: Id) -> Self {
        let mut handoff = Self::new(start);
        handoff.restore = RestoreGuard::acquire(id);
        handoff.native_transition = handoff.restore.is_none();
        handoff
    }
    fn opacity(&mut self, now: Instant, bounds: Option<RECT>, target: RECT) -> u8 {
        let deadline = self.start + Duration::from_millis(400);
        if self.fading.is_none() {
            if now >= deadline {
                self.fading = Some(deadline);
            } else if let Some(r) = bounds {
                if let Some((last, since)) = self.stable
                    && same(r, last)
                {
                    // 已经逐像素对齐的窗口只需确认连续几帧稳定。应用自行限宽或
                    // 改变排版时保留较长的观察期，避免露出未完成的还原画面。
                    let aligned = same(r, target) && now >= since + Duration::from_millis(24);
                    let settled = now >= self.start + Duration::from_millis(140)
                        && now >= since + Duration::from_millis(60);
                    // 若系统拒绝设置属性，从实窗出现后起算，盖住原生还原动效。
                    let ready = if self.native_transition {
                        now >= since + Duration::from_millis(180)
                    } else {
                        aligned || settled
                    };
                    if ready {
                        self.fading = Some(now);
                    }
                } else {
                    self.stable = Some((r, now));
                }
            } else {
                self.stable = None;
            }
        }
        if self.fading.is_some() {
            self.restore.take();
        }
        self.fading.map_or(255, |start| {
            let t = now.saturating_duration_since(start).as_secs_f32() / 0.08;
            (255. * (1. - ease(t))) as u8
        })
    }
}
struct Expansion {
    motion: Transition,
    handoff: Option<Handoff>,
}
impl Expansion {
    fn advance(&mut self, now: Instant) -> bool {
        let m = &self.motion;
        let Some(flight) = &m.flight else {
            return false;
        };
        if !m.id.alive() {
            return false;
        }
        let t = m.progress(now);
        // 系统过渡关闭后，实窗能立即显示。先让预览完整覆盖目标再还原。
        if t < 1. {
            return t == 0. || flight.draw(t, true);
        }
        let handoff = self
            .handoff
            .get_or_insert_with(|| Handoff::begin(now, m.id));
        let h = m.id.hwnd;
        let bounds = (handoff.positioned && unsafe { IsIconic(h) == 0 && IsWindowVisible(h) != 0 })
            .then(|| frame(h))
            .filter(|&r| width(r) > 0 && height(r) > 0);
        let alpha = handoff.opacity(now, bounds, flight.to);
        // 应用还原时 DWM 可能短暂无法更新，下一帧重试，保留已提交的画面。
        flight.render(t, true, alpha);
        alpha != 0
    }
}
struct Slide {
    from: i32,
    start: Instant,
}
// 外部打开的窗口已获得焦点，只平移真实窗口，避免重新最小化或逐帧缩放内容。
struct Arrival {
    id: Id,
    from: RECT,
    to: RECT,
    start: Instant,
    last_x: i32,
}
impl Arrival {
    fn advance(&mut self, progress: f32) -> bool {
        if !self.id.alive()
            || unsafe {
                IsIconic(self.id.hwnd) != 0
                    || IsWindowVisible(self.id.hwnd) == 0
                    || IsZoomed(self.id.hwnd) != 0
            }
        {
            return false;
        }
        let r = travel(self.from, self.to, progress);
        if self.last_x != r.left {
            place(
                self.id.hwnd,
                ptr::null_mut(),
                r,
                SWP_NOZORDER | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
            );
            self.last_x = r.left;
        }
        r.left != self.to.left
    }
}
impl Slide {
    fn width_at(&self, target: i32, now: Instant) -> i32 {
        let duration = if target > self.from {
            OPEN_TIME
        } else {
            CLOSE_TIME
        };
        self.value_at(target, now, duration)
    }
    fn value_at(&self, target: i32, now: Instant, duration: Duration) -> i32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / duration.as_secs_f32();
        self.from + ((target - self.from) as f32 * ease(t)).round() as i32
    }
}
fn animations_enabled() -> bool {
    let mut enabled: BOOL = 1;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            ptr::from_mut(&mut enabled).cast(),
            0,
        );
    }
    enabled != 0
}

pub(super) struct Panel {
    pub hwnd: HWND,
    palette: Palette,
    glass: Option<Glass>,
    motion: bool,
    fps: u32,
    switch_time: Duration,
    frames: Option<Frames>,
    last_frame: Instant,
    returning: Option<Transition>,
    opening: Option<Expansion>,
    arrival: Option<Arrival>,
    fonts: FontSet,
    dpi: u32,
    area: RECT,
    rows: i32,
    cards: Vec<Card>,
    hover: Option<usize>,
    offset: i32,
    goal: i32,
    pinned: bool,
    expanded: bool,
    extent: i32,
    locked: bool,
    slide: Option<Slide>,
    scroll: Option<Slide>,
    hide_at: Option<Instant>,
    wait_for_exit: bool,
    focus_failed: Option<Id>,
    pressed: Option<(Id, bool)>,
}

impl Panel {
    pub fn new(light: bool) -> Result<Self, String> {
        unsafe {
            let class = w!("PanTools.WindowManager");
            let instance = module_handle();
            let wc = WNDCLASSW {
                lpszClassName: class,
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance,
                hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                ..zeroed()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err("窗口管理注册失败".into());
            }
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class,
                w!("PanTools · 窗口管理"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null(),
            );
            if hwnd.is_null() {
                return Err("无法创建窗口管理侧栏".into());
            }
            Ok(Self {
                hwnd,
                palette: Palette::new(light),
                glass: None,
                motion: true,
                fps: super::DEFAULT_FPS.parse().unwrap(),
                switch_time: Duration::from_millis(super::DEFAULT_SWITCH_MS as u64),
                frames: None,
                last_frame: Instant::now(),
                returning: None,
                opening: None,
                arrival: None,
                fonts: FontSet::new(96),
                dpi: 96,
                area: zeroed(),
                rows: 6,
                cards: Vec::new(),
                hover: None,
                offset: 0,
                goal: 0,
                pinned: true,
                expanded: true,
                extent: 0,
                locked: false,
                slide: None,
                scroll: None,
                hide_at: None,
                wait_for_exit: false,
                focus_failed: None,
                pressed: None,
            })
        }
    }
    pub fn suspend(&mut self) {
        self.frames.take();
        self.arrival = None;
        self.opening = None;
        self.returning = None;
        self.slide = None;
        self.scroll = None;
        self.goal = self.offset;
        self.hide_at = None;
        self.wait_for_exit = false;
        self.cards.clear();
        self.hover = None;
        self.pressed = None;
        self.focus_failed = None;
        unsafe {
            KillTimer(self.hwnd, EDGE);
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }
    fn s(&self, n: i32) -> i32 {
        scale(n, self.dpi)
    }
    pub fn resize(&mut self, layout: &Layout, count: i32, pinned: bool) {
        match (glass::enabled(), self.glass.is_some()) {
            (true, false) => self.glass = Glass::new(self.hwnd),
            (false, true) => self.glass = None,
            _ => (),
        }
        self.returning = None;
        self.slide = None;
        if self.dpi != layout.dpi {
            self.dpi = layout.dpi;
            self.fonts = FontSet::new(self.dpi)
        }
        self.area = layout.bar;
        self.rows = count
            .min((height(self.area) - self.s(40)) / self.s(98))
            .max(1);
        if self.pinned != pinned {
            self.locked = false;
            self.wait_for_exit = false;
            self.expanded = pinned || self.extent == 0;
            self.hide_at =
                (!pinned && self.expanded).then(|| Instant::now() + Duration::from_millis(1600));
        }
        self.pinned = pinned;
        unsafe {
            if pinned {
                KillTimer(self.hwnd, EDGE);
            } else if SetTimer(self.hwnd, EDGE, 80, None) == 0 {
                // 边缘检测不可用时保留可操作的侧栏。
                self.expanded = true;
            }
        }
        self.extent = self.target_width();
        self.position(SWP_SHOWWINDOW);
        self.sync();
    }
    fn target_width(&self) -> i32 {
        if self.expanded {
            width(self.area)
        } else {
            self.s(GRIP)
        }
    }
    fn position(&self, flags: u32) {
        // 仅改变本屏范围内的可见宽度，左侧还有显示器时也不向邻屏溢出。
        let mut r = self.area;
        r.right = r.left + self.extent;
        place(self.hwnd, HWND_TOPMOST, r, flags);
    }
    pub fn toggle_overlay(&mut self) {
        self.locked = !self.expanded;
        self.wait_for_exit = !self.locked;
        self.set_expanded(self.locked);
    }
    fn set_expanded(&mut self, open: bool) {
        self.hide_at = None;
        if self.expanded == open {
            return;
        }
        self.expanded = open;
        if !open {
            self.hover = None;
            self.pressed = None;
        }
        self.slide = Some(Slide {
            from: self.extent,
            start: Instant::now(),
        });
        self.animate();
    }
    fn check_edge(&mut self) {
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } != 0 {
            self.pointer_at(pt.x, pt.y, Instant::now());
        }
    }
    // 收起时不能只等极窄的窗口收到 WM_MOUSEMOVE。只查询主屏工作区内的坐标，
    // 展开期间按完整栏宽判断，避免鼠标比动画移动得快时误收起。
    fn pointer_at(&mut self, x: i32, y: i32, now: Instant) {
        if self.pinned || self.locked {
            return;
        }
        // 主屏原点为 0，Shell 在左侧可能额外留出几像素的唤醒区。
        let mut area = self.area;
        if area.left <= self.s(4) {
            area.left = 0;
        }
        let inside = pt_in_rect(area, x, y);
        let edge = inside && x < self.area.left + self.s(10);
        if !edge {
            self.wait_for_exit = false;
        }
        if !self.expanded {
            if edge && !self.wait_for_exit {
                self.set_expanded(true);
            }
        } else if inside
            || self.pressed.is_some()
            || self.returning.is_some()
            || self.opening.is_some()
        {
            self.hide_at = None;
        } else if now >= *self.hide_at.get_or_insert(now + LEAVE_DELAY) {
            self.set_expanded(false);
        }
    }
    fn grip(&self) -> RECT {
        let center = height(self.area) / 2;
        RECT {
            left: self.s(1),
            right: self.s(GRIP - 1),
            top: center - self.s(34),
            bottom: center + self.s(34),
        }
    }
    fn viewport(&self) -> RECT {
        let visible = (self.cards.len() as i32).clamp(1, self.rows);
        let h = self.step() * visible;
        let top = (height(self.area) - h) / 2;
        RECT {
            left: self.s(7),
            top,
            right: width(self.area) - self.s(7),
            bottom: top + h,
        }
    }
    fn step(&self) -> i32 {
        let available = (height(self.area) - self.s(40)) / self.rows;
        available.min(width(self.area) * 3 / 5 + self.s(44)).max(1)
    }
    fn row(&self, i: usize) -> RECT {
        let v = self.viewport();
        let top = v.top + self.step() * i as i32 - self.offset;
        RECT {
            top,
            bottom: top + self.step() - self.s(5),
            ..v
        }
    }
    fn close_box(&self, row: RECT) -> RECT {
        RECT {
            left: row.right - self.s(26),
            top: row.bottom - self.s(28),
            right: row.right,
            bottom: row.bottom,
        }
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if self.extent != width(self.area) || !pt_in_rect(self.viewport(), x, y) {
            return None;
        }
        (0..self.cards.len()).find(|&i| pt_in_rect(self.row(i), x, y))
    }
    fn action_at(&self, x: i32, y: i32) -> Option<(Id, bool)> {
        let i = self.hit(x, y)?;
        let close = self.hover == Some(i) && pt_in_rect(self.close_box(self.row(i)), x, y);
        Some((self.cards[i].id, close))
    }
    pub fn focus_result(&mut self, failed: Option<Id>) {
        self.focus_failed = failed;
        self.redraw();
    }
    fn redraw(&self) {
        unsafe {
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }
    }
    #[cfg(test)]
    fn reset_scroll(&mut self) {
        self.goal = 0;
        self.offset = 0;
        self.hover = None
    }
    pub fn update_cards(&mut self, ids: Vec<Id>) {
        if self.focus_failed.is_some_and(|id| !ids.contains(&id)) {
            self.focus_failed = None;
        }
        if !self.cards.iter().map(|c| c.id).eq(ids.iter().copied()) {
            self.pressed = None;
            self.returning = None;
            if self.cards.len() != ids.len() {
                self.hover = None;
            }
        }
        let mut old = std::mem::take(&mut self.cards);
        self.cards = ids
            .into_iter()
            .map(|id| {
                let existing = old
                    .iter()
                    .position(|c| c.id == id)
                    .map(|i| old.swap_remove(i));
                let text = title(id.hwnd);
                let mut card = existing.unwrap_or_else(|| Card {
                    id,
                    text: String::new(),
                    thumb: None,
                    icon: None,
                    preview: unsafe { zeroed() },
                    emphasis: 0.,
                });
                card.text = if text.is_empty() {
                    class(id.hwnd)
                } else {
                    text
                };
                card
            })
            .collect();
        self.sync();
    }
    fn limit(&self) -> i32 {
        (self.cards.len() as i32 - self.rows).max(0) * self.step()
    }
    pub fn set_motion(&mut self, enabled: bool) {
        self.motion = enabled && animations_enabled();
        if !self.motion && self.frames.is_some() {
            self.finish_animation();
        }
    }
    pub fn set_timing(&mut self, fps: u32, switch_ms: i32) {
        self.fps = fps;
        self.switch_time = Duration::from_millis(switch_ms as u64);
    }
    fn return_target(&self, id: Id) -> Option<RECT> {
        let card = self.cards.iter().find(|c| c.id == id)?;
        let mut to = if !self.expanded {
            // 收起时没有 DWM 卡片。让切换缩回把手，无需重新弹开整栏。
            let center = height(self.area) / 2;
            RECT {
                left: 0,
                right: self.s(GRIP),
                top: center - self.s(2),
                bottom: center + self.s(2),
            }
        } else {
            let v = self.viewport();
            if card.thumb.is_none() || card.preview.top < v.top || card.preview.bottom > v.bottom {
                let y = if card.preview.top < v.top {
                    v.top
                } else {
                    v.bottom
                };
                RECT {
                    left: v.left,
                    right: v.left + self.s(16),
                    top: y - self.s(5),
                    bottom: y + self.s(5),
                }
            } else {
                card.preview
            }
        };
        to.left += self.area.left;
        to.right += self.area.left;
        to.top += self.area.top;
        to.bottom += self.area.top;
        Some(to)
    }
    pub fn cancel_switch(&mut self) {
        self.arrival = None;
        self.opening = None;
        self.returning = None;
    }
    pub fn motion(&self) -> bool {
        self.motion
    }
    pub fn arrive(&mut self, id: Id, from: RECT, to: RECT) {
        self.arrival = Some(Arrival {
            id,
            from,
            to,
            start: Instant::now(),
            last_x: from.left,
        });
        self.animate();
    }
    pub fn stop_arrival(&mut self, id: Id) {
        if self.arrival.as_ref().is_some_and(|a| a.id == id) {
            self.arrival = None;
        }
        if self
            .opening
            .as_ref()
            .is_some_and(|a| a.motion.id == id && a.handoff.is_some())
        {
            self.opening = None;
        }
    }
    pub fn opening(&self) -> bool {
        self.opening.is_some()
    }
    pub fn ready_to_restore(&self) -> bool {
        self.opening.as_ref().is_none_or(|r| r.handoff.is_some())
    }
    pub fn positioned(&mut self, id: Id) {
        if let Some(opening) = &mut self.opening
            && opening.motion.id == id
            && let Some(handoff) = &mut opening.handoff
        {
            handoff.positioned = true;
        }
    }
    pub fn open_from_slot(&mut self, id: Id, to: RECT, exchanging: bool) -> bool {
        if !self.motion {
            return false;
        }
        let Some(from) = self.return_target(id) else {
            return false;
        };
        let Some(flight) = Flight::new(id, from, to) else {
            return false;
        };
        // 收回先行，展开在后半程接力。两段共享用户设置的总时长。
        let delay = if exchanging {
            self.switch_time.mul_f32(0.32)
        } else {
            Duration::ZERO
        };
        self.opening = Some(Expansion {
            motion: Transition {
                id,
                start: Instant::now() + delay,
                duration: self.switch_time - delay,
                flight: Some(flight),
            },
            handoff: None,
        });
        self.animate();
        self.opening()
    }
    pub fn return_to_slot(&mut self, id: Id, from: RECT, front: Option<Id>) {
        if !self.motion || !id.alive() || unsafe { IsWindowVisible(id.hwnd) == 0 } {
            return;
        }
        let Some(to) = self.return_target(id) else {
            return;
        };
        let mut flight = Flight::new(id, from, to);
        // 任务栏或外部启动已把新窗口放到前台，旧窗口的动画不能再次挡住它。
        if let (Some(f), Some(main)) = (&flight, front)
            && main.alive()
            && unsafe { IsIconic(main.hwnd) == 0 }
        {
            let flags = SWP_NOSIZE | SWP_NOMOVE;
            place(f.hwnd, HWND_NOTOPMOST, f.bounds, flags);
            place(f.hwnd, main.hwnd, f.bounds, flags | SWP_SHOWWINDOW);
        }
        if flight.as_ref().is_some_and(|f| !f.draw(0., false)) {
            flight = None
        }
        self.returning = Some(Transition {
            id,
            start: Instant::now(),
            duration: if self.opening() {
                self.switch_time.mul_f32(0.59)
            } else {
                self.switch_time
            },
            flight,
        });
        self.sync();
        self.animate();
    }
    fn sync(&mut self) {
        let v = self.viewport();
        self.goal = self.goal.clamp(0, self.limit());
        self.offset = self.offset.clamp(0, self.limit());
        let s = |n| scale(n, self.dpi);
        let width_open = width(self.area);
        let reveal = (self.extent - s(GRIP)).max(0) as f32 / (width_open - s(GRIP)).max(1) as f32;
        for i in 0..self.cards.len() {
            let row = self.row(i);
            let card = &mut self.cards[i];
            if self.extent <= s(GRIP) || row.bottom <= v.top || row.top >= v.bottom {
                card.thumb = None;
                card.emphasis = 0.;
                continue;
            }
            if card.icon.is_none() {
                card.icon = Some(Icon::load(card.id.hwnd))
            }
            if card.thumb.is_none() {
                card.thumb = Thumb::new(self.hwnd, card.id.hwnd)
            }
            let returning = self.returning.as_ref().filter(|r| r.id == card.id);
            let t = returning.map_or(1., |r| ease(r.progress(Instant::now())));
            let inset = s(10) - (card.emphasis * s(4) as f32).round() as i32;
            let shift = if returning.is_some_and(|r| r.flight.is_none()) {
                ((1. - t) * s(12) as f32).round() as i32
            } else {
                0
            };
            let area = RECT {
                left: row.left + inset + shift,
                top: row.top + inset,
                right: row.right - inset,
                bottom: row.bottom - s(36),
            };
            let size = card.thumb.as_ref().and_then(Thumb::size);
            let full = RECT {
                top: i32::MIN,
                bottom: i32::MAX,
                ..v
            };
            let mut bounds = size
                .and_then(|size| projection(area, full, size))
                .map_or(area, |(r, _)| r);
            // 预览底边和标题保持固定间距，宽屏窗口不会离自己的标签过远。
            bounds.top += area.bottom - bounds.bottom;
            bounds.bottom = area.bottom;
            card.preview = bounds;
            // DWM 使用窗口坐标，需和下方 GDI 标签同步平移，并裁掉左边不可见部分。
            bounds.left += self.extent - width_open;
            bounds.right += self.extent - width_open;
            let clip = RECT {
                left: 0,
                right: self.extent,
                ..v
            };
            let alpha = (255. * reveal * (0.2 + 0.8 * t)) as u8;
            if !card
                .thumb
                .as_ref()
                .zip(size)
                .is_some_and(|(thumb, size)| thumb.show(bounds, clip, size, alpha))
            {
                card.thumb = None;
            }
        }
        self.redraw();
    }
    fn animate(&mut self) {
        if self.motion {
            if self.frames.is_none() {
                self.frames = Frames::new(self.hwnd, self.fps);
            }
            if let Some(frames) = &mut self.frames {
                if frames.running() {
                    return;
                }
                self.last_frame = Instant::now();
                if frames.schedule() {
                    return;
                }
            }
        }
        self.finish_animation();
    }
    fn finish_animation(&mut self) {
        self.frames.take();
        if let Some(mut arrival) = self.arrival.take() {
            arrival.advance(1.);
        }
        self.opening = None;
        self.returning = None;
        self.slide = None;
        self.scroll = None;
        self.offset = self.goal;
        if self.extent != self.target_width() {
            self.extent = self.target_width();
            self.position(0);
        }
        for (i, c) in self.cards.iter_mut().enumerate() {
            c.emphasis = if self.hover == Some(i) { 1. } else { 0. }
        }
        self.sync();
    }
    fn tick(&mut self) {
        if !self.frames.as_ref().is_some_and(Frames::running) {
            return;
        }
        let active = self.tick_at(Instant::now());
        if let Some(frames) = &mut self.frames {
            if !active {
                frames.stop();
            } else if !frames.schedule() {
                self.finish_animation();
            }
        }
    }
    fn tick_at(&mut self, now: Instant) -> bool {
        let dt = now.saturating_duration_since(self.last_frame);
        self.last_frame = now;
        // 展开预览和外部窗口平移由单独的窗口完成，不必逐帧重绘未变化的侧栏。
        let mut sidebar_changed =
            self.returning.is_some() || self.scroll.is_some() || self.slide.is_some();
        if let Some(a) = &mut self.arrival {
            let elapsed = now.saturating_duration_since(a.start).as_secs_f32();
            if !a.advance(elapsed / (self.switch_time.as_secs_f32() * 0.7)) {
                self.arrival = None;
            }
        }
        let target = self.target_width();
        if let Some(slide) = &self.slide {
            let extent = slide.width_at(target, now);
            if self.extent != extent {
                self.extent = extent;
                self.position(0);
            }
            if extent == target {
                self.slide = None;
                if self.expanded {
                    let mut pt = POINT { x: 0, y: 0 };
                    if unsafe { GetCursorPos(&mut pt) } != 0 {
                        self.hover = self.hit(pt.x - self.area.left, pt.y - self.area.top);
                    }
                }
            }
        }
        if let Some(scroll) = &self.scroll {
            self.offset = scroll.value_at(self.goal, now, SCROLL_TIME);
            if self.offset == self.goal {
                self.scroll = None;
            }
        }
        let mut hovering = false;
        let step = dt.as_secs_f32() / HOVER_TIME.as_secs_f32();
        for (i, c) in self.cards.iter_mut().enumerate() {
            let dest = if self.hover == Some(i) { 1. } else { 0. };
            let difference: f32 = dest - c.emphasis;
            sidebar_changed |= difference.abs() > 0.001;
            c.emphasis += difference.clamp(-step, step);
            hovering |= (dest - c.emphasis).abs() > 0.001;
        }
        if let Some(r) = &mut self.returning {
            let t = r.progress(now);
            if t >= 1. || !r.id.alive() || unsafe { IsWindowVisible(r.id.hwnd) == 0 } {
                self.returning = None
            } else if r.flight.as_ref().is_some_and(|f| !f.draw(t, false)) {
                r.flight = None
            }
        }
        if let Some(r) = &mut self.opening
            && !r.advance(now)
        {
            self.opening = None;
        }
        if sidebar_changed {
            self.sync();
        }
        hovering
            || self.arrival.is_some()
            || self.returning.is_some()
            || self.opening.is_some()
            || self.scroll.is_some()
            || self.slide.is_some()
    }
    fn mouse(&mut self, x: i32, y: i32) {
        unsafe {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut t);
        }
        self.pointer_at(self.area.left + x, self.area.top + y, Instant::now());
        let hit = self.hit(x, y);
        if self.hover != hit {
            self.hover = hit;
            self.animate()
        }
    }
    fn leave(&mut self) {
        self.hover = None;
        self.pressed = None;
        self.animate();
    }
    fn wheel(&mut self, delta: i32) {
        self.returning = None;
        self.goal = (self.goal - delta * self.step() / 120).clamp(0, self.limit());
        self.scroll = Some(Slide {
            from: self.offset,
            start: Instant::now(),
        });
        self.hover = None;
        self.animate();
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.frames.take();
        self.glass.take();
        self.cards.clear();
        PENDING.set(false);
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn wnd_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let x = l as i16 as i32;
    let y = (l >> 16) as i16 as i32;
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => {
                // 只有实际按下预览卡片时才让系统授予前台激活资格。背景和悬停不夺焦。
                let mut activate = false;
                if (l >> 16) as u16 == WM_LBUTTONDOWN as u16 {
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    ScreenToClient(h, &mut pt);
                    with_session(|s| {
                        activate = h == s.panel.hwnd
                            && matches!(s.panel.action_at(pt.x, pt.y), Some((_, false)));
                    });
                }
                return if activate { MA_ACTIVATE } else { MA_NOACTIVATE } as isize;
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = zeroed();
                let dc = BeginPaint(h, &mut ps);
                with_session(|s| s.panel.paint(h, dc));
                EndPaint(h, &ps);
            }
            WM_CLOSE => crate::app::post_action(crate::app::AppAction::LaunchTool(
                "window_manager".into(),
                None,
            )),
            APPBAR => match w as u32 {
                // 退让时会注销 AppBar，不能依赖之后成对的结束通知。
                ABN_FULLSCREENAPP => schedule(h),
                ABN_POSCHANGED | ABN_STATECHANGE => {
                    SetTimer(h, ARRANGE, 100, None);
                }
                _ => (),
            },
            MANUAL => with_session(|s| {
                s.panel.stop_arrival(Id::get(l as HWND));
                if w as u32 == EVENT_SYSTEM_MOVESIZEEND {
                    s.manual(l as HWND);
                }
            }),
            FOREGROUND if GetForegroundWindow() == l as HWND => {
                with_session(|s| s.refresh_for(l as HWND, false))
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                with_session(|s| {
                    if h == s.panel.hwnd {
                        SetTimer(h, ARRANGE, 100, None);
                    }
                });
            }
            FRAME => with_session(|s| {
                if h == s.panel.hwnd && !s.paused {
                    s.panel.tick();
                    s.finish_opening();
                }
            }),
            WM_TIMER => {
                if w != EDGE {
                    KillTimer(h, w);
                }
                if w == REFRESH {
                    PENDING.set(false)
                }
                with_session(|s| match w {
                    ARRANGE | REFRESH => s.refresh(w == ARRANGE),
                    CHECK_FOCUS => s.check_focus(),
                    EDGE if !s.paused && !s.pinned => s.panel.check_edge(),
                    _ => (),
                });
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_MOUSEWHEEL | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                with_session(|s| {
                    if h != s.panel.hwnd || s.paused {
                        return;
                    }
                    match msg {
                        WM_MOUSEMOVE => s.panel.mouse(x, y),
                        WM_MOUSELEAVE => s.panel.leave(),
                        WM_MOUSEWHEEL => s.panel.wheel((w >> 16) as i16 as i32),
                        WM_LBUTTONDOWN => s.panel.pressed = s.panel.action_at(x, y),
                        _ => {
                            if let Some((id, close)) = s.panel.pressed.take()
                                && s.panel.action_at(x, y) == Some((id, close))
                            {
                                s.activate(id, close);
                            }
                        }
                    }
                })
            }
            _ => return DefWindowProcW(h, msg, w, l),
        }
    }
    0
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod native;
