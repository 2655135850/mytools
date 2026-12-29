use super::{
    Command, Options,
    desktop::*,
    layout::*,
    panel::{self, Panel},
};
use std::{
    cell::Cell,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Accessibility::*, Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
};

thread_local! {
    static RECEIVER:Cell<HWND>=const{Cell::new(ptr::null_mut())};
}

unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    code: u32,
    h: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    let panel = RECEIVER.get();
    if panel.is_null() || h.is_null() || object != 0 || child != 0 {
        return;
    }
    unsafe {
        if code >= EVENT_OBJECT_CREATE
            && code != EVENT_OBJECT_DESTROY
            && GetAncestor(h, GA_ROOT) != h
        {
            return;
        }
        if code == EVENT_OBJECT_LOCATIONCHANGE && h != GetForegroundWindow() {
            return;
        }
        if matches!(code, EVENT_SYSTEM_MOVESIZESTART | EVENT_SYSTEM_MOVESIZEEND) {
            PostMessageW(panel, panel::MANUAL, code as usize, h as isize);
        }
        // 前台变化单独派发，避免新主窗已经显示后才开始回收动画。
        if code == EVENT_SYSTEM_FOREGROUND
            && PostMessageW(panel, panel::FOREGROUND, 0, h as isize) != 0
        {
            return;
        }
        // 第一个事件设置短计时器，合并启动及调整尺寸时的事件风暴。
        panel::schedule(panel);
    }
}
struct Hooks(Vec<HWINEVENTHOOK>);
impl Hooks {
    fn install(hwnd: HWND) -> Result<Self, String> {
        let mut hooks = Self(Vec::new());
        for (first, last) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ] {
            let hook = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    ptr::null_mut(),
                    Some(event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if hook.is_null() {
                return Err("注册窗口事件失败，已停止接管。".into());
            }
            hooks.0.push(hook);
        }
        RECEIVER.set(hwnd);
        Ok(hooks)
    }
}
impl Drop for Hooks {
    fn drop(&mut self) {
        RECEIVER.set(ptr::null_mut());
        for hook in self.0.drain(..) {
            unsafe {
                UnhookWinEvent(hook);
            }
        }
    }
}

struct Cycle {
    order: Vec<Id>,
    index: usize,
    last: Instant,
}
struct Opening {
    id: Id,
    destination: RECT,
    previous: Option<Id>,
    foreground: HWND,
}
pub(super) struct Session {
    pub panel: Panel,
    hooks: Option<Hooks>,
    options: Options,
    pub layout: Layout,
    order: Vec<Id>,
    manual: Vec<Id>,
    main: Option<Id>,
    main_frame: Option<RECT>,
    initialized: bool,
    parking: Vec<Id>,
    suppressed: Vec<(panel::RestoreGuard, Instant)>,
    allowed_cache: Vec<(Id, bool)>,
    opening: Option<Opening>,
    cycle: Option<Cycle>,
    pub pinned: bool,
    pub paused: bool,
    positioned: Option<Id>,
    requested: Option<Id>,
}

// 第 0 位是主区。切换时只交换两个位置，新窗口在末尾给原主窗口腾出一格。
fn reorder(order: &mut Vec<Id>, found: Vec<Id>, old: Option<Id>, front: Option<Id>) -> Option<Id> {
    order.retain(|id| found.contains(id));
    for id in found {
        if !order.contains(&id) {
            order.push(id)
        }
    }
    let i = order.iter().position(|v| Some(*v) == front)?;
    if i == 0 {
        return None;
    }
    if old == order.first().copied() {
        order.swap(0, i);
        return old;
    }
    // 首次接管或原主窗口已退出，只抽出当前主窗，保留其余窗口的相对顺序。
    let current = order.remove(i);
    order.insert(0, current);
    None
}

impl Session {
    pub fn new(options: Options) -> Result<Self, String> {
        let mut panel = Panel::new(options.light)?;
        panel.set_timing(options.animation_fps, options.switch_ms);
        let hooks = Hooks::install(panel.hwnd)?;
        Ok(Self {
            panel,
            hooks: Some(hooks),
            pinned: !options.auto_hide,
            options,
            layout: Layout::new(),
            order: Vec::new(),
            manual: Vec::new(),
            main: None,
            main_frame: None,
            initialized: false,
            parking: Vec::new(),
            suppressed: Vec::new(),
            allowed_cache: Vec::new(),
            opening: None,
            cycle: None,
            paused: false,
            positioned: None,
            requested: None,
        })
    }
    pub fn manual(&mut self, h: HWND) {
        let id = Id::get(h);
        if self.order.contains(&id) && !self.manual.contains(&id) {
            self.manual.push(id)
        }
    }
    pub fn reset_shell(&mut self) {
        self.layout.release(self.panel.hwnd);
        self.refresh(true);
    }
    fn prune_guards(&mut self) {
        let now = Instant::now();
        self.suppressed
            .retain(|(g, until)| g.id().alive() && now < *until);
    }
    fn release_guard_for(&mut self, id: Id) {
        self.suppressed.retain(|(g, _)| g.id() != id);
    }
    fn is_allowed(&mut self, id: Id) -> bool {
        if let Some(&(_, ok)) = self.allowed_cache.iter().find(|(w, _)| *w == id) {
            return ok;
        }
        let ok = allowed(id, &self.options);
        if self.allowed_cache.len() > 96 {
            self.allowed_cache.retain(|(w, _)| w.alive());
        }
        self.allowed_cache.push((id, ok));
        ok
    }
    pub fn refresh(&mut self, arrange: bool) {
        self.refresh_for(unsafe { GetForegroundWindow() }, arrange);
    }
    pub fn refresh_for(&mut self, foreground: HWND, mut arrange: bool) {
        self.prune_guards();
        let screen = monitor_info().rcMonitor;
        if fullscreen(foreground, screen) {
            if !self.paused {
                self.paused = true;
                self.panel.suspend();
                self.layout.release(self.panel.hwnd);
                self.positioned = None;
                self.requested = None;
                self.opening = None;
                self.suppressed.clear();
            }
            return;
        }
        if self.paused {
            self.paused = false;
            arrange = true
        }
        let old_work = self.layout.work;
        if arrange {
            self.panel.set_motion(self.options.motion);
            self.layout
                .update(self.panel.hwnd, &self.options, self.pinned);
            self.panel
                .resize(&self.layout, self.options.count, self.pinned);
        }
        let mut found = Vec::new();
        for h in windows() {
            if let Some(id) = candidate(h)
                && (self.order.contains(&id) || self.is_allowed(id))
            {
                found.push(id);
            }
        }
        let owner = unsafe { GetAncestor(foreground, GA_ROOTOWNER) };
        let front = found.iter().copied().find(|id| {
            (id.hwnd == foreground || id.hwnd == owner) && unsafe { IsIconic(id.hwnd) == 0 }
        });
        if let Some(opening) = &self.opening {
            // 展开期间目标仍最小化。只允许新的前台操作打断，不让收起产生的事件反复换位。
            if found.contains(&opening.id)
                && front.is_none_or(|active| {
                    Some(active) == opening.previous && self.parking.contains(&active)
                })
                && (foreground.is_null()
                    || foreground == opening.foreground
                    || foreground == self.panel.hwnd
                    || front.is_some()
                    || shell(foreground)
                    || self.order.iter().any(|w| w.hwnd == foreground))
                && unsafe { IsIconic(opening.id.hwnd) != 0 }
            {
                self.finish_opening();
                return;
            }
            self.opening = None;
            self.panel.cancel_switch();
        }
        // 异步还原的请求已发出，旧窗口的最小化事件可能先到。此时仍保留主窗和末帧。
        if self.panel.opening()
            && let Some(id) = self.requested
            && self.main == Some(id)
            && front.is_none_or(|active| self.parking.contains(&active))
            && found.contains(&id)
            && unsafe { IsIconic(id.hwnd) != 0 }
        {
            return;
        }
        if self.requested.is_some() && self.requested == front {
            self.requested = None;
        }
        // 只在首次接管时从可见窗口中选主窗。之后关闭、最小化都留在真实桌面。
        let visible = |id: &Id| unsafe { IsIconic(id.hwnd) == 0 };
        let next = front
            .or_else(|| {
                self.requested
                    .filter(|id| found.contains(id) && visible(id))
            })
            .or_else(|| self.main.filter(|id| found.contains(id) && visible(id)))
            .or_else(|| {
                if self.initialized {
                    None
                } else {
                    found.iter().copied().find(visible)
                }
            });
        self.initialized = true;
        self.manual.retain(|id| id.alive());
        self.select(found, next);
        self.minimize_background();
        let Some(id) = next else {
            self.positioned = None;
            return;
        };
        let blocked_maximize = self.pinned
            && self.layout.needs_local_reservation()
            && unsafe { IsZoomed(id.hwnd) != 0 };
        if self.positioned != Some(id) || !same(old_work, self.layout.work) || blocked_maximize {
            if (!self.manual.contains(&id) || blocked_maximize)
                && unsafe { IsWindowEnabled(id.hwnd) != 0 }
            {
                self.layout.fit(id, &self.options);
            }
            self.positioned = Some(id);
        }
        self.panel.positioned(id);
        self.main_frame = Some(frame(id.hwnd));
    }
    fn select(&mut self, found: Vec<Id>, next: Option<Id>) {
        let old = self.main;
        reorder(&mut self.order, found, old, next);
        self.main = next;
        self.panel.update_cards(
            self.order
                .iter()
                .copied()
                .filter(|id| Some(*id) != next)
                .collect(),
        );
        if old != next {
            if self.opening.is_none() {
                self.panel.cancel_switch();
            }
            if let Some(id) = old {
                self.panel.stop_arrival(id);
            }
            self.positioned = None;
            let last = self.main_frame.take();
            if let Some(id) = old.filter(|id| self.order.contains(id) && id.alive())
                && let Some(from) = if unsafe { IsIconic(id.hwnd) != 0 } {
                    last
                } else {
                    Some(frame(id.hwnd))
                }
            {
                self.panel.return_to_slot(id, from, next);
            }
        }
    }
    fn minimize_background(&mut self) {
        // 异步最小化完成前会再收到窗口事件，不能重复下发或误伤刚激活的主窗。
        self.parking.retain(|id| {
            self.order.contains(id) && Some(*id) != self.main && unsafe { IsIconic(id.hwnd) == 0 }
        });
        for &id in &self.order {
            if Some(id) == self.main
                || self.parking.contains(&id)
                || !id.alive()
                || unsafe {
                    IsIconic(id.hwnd) != 0
                        || IsWindowEnabled(id.hwnd) == 0
                        || IsHungAppWindow(id.hwnd) != 0
                        || (GetForegroundWindow() == id.hwnd
                            && !self
                                .opening
                                .as_ref()
                                .is_some_and(|opening| opening.previous == Some(id)))
                }
            {
                continue;
            }
            // 抑制旧窗口最小化回任务栏的系统过渡动画，避免与缩回左侧卡片的自绘动效同时播放。
            let guard = panel::RestoreGuard::suppress(id);
            if self.layout.minimize(id) {
                if let Some(g) = guard {
                    self.suppressed
                        .push((g, Instant::now() + Duration::from_millis(240)));
                }
                self.parking.push(id);
            }
        }
    }
    pub fn finish_opening(&mut self) {
        if self.panel.ready_to_restore()
            && let Some(opening) = self.opening.take()
        {
            self.focus(opening.id, Some(opening.destination));
        }
    }
    pub fn activate(&mut self, id: Id, close: bool) {
        if self.paused
            || !self.order.contains(&id)
            || !id.alive()
            || candidate(id.hwnd) != Some(id)
            || !self.is_allowed(id)
        {
            return;
        }
        if close {
            // 尊重应用自己的未保存确认框及取消操作。
            unsafe {
                PostMessageW(id.hwnd, WM_CLOSE, 0, 0);
            }
            panel::schedule(self.panel.hwnd);
            return;
        }
        self.panel.cancel_switch();
        self.opening = None;
        self.requested = None;
        self.release_guard_for(id);
        self.panel.focus_result(None);
        if unsafe { IsIconic(id.hwnd) != 0 && IsWindowEnabled(id.hwnd) != 0 }
            && self.layout.remember(id)
            && let Some(to) = self
                .layout
                .destination(id, &self.options, self.manual.contains(&id))
            && self.panel.open_from_slot(id, to)
        {
            self.opening = Some(Opening {
                id,
                destination: to,
                previous: self.main,
                foreground: unsafe { GetForegroundWindow() },
            });
            self.select(self.order.clone(), Some(id));
            self.minimize_background();
            // 帧消息异常中断时仍能完成激活。
            unsafe {
                SetTimer(
                    self.panel.hwnd,
                    panel::CHECK_FOCUS,
                    self.options.switch_ms as u32 + 100,
                    None,
                );
            }
            return;
        }
        self.focus(id, None);
    }
    fn focus(&mut self, id: Id, destination: Option<RECT>) {
        let h = id.hwnd;
        if !id.alive() || candidate(h) != Some(id) || !self.is_allowed(id) {
            panel::schedule(self.panel.hwnd);
            return;
        }
        self.release_guard_for(id);
        unsafe {
            if IsIconic(h) != 0 && self.layout.remember(id) {
                if let Some(dest) = destination
                    && !self.manual.contains(&id)
                    && self.layout.restore_at(id, dest)
                {
                    self.positioned = Some(id);
                    self.main_frame = Some(dest);
                } else {
                    ShowWindowAsync(h, SW_RESTORE);
                }
            }
            let popup = GetLastActivePopup(h);
            let target = if IsWindowEnabled(h) == 0 && IsWindowVisible(popup) != 0 {
                popup
            } else {
                h
            };
            self.panel.focus_result(None);
            self.requested = Some(id);
            SetForegroundWindow(target);
            SetTimer(self.panel.hwnd, panel::CHECK_FOCUS, 250, None);
        }
        panel::schedule(self.panel.hwnd);
    }
    pub fn check_focus(&mut self) {
        self.prune_guards();
        if self.opening.is_some() {
            self.panel.cancel_switch();
            self.finish_opening();
            return;
        }
        self.refresh(false);
        if let Some(id) = self.requested.take()
            && self.order.contains(&id)
            && id.alive()
        {
            // Windows 拒绝激活时保留真实前台顺序，不循环抢焦点。
            self.cycle = None;
            self.panel.focus_result(Some(id));
            if self.panel.opening() && unsafe { IsIconic(id.hwnd) != 0 } {
                panel::schedule(self.panel.hwnd);
            }
        }
    }
    pub fn command(&mut self, c: Command) {
        if self.paused {
            return;
        }
        if c == Command::Sidebar {
            if self.options.auto_hide {
                self.panel.toggle_overlay();
            } else {
                self.pinned = !self.pinned;
                self.refresh(true);
            }
            return;
        }
        if self.order.is_empty() || (self.main.is_some() && self.order.len() < 2) {
            return;
        }
        // 连续按键遍历同一份顺序，避免每次前台切换后只在两个最近窗口间往返。
        let now = Instant::now();
        if !self.cycle.as_ref().is_some_and(|c| {
            now.duration_since(c.last) < Duration::from_millis(1300)
                && c.order.len() == self.order.len()
                && c.order.iter().all(|id| self.order.contains(id))
        }) {
            self.cycle = Some(Cycle {
                order: self.order.clone(),
                index: if self.main.is_none() && c == Command::Next {
                    self.order.len() - 1
                } else {
                    0
                },
                last: now,
            })
        }
        let cycle = self.cycle.as_mut().unwrap();
        let n = cycle.order.len();
        cycle.index = (cycle.index + if c == Command::Next { 1 } else { n - 1 }) % n;
        cycle.last = now;
        let id = cycle.order[cycle.index];
        self.activate(id, false);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.hooks.take();
        self.suppressed.clear();
        self.panel.suspend();
        self.layout.release(self.panel.hwnd);
        self.layout.restore_session();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switching_exchanges_only_the_selected_slot() {
        let ids: Vec<_> = (1..=4)
            .map(|n| {
                let mut id = Id::get(ptr::null_mut());
                id.pid = n;
                id
            })
            .collect();
        let mut order = Vec::new();
        reorder(&mut order, ids.clone(), None, Some(ids[0]));
        assert_eq!(
            reorder(&mut order, ids.clone(), Some(ids[0]), Some(ids[2])),
            Some(ids[0])
        );
        assert_eq!(order, [ids[2], ids[1], ids[0], ids[3]]);
        reorder(&mut order, ids.clone(), Some(ids[2]), Some(ids[3]));
        assert_eq!(order, [ids[3], ids[1], ids[0], ids[2]]);
        reorder(&mut order, ids.clone(), Some(ids[3]), Some(ids[2]));
        assert_eq!(order, [ids[2], ids[1], ids[0], ids[3]]);
        // 主窗口关闭后不再有旧窗口可交换。
        reorder(
            &mut order,
            vec![ids[3], ids[1], ids[0]],
            Some(ids[2]),
            Some(ids[3]),
        );
        assert_eq!(order, [ids[3], ids[1], ids[0]]);
        // 新开窗口把原主窗口放到末尾。
        reorder(&mut order, ids.clone(), Some(ids[3]), Some(ids[2]));
        assert_eq!(order, [ids[2], ids[1], ids[0], ids[3]]);
        reorder(&mut order, ids[1..].to_vec(), Some(ids[2]), Some(ids[3]));
        assert_eq!(order, [ids[3], ids[1], ids[2]]);
    }
}
