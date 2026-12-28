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
    fn paint(&mut self, h: HWND, dc: HDC) {
        let mut client: RECT = unsafe { zeroed() };
        unsafe {
            GetClientRect(h, &mut client);
        }
        if let Some(glass) = &self.glass {
            if glass.paint(dc, client, self.palette.light, |canvas| {
                self.paint_content(canvas, client)
            }) {
                return;
            }
            self.glass = None;
        }
        let buffer = DoubleBuffer::new(dc, width(client), height(client));
        let canvas = buffer.as_ref().map_or(dc, |b| b.hdc);
        self.palette.background(canvas, client);
        self.paint_content(canvas, client);
        if let Some(b) = buffer {
            b.present(dc)
        }
    }
    fn paint_content(&self, canvas: HDC, mut client: RECT) {
        let style = &self.palette;
        if self.extent <= self.s(GRIP) {
            let color = if self.returning.is_some() {
                style.ink
            } else {
                style.muted
            };
            fill_round_rect(canvas, self.grip(), self.s(2), color, None);
            return;
        }
        unsafe {
            SaveDC(canvas);
            SetViewportOrgEx(canvas, self.extent - width(self.area), 0, ptr::null_mut());
        }
        client.right = width(self.area);
        let v = self.viewport();
        let flags = DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
        let caption = |text: &str, bounds: RECT, font, color, format| {
            if self.glass.is_some() {
                let shade = if style.light {
                    rgb(248, 250, 255)
                } else {
                    rgb(36, 44, 55)
                };
                let shadow = RECT {
                    top: bounds.top + self.s(1),
                    bottom: bounds.bottom + self.s(1),
                    ..bounds
                };
                draw_text(canvas, text, shadow, font, shade, format);
            }
            draw_text(canvas, text, bounds, font, color, format);
        };
        if self.focus_failed.is_some() {
            let header = RECT {
                left: 0,
                top: 0,
                right: width(client),
                bottom: self.s(20),
            };
            caption(
                "请从任务栏激活",
                header,
                self.fonts.caption,
                TEXT_DANGER,
                flags | DT_CENTER,
            );
        }
        if self.cards.is_empty() {
            caption(
                "暂无其他窗口",
                self.row(0),
                self.fonts.caption,
                style.muted,
                flags | DT_CENTER,
            );
        }
        unsafe {
            SaveDC(canvas);
            IntersectClipRect(canvas, v.left, v.top, v.right, v.bottom);
        }
        for (i, c) in self.cards.iter().enumerate() {
            let row = self.row(i);
            if row.top >= v.bottom || row.bottom <= v.top {
                continue;
            }
            let hot = self.hover == Some(i);
            let tone = (row.top + row.bottom) as f32 / (height(client) * 2).max(1) as f32;
            let pulse = self
                .returning
                .as_ref()
                .filter(|r| r.id == c.id)
                .map_or(0., |r| 1. - r.progress(Instant::now()));
            let emphasis = c.emphasis.max(pulse);
            let frame = expand(c.preview, self.s(if self.glass.is_some() { 2 } else { 4 }));
            if width(frame) > 0 && height(frame) > 0 {
                style.preview(
                    canvas,
                    frame,
                    self.glass.is_none().then_some(tone),
                    emphasis,
                    self.dpi,
                );
            }
            if c.thumb.is_none()
                && let Some(icon) = &c.icon
            {
                let side = self.s(32).min(height(frame) - self.s(6));
                if side > 0 {
                    icon.draw(
                        canvas,
                        (frame.left + frame.right - side) / 2,
                        (frame.top + frame.bottom - side) / 2,
                        side,
                    );
                }
            }
            let close = self.close_box(row);
            let icon_size = self.s(20);
            let left = row.left + self.s(7);
            let right = if hot {
                close.left
            } else {
                row.right - self.s(7)
            };
            let gap = self.s(6);
            let label_width = measure_text_width(canvas, &c.text, self.fonts.caption);
            let start = left + ((right - left - label_width - icon_size - gap) / 2).max(0);
            if let Some(icon) = &c.icon {
                icon.draw(
                    canvas,
                    start,
                    close.top + (height(close) - icon_size) / 2,
                    icon_size,
                );
            }
            let label = RECT {
                left: start + icon_size + gap,
                right,
                top: close.top,
                bottom: close.bottom,
            };
            caption(&c.text, label, self.fonts.caption, style.ink, flags);
            if hot {
                let cx = (close.left + close.right) / 2;
                let cy = (close.top + close.bottom) / 2;
                draw_circle(canvas, cx, cy, self.s(8), rgb(228, 83, 78));
                draw_text(
                    canvas,
                    "×",
                    close,
                    self.fonts.body_bold,
                    BG_SURFACE,
                    flags | DT_CENTER,
                );
            }
        }
        unsafe {
            RestoreDC(canvas, -1);
        }
        if self.limit() > 0 {
            let bar = (height(v) * self.rows / self.cards.len() as i32).max(self.s(12));
            let top = v.top + (height(v) - bar) * self.offset / self.limit();
            let track = RECT {
                left: v.right + self.s(2),
                right: v.right + self.s(5),
                top,
                bottom: top + bar,
            };
            fill_round_rect(canvas, track, self.s(2), style.scroll, None);
            let first = self.offset / self.step() + 1;
            let range = format!(
                "{}–{}  /  {}",
                first,
                first + self.rows - 1,
                self.cards.len()
            );
            let footer = RECT {
                left: 0,
                top: v.bottom,
                right: width(client),
                bottom: v.bottom + self.s(20),
            };
            caption(
                &range,
                footer,
                self.fonts.badge,
                style.muted,
                flags | DT_CENTER,
            );
        }

        unsafe {
            RestoreDC(canvas, -1);
        }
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
mod tests {
    use super::*;
    #[test]
    fn handoff_waits_for_stable_bounds_and_fades_only_once() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let a = RECT {
            left: 8,
            top: 8,
            right: 800,
            bottom: 600,
        };
        let b = RECT { left: 40, ..a };
        let mut h = Handoff::new(start);
        assert_eq!(h.opacity(at(0), None, a), 255);
        assert_eq!(h.opacity(at(16), Some(b), a), 255);
        assert_eq!(h.opacity(at(32), Some(a), a), 255);
        assert_eq!(h.opacity(at(48), Some(a), a), 255);
        assert_eq!(h.opacity(at(64), Some(a), a), 255);
        let mid = h.opacity(at(104), Some(a), a);
        assert!((1..255).contains(&mid));
        assert!(h.opacity(at(124), None, a) < mid);
        assert_eq!(h.opacity(at(144), Some(b), a), 0);

        let mut constrained = Handoff::new(start);
        assert_eq!(constrained.opacity(at(45), Some(b), a), 255);
        assert_eq!(constrained.opacity(at(120), Some(b), a), 255);
        assert_eq!(constrained.opacity(at(140), Some(b), a), 255);
        assert!(constrained.opacity(at(180), Some(b), a) < 255);

        let mut stalled = Handoff::new(start);
        assert_eq!(stalled.opacity(at(300), None, a), 255);
        assert_eq!(stalled.opacity(at(500), None, a), 0);

        let mut fallback = Handoff::begin(start, Id::get(ptr::null_mut()));
        assert_eq!(fallback.opacity(at(16), Some(a), a), 255);
        assert_eq!(fallback.opacity(at(64), Some(a), a), 255);
        assert_eq!(fallback.opacity(at(160), Some(a), a), 255);
        assert_eq!(fallback.opacity(at(196), Some(a), a), 255);
        assert_eq!(fallback.opacity(at(276), Some(a), a), 0);
    }
    #[test]
    fn hidden_animation_clock_only_requests_frames_while_moving() {
        for fps in [30, 60, 120, 240] {
            let mut panel = Panel::new(false).unwrap();
            panel.set_timing(fps, 650);
            assert_eq!(panel.switch_time, Duration::from_millis(650));
            panel.area = RECT {
                left: 0,
                top: 0,
                right: 180,
                bottom: 900,
            };
            panel.extent = panel.s(GRIP);
            panel.expanded = false;
            let mut msg: MSG = unsafe { zeroed() };
            let receive =
                |msg: &mut MSG, h| unsafe { PeekMessageW(msg, h, FRAME, FRAME, PM_REMOVE) != 0 };
            let started = Instant::now();
            panel.set_expanded(true);
            let mut count = 0;
            while panel.frames.as_ref().unwrap().running() {
                assert!(started.elapsed() < Duration::from_secs(3));
                if receive(&mut msg, panel.hwnd) {
                    assert!(!receive(&mut msg, panel.hwnd));
                    panel.tick();
                    count += 1;
                } else {
                    std::thread::sleep(Duration::from_micros(300));
                }
            }
            assert!(count > 0);
            assert!(started.elapsed() >= OPEN_TIME * 9 / 10);
            assert_eq!(panel.extent, width(panel.area));
            assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
            assert!(!receive(&mut msg, panel.hwnd));
        }
    }
    #[test]
    fn edge_reopens_hidden_previews_without_mouse_messages() {
        let mut panel = Panel::new(false).unwrap();
        let source = Panel::new(false).unwrap();
        let id = Id::get(source.hwnd);
        let src = RECT {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480,
        };
        place(source.hwnd, ptr::null_mut(), src, SWP_NOZORDER);
        panel.pinned = false;
        panel.expanded = false;
        for dpi in [96, 120, 144, 192] {
            panel.dpi = dpi;
            panel.area = RECT {
                left: 2,
                top: 20,
                right: 2 + panel.s(180),
                bottom: 20 + panel.s(900),
            };
            panel.extent = panel.target_width();
            panel.position(0);
            panel.update_cards(vec![id]);
            assert!(panel.cards[0].thumb.is_none());
            let tab = panel.return_target(id).unwrap();
            assert_eq!(width(tab), panel.s(GRIP));
            let start = Instant::now();
            // 左侧副屏、底部任务栏都不能唤出主屏侧栏。
            panel.pointer_at(-1, 120, start);
            panel.pointer_at(0, panel.area.bottom, start);
            assert!(!panel.expanded);
            panel.pointer_at(0, 120, start);
            assert!(panel.expanded);
            let opening = panel.slide.as_ref().unwrap().start;
            panel.tick_at(opening + OPEN_TIME / 2);
            let middle = panel.extent;
            assert!(middle > panel.s(GRIP) && middle < width(panel.area));
            panel.pointer_at(panel.area.right - 1, 120, opening + OPEN_TIME / 2);
            assert!(panel.hide_at.is_none());
            let open = opening + OPEN_TIME;
            panel.tick_at(open);
            assert_eq!(panel.extent, width(panel.area));
            assert_eq!(width(rect(panel.hwnd)), panel.extent);
            assert!(panel.cards[0].thumb.is_some());
            assert!(width(panel.return_target(id).unwrap()) > width(tab));
            // 短暂离开再回来，旧的收起期限必须作废。
            panel.pointer_at(1000, 120, open);
            panel.pointer_at(50, 120, open + LEAVE_DELAY / 2);
            panel.pointer_at(1000, 120, open + LEAVE_DELAY);
            assert!(panel.expanded);
            panel.pointer_at(1000, 120, open + LEAVE_DELAY * 2);
            assert!(!panel.expanded);
            let closing = panel.slide.as_ref().unwrap().start;
            panel.tick_at(closing + CLOSE_TIME);
            assert_eq!(panel.extent, panel.s(GRIP));
            assert!(panel.cards[0].thumb.is_none());
            assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
        }
    }
    #[test]
    fn overlay_shortcut_respects_lock_and_rearms_on_exit_without_motion() {
        let mut panel = Panel::new(true).unwrap();
        panel.set_motion(false);
        panel.pinned = false;
        panel.expanded = false;
        panel.area = RECT {
            left: 0,
            top: 0,
            right: 180,
            bottom: 900,
        };
        panel.extent = panel.target_width();
        let now = Instant::now();
        panel.toggle_overlay();
        panel.pointer_at(600, 120, now);
        panel.pointer_at(600, 120, now + LEAVE_DELAY * 2);
        assert!(panel.locked && panel.expanded);
        assert_eq!(panel.extent, 180);
        panel.toggle_overlay();
        panel.pointer_at(0, 120, now);
        assert!(!panel.expanded);
        panel.pointer_at(600, 120, now);
        panel.pointer_at(8, 120, now);
        assert!(panel.expanded && !panel.locked);
        assert!(panel.slide.is_none());
        assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
    }
    #[test]
    fn hidden_sidebar_paints_both_palettes_and_hover_controls() {
        let source = Panel::new(false).unwrap();
        let mut panel = Panel::new(false).unwrap();
        panel.area = RECT {
            left: 0,
            top: 0,
            right: 180,
            bottom: 650,
        };
        panel.extent = width(panel.area);
        panel.rows = 4;
        place(panel.hwnd, ptr::null_mut(), panel.area, SWP_NOZORDER);
        let src = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 800,
        };
        place(source.hwnd, ptr::null_mut(), src, SWP_NOZORDER);
        panel.update_cards(vec![Id::get(source.hwnd); 5]);
        for (c, label) in panel.cards.iter_mut().zip([
            "文件资源管理器",
            "PanTools – Visual Studio Code",
            "笔记",
            "浏览器",
            "设置",
        ]) {
            c.text = label.to_string();
        }
        panel.hover = Some(1);
        panel.set_motion(false);
        panel.animate();
        let dc = unsafe { GetDC(panel.hwnd) };
        let buffer = DoubleBuffer::new(dc, 180, 650).unwrap();
        unsafe {
            ReleaseDC(panel.hwnd, dc);
        }
        let pixel = |x, y| unsafe { GetPixel(buffer.hdc, x, y) };
        let close = panel.close_box(panel.row(1));
        for light in [false, true] {
            panel.palette = Palette::new(light);
            panel.paint(panel.hwnd, buffer.hdc);
            let top = pixel(1, 1);
            assert_ne!(top, pixel(1, 648));
            assert_eq!((top & 255) > 128, light);
            assert_eq!(pixel(close.left + 7, close.top + 14), rgb(228, 83, 78));
        }
        assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
    }
    #[test]
    fn hidden_panel_scroll_hit_test_and_release() {
        let mut panel = Panel::new(false).unwrap();
        let h = panel.hwnd;
        let sources: Vec<_> = (0..8).map(|_| Panel::new(false).unwrap()).collect();
        let ids: Vec<_> = sources
            .iter()
            .map(|src| {
                unsafe {
                    SetWindowPos(
                        src.hwnd,
                        ptr::null_mut(),
                        0,
                        0,
                        640,
                        480,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                Id::get(src.hwnd)
            })
            .collect();
        for dpi in [96, 120, 144, 192] {
            panel.dpi = dpi;
            panel.area = RECT {
                left: 0,
                top: 0,
                right: panel.s(180),
                bottom: panel.s(900),
            };
            panel.extent = width(panel.area);
            panel.reset_scroll();
            panel.update_cards(ids.clone());
            let row = panel.row(0);
            let x = row.left + panel.s(10);
            let y = row.top + panel.s(8);
            assert_eq!(panel.action_at(x, y), Some((ids[0], false)));
            assert!(panel.action_at(x, row.top - 1).is_none());
            panel.hover = Some(0);
            assert_eq!(
                panel.action_at(row.right - 2, row.bottom - 2),
                Some((ids[0], true))
            );
            panel.pressed = panel.action_at(row.right - 2, row.bottom - 2);
            panel.update_cards(ids[1..].to_vec());
            assert!(panel.pressed.is_none());
            panel.wheel(-120);
            panel.tick_at(Instant::now() + SCROLL_TIME);
            assert_eq!(panel.offset, panel.step());
            assert_eq!(panel.action_at(x, y), Some((ids[2], false)));
            assert!(panel.cards[0].thumb.is_none());
            assert_eq!(panel.cards.iter().filter(|c| c.thumb.is_some()).count(), 6);
            let slot = panel.row(4);
            let mut swapped = ids[1..].to_vec();
            swapped[4] = ids[0];
            panel.update_cards(swapped);
            assert!(same(slot, panel.row(4)));
            assert_eq!((panel.offset, panel.goal), (panel.step(), panel.step()));
            assert_eq!(panel.action_at(x, y), Some((ids[2], false)));
            assert_eq!(
                panel.action_at(x, slot.top + panel.s(8)),
                Some((ids[0], false))
            );
            panel.set_motion(false);
            panel.wheel(120);
            assert_eq!((panel.offset, panel.goal), (0, 0));
            panel.motion = true;
            panel.extent = panel.s(2);
            panel.sync();
            assert!(panel.cards.iter().all(|c| c.thumb.is_none()));
            assert!(panel.action_at(x, y).is_none());
        }
        assert_eq!(unsafe { IsWindowVisible(h) }, 0);
        drop(panel);
        assert_eq!(unsafe { IsWindow(h) }, 0);
    }
    #[test]
    fn return_path_eases_into_the_clicked_slot_without_overshoot() {
        let from = RECT {
            left: 180,
            top: 12,
            right: 1908,
            bottom: 1020,
        };
        let to = RECT {
            left: 17,
            top: 225,
            right: 163,
            bottom: 310,
        };
        assert!(same(travel(from, to, 0.), from));
        assert!(same(travel(from, to, 1.2), to));
        assert!(ease(0.1) < 0.06 && ease(0.9) > 0.96);
        assert!((0.5..0.65).contains(&ease(0.5)));
        let mid = travel(from, to, 0.5);
        assert!(width(mid) - width(to) < width(from) - width(mid));
        let mut previous = from;
        for i in 1..=20 {
            let r = travel(from, to, i as f32 / 20.);
            assert!(r.left <= previous.left && r.left >= to.left);
            assert!(r.top >= previous.top && r.top <= to.top);
            assert!(r.right <= previous.right && r.right >= to.right);
            assert!(r.bottom <= previous.bottom && r.bottom >= to.bottom);
            previous = r;
        }
    }
    #[test]
    fn hidden_flight_releases_overlay_when_source_closes() {
        let mut panel = Panel::new(false).unwrap();
        let source = Panel::new(false).unwrap();
        let work = monitor_info().rcWork;
        let from = RECT {
            right: work.left + 360,
            bottom: work.top + 240,
            ..work
        };
        let to = RECT {
            left: 0,
            top: 0,
            right: 144,
            bottom: 96,
        };
        place(source.hwnd, ptr::null_mut(), from, SWP_NOZORDER);
        let id = Id::get(source.hwnd);
        let flight = Flight::new(id, from, to).unwrap();
        let h = flight.hwnd;
        assert_eq!(unsafe { IsWindowVisible(h) }, 0);
        assert!(
            flight
                .thumb
                .as_ref()
                .unwrap()
                .show(to, to, flight.size, 200)
        );
        panel.returning = Some(Transition {
            id,
            start: Instant::now(),
            duration: panel.switch_time,
            flight: Some(flight),
        });
        drop(source);
        panel.tick_at(Instant::now());
        assert!(panel.returning.is_none());
        assert_eq!(unsafe { IsWindow(h) }, 0);
    }
    #[test]
    fn partial_preview_keeps_aspect_and_clips_the_source() {
        let area = RECT {
            left: 10,
            top: -50,
            right: 210,
            bottom: 70,
        };
        let v = RECT { top: 0, ..area };
        let (d, s) = projection(area, v, SIZE { cx: 1000, cy: 500 }).unwrap();
        assert_eq!((d.left, d.top, d.right, d.bottom), (10, 0, 210, 60));
        assert_eq!((s.top, s.bottom), (200, 500));
        let side = RECT { left: 110, ..v };
        let (d, s) = projection(area, side, SIZE { cx: 1000, cy: 500 }).unwrap();
        assert_eq!((d.left, d.right, s.left, s.right), (110, 210, 500, 1000));
        assert!(projection(area, v, SIZE { cx: 0, cy: 500 }).is_none());
    }
}

#[cfg(test)]
mod native {
    use super::super::{Command, command, shutdown, start};
    use super::*;
    use crate::app::config::ToolConfig;
    use std::{
        os::windows::process::CommandExt,
        process::{Child, Command as Process},
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId};
    const TEST: &str = "window_manager::panel::native::desktop_session";
    const FIXTURE_COLOR: u32 = rgb(29, 119, 82);
    fn pump(ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            unsafe {
                let mut msg = zeroed();
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            thread::sleep(Duration::from_millis(4));
        }
    }
    #[test]
    #[ignore = "需要可见 DWM 桌面，使用测试色块验证侧栏背景"]
    fn frosted_sidebar() {
        unsafe {
            use windows_sys::Win32::UI::HiDpi::*;
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let work = monitor_info().rcWork;
            let (x, y) = (work.left + 32, work.top + 48);
            let r = RECT {
                left: x,
                top: y,
                right: x + 240,
                bottom: y + 360,
            };
            let bg = Panel::new(false).unwrap();
            place(bg.hwnd, HWND_TOPMOST, r, SWP_SHOWWINDOW);
            UpdateWindow(bg.hwnd);
            let dc = GetDC(bg.hwnd);
            let mut area = zeroed();
            GetClientRect(bg.hwnd, &mut area);
            fill_rect(dc, area, rgb(16, 30, 76));
            fill_rect(dc, RECT { top: 180, ..area }, rgb(203, 229, 246));
            ReleaseDC(bg.hwnd, dc);
            pump(80);
            assert!(glass::enabled(), "需要开启 Windows 透明效果并关闭高对比度");
            for light in [false, true] {
                let mut panel = Panel::new(light).unwrap();
                let h = panel.hwnd;
                panel.glass = Some(Glass::new(h).unwrap());
                panel.area = r;
                panel.extent = width(r);
                panel.rows = 2;
                place(h, HWND_TOPMOST, r, SWP_SHOWWINDOW);
                panel.update_cards(vec![Id::get(bg.hwnd); 2]);
                panel.cards[0].text = "文件资源管理器".into();
                panel.cards[1].text = "Visual Studio Code".into();
                panel.hover = Some(0);
                panel.sync();
                UpdateWindow(h);
                let dc = GetDC(h);
                panel.paint(h, dc);
                ReleaseDC(h, dc);
                assert!(panel.glass.is_some());
                pump(240);
                DwmFlush();
                let dc = GetDC(ptr::null_mut());
                let [top, above, below, bottom] =
                    [60, 179, 180, 290].map(|v| (GetPixel(dc, x + 20, y + v) & 255) as i32);
                let close = panel.close_box(panel.row(0));
                let red = GetPixel(dc, x + close.left + 7, y + close.top + 14);
                let preview = panel.cards[0].preview;
                let blue = GetPixel(dc, x + 120, y + preview.top + 20);
                ReleaseDC(ptr::null_mut(), dc);
                // 两块底色仍可分辨，分界线已模糊，前景色不随背景淡化。
                assert!(bottom - top > 115 && top < above && below < bottom);
                assert!((above - below).abs() < 8);
                assert!(top < 60 && bottom > 140, "背景透色不足 {top}–{bottom}");
                assert_eq!(red, rgb(228, 83, 78));
                assert_eq!(blue, rgb(16, 30, 76));
            }
        }
    }
    #[test]
    #[ignore = "需要可见的 DWM 桌面，短暂显示两块无焦点测试色块"]
    fn transparent_flight() {
        unsafe {
            use windows_sys::Win32::UI::HiDpi::*;
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let work = monitor_info().rcWork;
            let (x, y) = (work.left + 24, work.top + 24);
            let from = RECT {
                left: x,
                top: y,
                right: x + 176,
                bottom: y + 96,
            };
            let to = RECT {
                right: x + 12,
                bottom: y + 52,
                ..from
            };
            let fixture = Panel::new(false).unwrap();
            let sample = Panel::new(false).unwrap();
            let background = rgb(24, 38, 56);
            let source = rgb(42, 162, 126);
            for (h, color) in [(sample.hwnd, source), (fixture.hwnd, background)] {
                place(h, HWND_TOPMOST, from, SWP_SHOWWINDOW);
                UpdateWindow(h);
                let dc = GetDC(h);
                let mut area = zeroed();
                GetClientRect(h, &mut area);
                fill_rect(dc, area, color);
                if h == sample.hwnd {
                    fill_rect(dc, RECT { right: 44, ..area }, rgb(0, 0, 0));
                    fill_rect(dc, RECT { left: 132, ..area }, rgb(255, 255, 255));
                }
                ReleaseDC(h, dc);
            }
            let pixel = |x, y| {
                let dc = GetDC(ptr::null_mut());
                let color = GetPixel(dc, x, y);
                ReleaseDC(ptr::null_mut(), dc);
                color
            };
            let settle = || {
                pump(45);
                DwmFlush();
            };
            settle();
            assert_eq!(pixel(x + 8, y + 8), background, "未显示测试底板");
            let flight = Flight::new(Id::get(sample.hwnd), from, to).unwrap();
            assert!(flight.draw(0., false));
            settle();
            assert!((pixel(x + 16, y + 48) & 255) < 12, "预览内的纯黑内容被抠除");
            assert!((pixel(x + 160, y + 48) & 255) > 210, "预览内的白色内容丢失");
            assert!(flight.draw(0.45, false));
            settle();
            let r = travel(from, to, 0.45);
            let cx = (r.left + r.right) / 2;
            let cy = (r.top + r.bottom) / 2;
            let center = pixel(cx, cy);
            let edge = pixel(cx, r.top + 2);
            assert!(
                (center >> 8 & 255) > 100 && (center & 255) < 65,
                "预览内容未正确合成"
            );
            assert_eq!(edge, background, "预览外沿漏出底色");
            assert_eq!(pixel(x + 160, y + 48), background, "缩放后残留上一帧");
            assert!(flight.draw(0.75, false));
            settle();
            let late = travel(from, to, 0.75);
            let green =
                pixel((late.left + late.right) / 2, (late.top + late.bottom) / 2) >> 8 & 255;
            assert!((45..120).contains(&green), "预览未逐渐淡出");
            assert_eq!(pixel(cx, cy), background, "淡出时残留上一帧");
            assert!(flight.draw(1., false));
            settle();
            assert_eq!(pixel(x + 6, y + 26), background, "预览末帧未完全透明");
            drop(flight);
            ShowWindow(sample.hwnd, SW_SHOWMINNOACTIVE);
            settle();
            let incoming = Flight::new(Id::get(sample.hwnd), to, from).unwrap();
            assert!(incoming.draw(0.55, true));
            settle();
            let mid = travel(to, from, 0.55);
            let green = pixel((mid.left + mid.right) / 2, (mid.top + mid.bottom) / 2);
            assert!(
                (green >> 8 & 255) > 110,
                "最小化预览内容丢失 {green:x} {}x{}",
                incoming.size.cx,
                incoming.size.cy
            );
            assert_eq!(pixel(x + 170, y + 8), background, "展开边缘不透明");
            let start = Instant::now();
            let mut expansion = Expansion {
                motion: Transition {
                    id: Id::get(sample.hwnd),
                    start,
                    duration: Duration::from_millis(100),
                    flight: Some(incoming),
                },
                handoff: None,
            };
            let last = start + expansion.motion.duration;
            assert!(expansion.advance(last - Duration::from_millis(12)));
            assert!(expansion.handoff.is_none());
            assert!(expansion.advance(last - Duration::from_millis(6)));
            assert!(expansion.handoff.is_none(), "未覆盖目标区域前不得还原实窗");
            assert!(expansion.advance(last));
            assert!(expansion.handoff.as_ref().unwrap().restore.is_some());
            settle();
            assert_eq!(pixel(x + 88, y + 48), source);
            ShowWindow(sample.hwnd, SW_SHOWNOACTIVATE);
            place(
                sample.hwnd,
                expansion.motion.flight.as_ref().unwrap().hwnd,
                from,
                SWP_SHOWWINDOW,
            );
            UpdateWindow(sample.hwnd);
            let dc = GetDC(sample.hwnd);
            let mut area = zeroed();
            GetClientRect(sample.hwnd, &mut area);
            fill_rect(dc, area, source);
            ReleaseDC(sample.hwnd, dc);
            expansion.handoff.as_mut().unwrap().positioned = true;
            for ms in [20, 40, 60, 80, 100, 120, 140] {
                assert_eq!(
                    expansion.advance(last + Duration::from_millis(ms)),
                    ms < 140
                );
                settle();
                assert_eq!(pixel(x + 88, y + 48), source, "交接时露出底板 {ms}ms");
            }
            assert!(expansion.handoff.as_ref().unwrap().restore.is_none());
            drop(expansion);
            settle();
            assert_eq!(pixel(x + 88, y + 48), source, "移除预览时露出底板");
            ShowWindow(sample.hwnd, SW_HIDE);
            settle();
            assert_eq!(pixel(x + 88, y + 48), background);
        }
    }
    struct Fixtures(Child);
    impl Drop for Fixtures {
        fn drop(&mut self) {
            shutdown();
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    struct TestDesktop(HDESK, HDESK);
    impl TestDesktop {
        fn attach(name: &str) -> Self {
            unsafe {
                let original = GetThreadDesktop(GetCurrentThreadId());
                let desktop = CreateDesktopW(
                    crate::app::ui::to_wide(name).as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    DESKTOP_CREATEWINDOW
                        | DESKTOP_READOBJECTS
                        | DESKTOP_WRITEOBJECTS
                        | DESKTOP_ENUMERATE
                        | DESKTOP_HOOKCONTROL
                        | DESKTOP_CREATEMENU,
                    ptr::null(),
                );
                assert!(!desktop.is_null(), "CreateDesktop {}", GetLastError());
                assert_ne!(
                    SetThreadDesktop(desktop),
                    0,
                    "SetThreadDesktop {}",
                    GetLastError()
                );
                Self(original, desktop)
            }
        }
    }
    impl Drop for TestDesktop {
        fn drop(&mut self) {
            unsafe {
                SetThreadDesktop(self.0);
                CloseDesktop(self.1);
            }
        }
    }
    #[test]
    #[ignore = "在隔离的 Windows 桌面上验证双向动画、最小化、关闭与恢复"]
    fn single_stage() {
        let name = format!("PanToolsTest_{}", std::process::id());
        let _desktop = TestDesktop::attach(&name);
        unsafe {
            use windows_sys::Win32::UI::HiDpi::*;
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let exe = std::env::current_exe().unwrap();
            let fixtures = Fixtures(
                Process::new(&exe)
                    .args(["--ignored", "--exact", TEST])
                    .env("PANTOOLS_WINDOW_FIXTURE", "1")
                    .env("PANTOOLS_TEST_DESKTOP", name)
                    .creation_flags(0x08000000)
                    .spawn()
                    .unwrap(),
            );
            let find = || {
                windows()
                    .into_iter()
                    .filter(|&h| Id::get(h).pid == fixtures.0.id() && candidate(h).is_some())
                    .collect::<Vec<_>>()
            };
            for _ in 0..100 {
                if find().len() == 5 {
                    break;
                }
                pump(20);
            }
            let original = find().into_iter().map(|h| (h, rect(h))).collect::<Vec<_>>();
            assert_eq!(original.len(), 5);
            let visible = || {
                find()
                    .into_iter()
                    .filter(|&h| IsIconic(h) == 0)
                    .collect::<Vec<_>>()
            };
            let mut cfg = ToolConfig::default();
            cfg.settings.insert(
                "include".into(),
                exe.file_name().unwrap().to_str().unwrap().into(),
            );
            cfg.settings.insert("auto_hide".into(), true.into());
            cfg.settings.insert("elevated".into(), true.into());
            cfg.settings.insert("switch_ms".into(), "560".into());
            start(&cfg).unwrap();
            pump(300);
            assert_eq!(visible().len(), 1);
            let first = visible()[0];
            let mut second = ptr::null_mut();
            with_session(|s| {
                s.panel.motion = true;
                second = s.panel.cards[1].id.hwnd;
                s.activate(Id::get(second), false);
                assert!(s.panel.returning.is_some() && s.panel.opening());
                assert_eq!(s.panel.cards[1].id.hwnd, first);
            });
            pump(240);
            assert!(visible().is_empty(), "交接期间真实窗口应已收起");
            with_session(|s| assert!(s.panel.opening()));
            let deadline = Instant::now() + Duration::from_secs(1);
            while IsIconic(second) != 0 && Instant::now() < deadline {
                pump(5);
            }
            assert_eq!(visible(), [second]);
            with_session(|s| assert!(s.panel.opening(), "实窗刚还原时必须保留末帧"));
            pump(540);
            with_session(|s| assert!(!s.panel.opening(), "交接完成应释放预览"));
            assert_eq!(visible(), [second]);
            ShowWindowAsync(second, SW_SHOWMINNOACTIVE);
            pump(220);
            with_session(|s| {
                assert_eq!(s.panel.cards.len(), 5);
                assert!(s.panel.returning.is_some());
            });
            pump(480);
            assert!(visible().is_empty(), "最小化后不得补位");
            with_session(|s| s.activate(Id::get(first), false));
            pump(110);
            with_session(|s| s.activate(Id::get(second), false));
            pump(840);
            assert_eq!(visible(), [second], "快速切换只允许最后一次激活");
            // 在还原请求已发出、预览尚未淡出时再次切换。
            with_session(|s| s.activate(Id::get(first), false));
            let deadline = Instant::now() + Duration::from_secs(1);
            while IsIconic(first) != 0 && Instant::now() < deadline {
                pump(4);
            }
            with_session(|s| {
                let expansion = s.panel.opening.as_ref().unwrap();
                assert!(expansion.handoff.is_some());
                let overlay = expansion.motion.flight.as_ref().unwrap().hwnd;
                s.activate(Id::get(second), false);
                assert_eq!(IsWindow(overlay), 0, "中断时应释放旧预览");
            });
            pump(900);
            assert_eq!(visible(), [second], "交接中断后不能再次显示旧窗口");
            // 隔离桌面没有资源管理器，模拟任务栏还原后收到的真实窗口前台通知。
            ShowWindow(first, SW_SHOWNOACTIVATE);
            with_session(|s| {
                s.refresh_for(first, false);
                assert!(s.panel.arrival.is_some());
                assert_eq!(s.panel.returning.as_ref().unwrap().id.hwnd, second);
            });
            pump(700);
            assert_eq!(visible(), [first], "外部切换后只能保留一个主窗口");
            with_session(|s| {
                assert!(s.panel.arrival.is_none());
                s.activate(Id::get(second), false);
            });
            pump(800);
            assert_eq!(visible(), [second]);
            PostMessageW(second, WM_CLOSE, 0, 0);
            pump(300);
            assert_eq!(find().len(), 4);
            assert!(visible().is_empty(), "关闭后不得补位");
            with_session(|s| {
                assert_eq!(s.panel.cards.len(), 4);
                s.panel.set_motion(false);
                s.activate(Id::get(first), false);
                assert!(!s.panel.opening());
            });
            pump(400);
            assert_eq!(visible(), [first]);
            shutdown();
            pump(350);
            assert_eq!(visible().len(), 4);
            for (h, before) in original {
                if h != second {
                    assert!(same(rect(h), before), "退出时还原位置和显示状态");
                }
            }
        }
    }
    // 仅显式运行。进程白名单限制到测试二进制，临时申请并释放主屏工作区。
    #[test]
    #[ignore = "需要 Explorer、DWM 和交互式桌面"]
    fn desktop_session() {
        let _desktop = std::env::var("PANTOOLS_TEST_DESKTOP")
            .ok()
            .map(|name| TestDesktop::attach(&name));
        unsafe {
            use windows_sys::Win32::UI::HiDpi::*;
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let class = w!("PanTools.WindowManager.Test");
            if std::env::var_os("PANTOOLS_WINDOW_FIXTURE").is_some() {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(DefWindowProcW),
                    hbrBackground: CreateSolidBrush(FIXTURE_COLOR),
                    hInstance: module_handle(),
                    lpszClassName: class,
                    ..zeroed()
                };
                assert_ne!(RegisterClassW(&wc), 0);
                for i in 0..5 {
                    let h = CreateWindowExW(
                        0,
                        class,
                        crate::app::ui::to_wide(&format!("测试窗口 {}", i + 1)).as_ptr(),
                        WS_OVERLAPPEDWINDOW,
                        240 + i * 20,
                        120 + i * 10,
                        360,
                        280,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        module_handle(),
                        ptr::null(),
                    );
                    assert!(!h.is_null());
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                }
                pump(90000);
                return;
            }
            let exe = std::env::current_exe().unwrap();
            let fixtures = Fixtures(
                Process::new(&exe)
                    .args(["--ignored", "--exact", TEST])
                    .env("PANTOOLS_WINDOW_FIXTURE", "1")
                    .creation_flags(0x08000000)
                    .spawn()
                    .unwrap(),
            );
            let find = || {
                windows()
                    .into_iter()
                    .filter(|&h| Id::get(h).pid == fixtures.0.id() && IsWindowVisible(h) != 0)
                    .collect::<Vec<_>>()
            };
            for _ in 0..100 {
                if find().len() == 5 {
                    break;
                }
                pump(20)
            }
            let original: Vec<_> = find().into_iter().map(|h| (h, rect(h))).collect();
            assert_eq!(original.len(), 5);
            let work = monitor_info().rcWork;
            let mut cfg = ToolConfig::default();
            cfg.settings.insert(
                "include".into(),
                exe.file_name().unwrap().to_str().unwrap().into(),
            );
            cfg.settings.insert("count".into(), "3".into());
            cfg.settings.insert("elevated".into(), true.into());
            start(&cfg).unwrap();
            pump(300);
            let mut click = ptr::null_mut();
            with_session(|s| {
                assert!(
                    s.layout.work.left > work.left,
                    "registered={}, paused={}, original left={}, current left={}, foreground class={}",
                    s.layout.registered,
                    s.paused,
                    work.left,
                    s.layout.work.left,
                    super::class(GetForegroundWindow())
                );
                assert_eq!(s.panel.cards.len(), 4);
                assert_eq!(
                    s.panel.cards.iter().filter(|c| c.thumb.is_some()).count(),
                    3
                );
                assert!(s.panel.cards.iter().all(|card| IsIconic(card.id.hwnd) != 0));
                click = s.panel.cards[0].id.hwnd;
                s.panel.wheel(-120);
            });
            pump(400);
            let mut expected = None;
            with_session(|s| {
                assert_eq!(s.panel.offset, s.panel.step());
                assert!(s.panel.cards[0].thumb.is_none());
                s.panel.reset_scroll();
                s.panel.sync();
                if std::env::var_os("PANTOOLS_INTERACTIVE").is_none() {
                    s.activate(Id::get(click), false);
                    if let Some(expansion) = &s.panel.opening {
                        expected = Some(expansion.motion.flight.as_ref().unwrap().to);
                    }
                }
            });
            if std::env::var_os("PANTOOLS_INTERACTIVE").is_some() {
                for _ in 0..1800 {
                    let mut selected = false;
                    with_session(|s| selected = !s.panel.cards.iter().any(|c| c.id.hwnd == click));
                    if GetForegroundWindow() == click && selected {
                        break;
                    }
                    pump(20)
                }
            }
            if let Some(r) = expected {
                // 靠近右上角的内容在系统还原过程中最后才到位，中心色块无法发现二次展开。
                let deadline = Instant::now() + Duration::from_secs(1);
                while IsIconic(click) != 0 && Instant::now() < deadline {
                    pump(4);
                }
                let start = Instant::now();
                pump(70);
                let mut samples = Vec::new();
                let dc = GetDC(ptr::null_mut());
                while start.elapsed() < Duration::from_millis(260) {
                    pump(5);
                    let pixel = GetPixel(dc, r.right - 60, r.top + 96);
                    samples.push((start.elapsed().as_millis(), pixel == FIXTURE_COLOR));
                }
                ReleaseDC(ptr::null_mut(), dc);
                assert!(
                    !samples.is_empty() && samples.iter().all(|&(_, ok)| ok),
                    "展开后再次露出底色 {samples:?}"
                );
                pump(100);
            } else {
                pump(750);
            }
            assert_eq!(
                GetForegroundWindow(),
                click,
                "当前前台类名 {}，预期 {}",
                super::class(GetForegroundWindow()),
                title(click)
            );
            with_session(|s| {
                assert!(!s.panel.cards.iter().any(|c| c.id.hwnd == click));
                assert!(frame(click).left >= s.layout.work.left);
                if let Some(expected) = expected {
                    assert!(same(frame(click), expected), "展开末帧与实窗可见边界不一致");
                    assert!(!s.panel.opening(), "实窗稳定后应释放预览");
                }
            });
            command(Command::Sidebar);
            pump(200);
            assert!(same(work, monitor_info().rcWork));
            command(Command::Sidebar);
            pump(200);
            with_session(|s| s.activate(s.panel.cards[0].id, true));
            pump(200);
            assert_eq!(find().len(), 4);
            shutdown();
            pump(200);
            assert!(same(work, monitor_info().rcWork));
            for (h, r) in original {
                if IsWindow(h) != 0 {
                    let actual = rect(h);
                    assert!(
                        same(r, actual),
                        "原坐标 {},{}，恢复后 {},{}",
                        r.left,
                        r.top,
                        actual.left,
                        actual.top
                    );
                }
            }
        }
    }
}
