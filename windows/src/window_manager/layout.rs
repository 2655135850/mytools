use super::{Options, desktop::*, panel::APPBAR};
use crate::app::theme::scale;
use std::{mem::zeroed, ptr};
use windows_sys::Win32::{
    Foundation::*,
    UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
};

pub(super) fn width(r: RECT) -> i32 {
    r.right - r.left
}
pub(super) fn height(r: RECT) -> i32 {
    r.bottom - r.top
}
pub(super) fn same(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}
pub(super) fn place(h: HWND, after: HWND, r: RECT, flags: u32) {
    unsafe {
        SetWindowPos(
            h,
            after,
            r.left,
            r.top,
            width(r),
            height(r),
            flags | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

fn shell(message: u32, data: &mut APPBARDATA) -> usize {
    unsafe { SHAppBarMessage(message, data) }
}

// 还原的第一帧，DWM 的可见边界可能仍缺少底部缩放边框。使用最小化前的实测值。
#[derive(Clone, Copy)]
struct Insets(RECT);
impl Insets {
    fn capture(h: HWND) -> Option<Self> {
        if unsafe { IsZoomed(h) != 0 || IsIconic(h) != 0 } {
            return None;
        }
        let raw = rect(h);
        let visible = frame(h);
        // 跨进程读取期间窗口也可能正在移动或最小化，不能把位置差记为边框。
        (same(raw, rect(h))
            && width(visible) > 0
            && height(visible) > 0
            && visible.left >= raw.left
            && visible.top >= raw.top
            && visible.right <= raw.right
            && visible.bottom <= raw.bottom)
            .then(|| Self::measure(raw, visible))
    }
    fn measure(raw: RECT, visible: RECT) -> Self {
        Self(RECT {
            left: visible.left - raw.left,
            top: visible.top - raw.top,
            right: raw.right - visible.right,
            bottom: raw.bottom - visible.bottom,
        })
    }
    fn visible(self, raw: RECT) -> RECT {
        RECT {
            left: raw.left + self.0.left,
            top: raw.top + self.0.top,
            right: raw.right - self.0.right,
            bottom: raw.bottom - self.0.bottom,
        }
    }
    fn outer(self, visible: RECT) -> RECT {
        RECT {
            left: visible.left - self.0.left,
            top: visible.top - self.0.top,
            right: visible.right + self.0.right,
            bottom: visible.bottom + self.0.bottom,
        }
    }
}

// WINDOWPLACEMENT 使用工作区相对坐标。一次请求同时还原并排版。
fn show_at(h: HWND, mut p: WINDOWPLACEMENT, r: RECT, show: SHOW_WINDOW_CMD) -> bool {
    let info = monitor_info();
    let dx = info.rcWork.left - info.rcMonitor.left;
    let dy = info.rcWork.top - info.rcMonitor.top;
    p.rcNormalPosition = RECT {
        left: r.left - dx,
        top: r.top - dy,
        right: r.right - dx,
        bottom: r.bottom - dy,
    };
    p.showCmd = show as u32;
    p.flags = WPF_ASYNCWINDOWPLACEMENT;
    unsafe { SetWindowPlacement(h, &p) != 0 }
}

pub(super) struct Layout {
    pub bar: RECT,
    pub work: RECT,
    pub dpi: u32,
    pub registered: bool,
    reservation: Option<RECT>,
    reserved: i32,
    touched: Vec<(Id, Option<Insets>)>,
}
impl Layout {
    pub fn new() -> Self {
        let work = monitor_info().rcWork;
        Self {
            work,
            bar: work,
            dpi: 96,
            registered: false,
            reservation: None,
            reserved: 0,
            touched: Vec::new(),
        }
    }
    fn data(hwnd: HWND) -> APPBARDATA {
        APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: APPBAR,
            uEdge: ABE_LEFT,
            ..unsafe { zeroed() }
        }
    }
    pub fn release(&mut self, hwnd: HWND) {
        self.unregister(hwnd, shell);
    }
    fn unregister(&mut self, hwnd: HWND, mut send: impl FnMut(u32, &mut APPBARDATA) -> usize) {
        if self.registered {
            self.registered = false;
            self.reservation = None;
            self.reserved = 0;
            send(ABM_REMOVE, &mut Self::data(hwnd));
        }
    }
    pub fn update(&mut self, hwnd: HWND, opt: &Options, pinned: bool) {
        unsafe {
            let mut dy = 96;
            let old_dpi = self.dpi;
            GetDpiForMonitor(primary(), MDT_EFFECTIVE_DPI, &mut self.dpi, &mut dy);
            self.dpi = self.dpi.clamp(96, 480);
            if self.dpi != old_dpi {
                for (_, insets) in &mut self.touched {
                    *insets = None;
                }
            }
            if pinned && !self.registered {
                // 托盘宿主可能提权，Explorer 的通知仅触发重新查询，不从消息读取指针。
                ChangeWindowMessageFilterEx(hwnd, APPBAR, MSGFLT_ALLOW, ptr::null_mut());
            }
        }
        self.arrange(
            hwnd,
            scale(opt.width, self.dpi),
            pinned,
            monitor_info,
            shell,
        );
    }
    fn arrange(
        &mut self,
        hwnd: HWND,
        desired: i32,
        pinned: bool,
        monitor: impl Fn() -> windows_sys::Win32::Graphics::Gdi::MONITORINFO,
        mut send: impl FnMut(u32, &mut APPBARDATA) -> usize,
    ) {
        let mut data = Self::data(hwnd);
        if !pinned {
            self.unregister(hwnd, &mut send);
        } else if !self.registered {
            self.registered = send(ABM_NEW, &mut data) != 0;
        }
        let info = monitor();
        let w = desired.min(width(info.rcMonitor) / 3).max(1);
        if self.registered {
            data.rc = info.rcMonitor;
            data.rc.right = data.rc.left + w;
            let queried = send(ABM_QUERYPOS, &mut data) != 0;
            data.rc.right = data.rc.left + w;
            let changed = self.reservation.is_none_or(|r| !same(data.rc, r));
            if !queried || (changed && send(ABM_SETPOS, &mut data) == 0) {
                self.unregister(hwnd, &mut send);
            } else {
                self.reservation = Some(data.rc);
            }
        }
        // 重新读取实际工作区。Explorer 拒绝预留或尚未生效时仍为受管窗口留出左栏。
        self.work = monitor().rcWork;
        self.bar = self.reservation.unwrap_or(RECT {
            right: self.work.left + w,
            ..self.work
        });
        self.reserved = (self.work.left - self.bar.left).clamp(0, width(self.bar).max(0));
        if pinned {
            self.work.left = self.work.left.max(self.bar.right);
        }
        self.bar.top = self.bar.top.max(self.work.top);
        self.bar.bottom = self.bar.bottom.min(self.work.bottom);
        // 自动隐藏任务栏时 rcWork 可覆盖整屏。即使无法查询 Shell，也要避开底边的唤出区域。
        if self.bar.bottom == info.rcMonitor.bottom {
            self.bar.bottom -= 2;
        }
    }
    pub fn needs_local_reservation(&self) -> bool {
        self.work.left >= self.bar.right && self.reserved < width(self.bar)
    }
    pub fn remember(&mut self, id: Id) -> bool {
        // GetWindowPlacement 的工作区原点包含本侧栏。释放 AppBar 后才还原，须抵消水平偏移。
        if !id.alive() || !remember(id.hwnd, self.reserved) {
            return false;
        }
        if !self.touched.iter().any(|&(w, _)| w == id) {
            self.touched.retain(|(w, _)| w.alive());
            self.touched.push((id, None));
        }
        true
    }
    pub fn minimize(&mut self, id: Id) -> bool {
        if !self.remember(id) {
            return false;
        }
        if let Some((_, saved)) = self.touched.iter_mut().find(|(w, _)| *w == id) {
            *saved = Insets::capture(id.hwnd);
        }
        unsafe { ShowWindowAsync(id.hwnd, SW_SHOWMINNOACTIVE) != 0 }
    }
    fn insets(&self, id: Id) -> Option<Insets> {
        self.touched.iter().find(|(w, _)| *w == id)?.1
    }
    pub fn restore_at(&self, id: Id, dest: RECT) -> bool {
        let (Some(insets), Some(p)) = (self.insets(id), placement(id.hwnd)) else {
            return false;
        };
        p.flags & WPF_RESTORETOMAXIMIZED == 0
            && show_at(id.hwnd, p, insets.outer(dest), SW_SHOWNORMAL)
    }
    pub fn restore_session(&mut self) {
        // 只在异常重启时扫描整个桌面。普通关闭只处理本次会话修改过且身份仍匹配的窗口。
        for (id, _) in self.touched.drain(..) {
            if id.alive() {
                restore(id.hwnd);
            }
        }
    }
    // 最小化窗口的屏幕坐标在工作区外，展开终点用还原位置和主区的同一套布局规则计算。
    pub fn destination(&self, id: Id, opt: &Options, manual: bool) -> Option<RECT> {
        let mut r = placement(id.hwnd)?.rcNormalPosition;
        let info = monitor_info();
        let dx = info.rcWork.left - info.rcMonitor.left;
        let dy = info.rcWork.top - info.rcMonitor.top;
        r.left += dx;
        r.right += dx;
        r.top += dy;
        r.bottom += dy;
        if let Some(insets) = self.insets(id) {
            r = insets.visible(r);
        }
        if manual {
            return Some(r);
        }
        let resize =
            opt.resize && unsafe { GetWindowLongW(id.hwnd, GWL_STYLE) as u32 & WS_THICKFRAME != 0 };
        Some(target(self.work, r, scale(opt.margin, self.dpi), resize))
    }
    pub fn fit(&mut self, id: Id, opt: &Options, glide: bool) -> Option<(RECT, RECT)> {
        let h = id.hwnd;
        unsafe {
            if !id.alive()
                || IsIconic(h) != 0
                || IsHungAppWindow(h) != 0
                || width(self.work) < 100
                || height(self.work) < 100
            {
                return None;
            }
            let resize = opt.resize && GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME != 0;
            let zoomed = IsZoomed(h) != 0;
            if zoomed && !resize && !self.needs_local_reservation() {
                return None;
            }
            let raw = rect(h);
            let visible = if zoomed { raw } else { frame(h) };
            let dest = target(
                self.work,
                visible,
                scale(opt.margin, self.dpi),
                resize || zoomed,
            );
            let r = Insets::measure(raw, visible).outer(dest);
            let offset = if glide && !zoomed {
                (dest.left - monitor_info().rcMonitor.left).clamp(0, scale(36, self.dpi))
            } else {
                0
            };
            if (same(raw, r) && offset == 0) || !self.remember(id) {
                return None;
            }
            if zoomed {
                if let Some(p) = placement(h) {
                    show_at(h, p, r, SW_SHOWNOACTIVATE);
                }
            } else {
                let from = RECT {
                    left: r.left - offset,
                    right: r.right - offset,
                    ..r
                };
                place(
                    h,
                    ptr::null_mut(),
                    from,
                    SWP_NOZORDER | SWP_ASYNCWINDOWPOS | if resize { 0 } else { SWP_NOSIZE },
                );
                return (offset > 0).then_some((from, r));
            }
            None
        }
    }
}

fn target(work: RECT, old: RECT, gap: i32, resize: bool) -> RECT {
    let gap = gap.min(width(work).min(height(work)) / 5);
    if resize {
        RECT {
            left: work.left + gap,
            top: work.top + gap,
            right: work.right - gap,
            bottom: work.bottom - gap,
        }
    } else {
        let left = work.left + ((width(work) - width(old)) / 2).max(0);
        let top = work.top + ((height(work) - height(old)) / 2).max(0);
        RECT {
            left,
            top,
            right: left + width(old),
            bottom: top + height(old),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::MONITORINFO;

    #[test]
    fn restore_matches_visible_preview_with_invisible_resize_borders() {
        let raw = RECT {
            left: 300,
            top: 150,
            right: 660,
            bottom: 430,
        };
        let visible = RECT {
            left: 307,
            top: 150,
            right: 653,
            bottom: 423,
        };
        let insets = Insets::measure(raw, visible);
        assert!(same(insets.visible(raw), visible));
        let dest = RECT {
            left: 192,
            top: 12,
            right: 1908,
            bottom: 1020,
        };
        let outer = insets.outer(dest);
        assert_eq!(
            (outer.left, outer.top, outer.right, outer.bottom),
            (185, 12, 1915, 1027)
        );
        assert!(same(insets.visible(outer), dest));
    }

    fn screen(left: i32, bottom: i32) -> MONITORINFO {
        let rc = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            rcMonitor: rc,
            rcWork: RECT { left, bottom, ..rc },
            dwFlags: 1,
        }
    }

    #[test]
    fn shell_refusals_leave_local_space_and_release_partial_registrations() {
        for denied in [ABM_NEW, ABM_QUERYPOS, ABM_SETPOS] {
            let mut layout = Layout::new();
            let mut messages = Vec::new();
            layout.arrange(
                ptr::null_mut(),
                180,
                true,
                || screen(32, 1032),
                |msg, _| {
                    messages.push(msg);
                    usize::from(msg != denied)
                },
            );
            assert!(!layout.registered);
            assert_eq!(messages.contains(&ABM_REMOVE), denied != ABM_NEW);
            assert!(layout.needs_local_reservation());
            assert_eq!(
                (
                    layout.bar.left,
                    layout.bar.right,
                    layout.work.left,
                    layout.work.bottom
                ),
                (32, 212, 212, 1032)
            );
            layout.arrange(
                ptr::null_mut(),
                180,
                false,
                || screen(32, 1080),
                |_, _| unreachable!(),
            );
            assert!(!layout.needs_local_reservation());
            assert_eq!((layout.work.left, layout.bar.bottom), (32, 1078));
        }
    }

    #[test]
    fn shell_reservation_reuses_area_and_releases_on_hide() {
        use std::cell::Cell;
        let mut layout = Layout::new();
        let edge = Cell::new(0);
        let monitor = || screen(edge.get(), 1032);
        let mut messages = Vec::new();
        let mut send = |msg, data: &mut APPBARDATA| {
            messages.push(msg);
            assert_eq!(data.uEdge, ABE_LEFT);
            match msg {
                ABM_QUERYPOS => data.rc.bottom = 1032,
                ABM_SETPOS => edge.set(data.rc.right),
                ABM_REMOVE => edge.set(0),
                _ => (),
            }
            1
        };
        for w in [180, 180, 240] {
            layout.arrange(ptr::null_mut(), w, true, monitor, &mut send);
            assert_eq!(
                (layout.work.left, layout.reserved, layout.bar.bottom),
                (w, w, 1032)
            );
            assert!(!layout.needs_local_reservation());
        }
        layout.arrange(ptr::null_mut(), 240, false, monitor, &mut send);
        assert_eq!(
            messages,
            [
                ABM_NEW,
                ABM_QUERYPOS,
                ABM_SETPOS,
                ABM_QUERYPOS,
                ABM_QUERYPOS,
                ABM_SETPOS,
                ABM_REMOVE
            ]
        );
        assert_eq!((layout.work.left, layout.reserved), (0, 0));
    }

    #[test]
    fn delayed_work_area_does_not_cover_the_sidebar() {
        let mut layout = Layout::new();
        layout.arrange(ptr::null_mut(), 180, true, || screen(0, 1032), |_, _| 1);
        assert!(layout.registered && layout.needs_local_reservation());
        assert_eq!(layout.work.left, 180);
        layout.arrange(ptr::null_mut(), 180, true, || screen(180, 1032), |_, _| 1);
        assert!(!layout.needs_local_reservation());
        assert_eq!(layout.work.left, 180);
    }
    #[test]
    #[ignore = "需要 Explorer。只注册隐藏侧栏，不占用工作区"]
    fn shell_registration() {
        let panel = super::super::panel::Panel::new(false).unwrap();
        let mut data = Layout::data(panel.hwnd);
        unsafe {
            ChangeWindowMessageFilterEx(panel.hwnd, APPBAR, MSGFLT_ALLOW, ptr::null_mut());
            SetLastError(0);
            let registered = SHAppBarMessage(ABM_NEW, &mut data);
            let error = GetLastError();
            if registered != 0 {
                assert_ne!(SHAppBarMessage(ABM_REMOVE, &mut data), 0);
            }
            if registered == 0 {
                let mut taskbar = Layout::data(ptr::null_mut());
                let query = SHAppBarMessage(ABM_GETTASKBARPOS, &mut taskbar);
                let status = if query == 0 {
                    format!("读取系统任务栏位置也失败，系统错误 {}", GetLastError())
                } else {
                    "可以读取系统任务栏位置".to_string()
                };
                panic!("AppBar 注册失败，系统错误 {error}。{status}");
            }
        }
    }
    #[test]
    fn reserves_bar_and_taskbar_at_each_scale() {
        for dpi in [96, 120, 144, 192] {
            let work = RECT {
                left: scale(180, dpi),
                top: 0,
                right: 1920,
                bottom: 1080 - scale(48, dpi),
            };
            let old = RECT {
                left: -100,
                top: -120,
                right: 500,
                bottom: 380,
            };
            let gap = scale(12, dpi);
            let r = target(work, old, gap, true);
            assert_eq!(
                (r.left, r.top, r.right, r.bottom),
                (work.left + gap, gap, 1920 - gap, work.bottom - gap)
            );
            let fixed = target(work, old, gap, false);
            assert_eq!((width(fixed), height(fixed)), (600, 500));
            assert!(fixed.left >= work.left && fixed.bottom <= work.bottom);
        }
    }
}
