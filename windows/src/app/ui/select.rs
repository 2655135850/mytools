//! 固定选项的单列下拉框。作为所属窗口的非激活弹窗显示，不抢编辑框焦点。
use super::{apply_dwm_rounded_corners, module_handle, window_dpi};
use crate::app::{module::SelectOption, theme::*};
use std::{cell::RefCell, mem, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use windows_sys::core::w;

const MAX_ROWS: usize = 7;
const ROW_HEIGHT: i32 = 29;
const PAD: i32 = 5;

struct Layout {
    bounds: RECT,
    dpi: u32,
    visible: usize,
    row: i32,
    pad: i32,
}

impl Layout {
    fn new(anchor: RECT, work: RECT, count: usize, dpi: u32) -> Self {
        let s = |n| scale(n, dpi);
        let row = s(ROW_HEIGHT);
        let pad = s(PAD);
        let gap = s(4);
        let below = work.bottom - anchor.bottom - gap;
        let above = anchor.top - work.top - gap;
        let desired = count.min(MAX_ROWS);
        let up = below < desired as i32 * row + pad * 2 && above > below;
        let available = if up { above } else { below };
        let visible = desired.min(((available - 2 * pad) / row).max(1) as usize);
        let height = visible as i32 * row + 2 * pad;
        let width = (anchor.right - anchor.left)
            .max(s(132))
            .min(work.right - work.left);
        let left = (anchor.right - width).clamp(work.left, work.right - width);
        let top = if up {
            anchor.top - gap - height
        } else {
            anchor.bottom + gap
        };
        let top = top.clamp(work.top, (work.bottom - height).max(work.top));
        Self {
            bounds: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            dpi,
            visible,
            row,
            pad,
        }
    }

    fn width(&self) -> i32 {
        self.bounds.right - self.bounds.left
    }

    fn track(&self) -> i32 {
        self.row * self.visible as i32
    }
}

struct List {
    hwnd: HWND,
    owner: HWND,
    anchor: RECT,
    layout: Layout,
    fonts: FontSet,
    options: &'static [SelectOption],
    selected: usize,
    first: usize,
    focus: Option<usize>,
    pressed: Option<usize>,
    drag: Option<i32>,
    wheel: i32,
    choose: Box<dyn FnOnce(SelectOption)>,
}

impl List {
    fn max_first(&self) -> usize {
        self.options.len() - self.layout.visible
    }

    fn thumb(&self) -> Option<RECT> {
        let max = self.max_first() as i32;
        if max == 0 {
            return None;
        }
        let l = &self.layout;
        let height =
            (l.track() * l.visible as i32 / self.options.len() as i32).max(scale(18, l.dpi));
        let top = l.pad + (l.track() - height) * self.first as i32 / max;
        Some(RECT {
            left: l.width() - scale(8, l.dpi),
            right: l.width() - scale(4, l.dpi),
            top,
            bottom: top + height,
        })
    }

    fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        let l = &self.layout;
        let right = l.width()
            - if self.max_first() > 0 {
                scale(12, l.dpi)
            } else {
                l.pad
            };
        if x < l.pad || x >= right || y < l.pad || y >= l.pad + l.track() {
            return None;
        }
        Some(self.first + ((y - l.pad) / l.row) as usize)
    }

    fn drag_to(&mut self, y: i32) {
        if let (Some(offset), Some(thumb)) = (self.drag, self.thumb()) {
            let travel = self.layout.track() - (thumb.bottom - thumb.top);
            let pos = (y - offset - self.layout.pad).clamp(0, travel);
            self.first = ((pos * self.max_first() as i32 + travel / 2) / travel) as usize;
            self.focus = None;
        }
    }

    fn scroll(&mut self, delta: i32) {
        self.wheel += delta;
        let steps = self.wheel / WHEEL_DELTA as i32;
        self.wheel %= WHEEL_DELTA as i32;
        if steps != 0 {
            self.first = (self.first as i32 - steps * 3).clamp(0, self.max_first() as i32) as usize;
            self.focus = None;
            self.pressed = None;
        }
    }

    fn navigate(&mut self, key: u16) {
        let high = self.first + self.layout.visible - 1;
        let current = self.focus.unwrap_or(self.selected.clamp(self.first, high));
        let last = self.options.len() - 1;
        let next = match key {
            VK_UP => current.saturating_sub(1),
            VK_DOWN => (current + 1).min(last),
            VK_PRIOR => current.saturating_sub(self.layout.visible),
            VK_NEXT => (current + self.layout.visible).min(last),
            VK_HOME => 0,
            VK_END => last,
            _ => return,
        };
        self.focus = Some(next);
        self.first = self
            .first
            .min(next)
            .max((next + 1).saturating_sub(self.layout.visible));
    }

    fn paint(&self, target: HDC) {
        let l = &self.layout;
        let s = |n| scale(n, l.dpi);
        let (w, h) = (l.width(), l.track() + 2 * l.pad);
        let Some(buf) = DoubleBuffer::new(target, w, h) else {
            return;
        };
        let dc = buf.hdc;
        let bounds = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        fill_rect(dc, bounds, BG_SURFACE);
        fill_round_rect(dc, bounds, s(7), BG_SURFACE, Some(BORDER_STRONG));
        let thumb = self.thumb();
        let right = w - if thumb.is_some() { s(12) } else { l.pad };
        for n in 0..l.visible {
            let index = self.first + n;
            let top = l.pad + l.row * n as i32;
            let row = RECT {
                left: l.pad,
                right,
                top,
                bottom: top + l.row - s(1),
            };
            let selected = self.selected == index;
            if selected || self.focus == Some(index) {
                fill_round_rect(
                    dc,
                    row,
                    s(5),
                    if selected { BG_SELECTED } else { BG_HOVER },
                    None,
                );
            }
            draw_text(
                dc,
                self.options[index].label,
                RECT {
                    left: s(12),
                    right: right - s(22),
                    ..row
                },
                self.fonts.caption,
                TEXT_PRIMARY,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
            if selected {
                let x = right - s(13);
                let y = top + l.row / 2;
                draw_line(dc, x - s(4), y, x - s(1), y + s(3), ACCENT);
                draw_line(dc, x - s(1), y + s(3), x + s(5), y - s(4), ACCENT);
            }
        }
        if let Some(thumb) = thumb {
            fill_round_rect(
                dc,
                thumb,
                s(2),
                if self.drag.is_some() {
                    TEXT_SECONDARY
                } else {
                    SCROLLBAR_THUMB
                },
                None,
            );
        }
        buf.present(target);
    }
}

thread_local! {
    static LIST: RefCell<Option<List>> = const { RefCell::new(None) };
}

fn finish(index: Option<usize>) {
    let Some(list) = LIST.take() else { return };
    unsafe { DestroyWindow(list.hwnd) };
    if let Some(index) = index
        && index != list.selected
        && let Some(&item) = list.options.get(index)
        && unsafe { IsWindow(list.owner) != 0 }
    {
        (list.choose)(item);
    }
}

pub(crate) fn dismiss() {
    finish(None);
}

pub(crate) fn dismiss_for(owner: HWND) {
    if LIST.with_borrow(|slot| slot.as_ref().is_some_and(|list| list.owner == owner)) {
        dismiss();
    }
}

pub(crate) fn open(
    owner: HWND,
    mut anchor: RECT,
    options: &'static [SelectOption],
    current: &str,
    choose: impl FnOnce(SelectOption) + 'static,
) {
    dismiss();
    if options.is_empty() {
        return;
    }
    unsafe {
        let mut origin = POINT { x: 0, y: 0 };
        if ClientToScreen(owner, &mut origin) == 0 {
            return;
        }
        OffsetRect(&mut anchor, origin.x, origin.y);
        let mut mon: MONITORINFO = mem::zeroed();
        mon.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST), &mut mon) == 0 {
            return;
        }
        let dpi = window_dpi(owner);
        let layout = Layout::new(anchor, mon.rcWork, options.len(), dpi);
        let selected = options.iter().position(|v| v.value == current).unwrap_or(0);
        let first = selected
            .saturating_sub(layout.visible / 2)
            .min(options.len() - layout.visible);
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("PanToolsSelectList"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let r = layout.bounds;
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.lpszClassName,
            ptr::null(),
            WS_POPUP,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            owner,
            ptr::null_mut(),
            class.hInstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        apply_dwm_rounded_corners(hwnd);
        LIST.set(Some(List {
            hwnd,
            owner,
            anchor,
            layout,
            fonts: FontSet::new(dpi),
            options,
            selected,
            first,
            focus: None,
            pressed: None,
            drag: None,
            wheel: 0,
            choose: Box::new(choose),
        }));
        if IsWindowVisible(owner) != 0 {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

/// 下拉框不抢焦点。先分派键盘与滚轮，避免 Enter 触发复制或滚轮滚动底下的设置页。
pub(crate) fn filter(msg: &MSG) -> bool {
    if !matches!(
        msg.message,
        WM_MOUSEWHEEL
            | WM_KEYDOWN
            | WM_SYSKEYDOWN
            | WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_NCLBUTTONDOWN
            | WM_NCRBUTTONDOWN
    ) {
        return false;
    }
    let Some((hwnd, owner, anchor)) =
        LIST.with_borrow(|slot| slot.as_ref().map(|p| (p.hwnd, p.owner, p.anchor)))
    else {
        return false;
    };
    if msg.hwnd != hwnd && msg.hwnd != owner && unsafe { IsChild(owner, msg.hwnd) == 0 } {
        // 其他工具仍可接收自己的滚轮或按键，例如置顶贴图的 Ctrl+滚轮。
        dismiss();
        return false;
    }
    match msg.message {
        WM_MOUSEWHEEL => {
            LIST.with_borrow_mut(|slot| {
                slot.as_mut()
                    .unwrap()
                    .scroll((msg.wParam >> 16) as i16 as i32)
            });
        }
        WM_KEYDOWN => match msg.wParam as u16 {
            VK_ESCAPE => {
                finish(None);
                return true;
            }
            VK_RETURN => {
                finish(LIST.with_borrow(|slot| slot.as_ref()?.focus));
                return true;
            }
            VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT => {
                LIST.with_borrow_mut(|slot| slot.as_mut().unwrap().navigate(msg.wParam as u16));
            }
            _ => {
                finish(None);
                return false;
            }
        },
        WM_LBUTTONDOWN if msg.hwnd == hwnd => return false,
        _ => {
            dismiss();
            // 再次点击语言框只折叠列表，其他控件照常接收点击。
            return msg.hwnd == hwnd
                || (msg.message == WM_LBUTTONDOWN && pt_in_rect(anchor, msg.pt.x, msg.pt.y));
        }
    }
    unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    true
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                LIST.with_borrow(|slot| {
                    if let Some(list) = slot {
                        list.paint(dc)
                    }
                });
                EndPaint(hwnd, &ps);
            }
            WM_NCDESTROY => {
                // 所属窗口先关闭时，Windows 会连带销毁此弹窗。
                LIST.with_borrow_mut(|slot| {
                    if slot.as_ref().is_some_and(|p| p.hwnd == hwnd) {
                        slot.take();
                    }
                });
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_CAPTURECHANGED | WM_MOUSELEAVE | WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let x = lp as i16 as i32;
                let y = (lp >> 16) as i16 as i32;
                let mut capture = false;
                let mut chosen = None;
                LIST.with_borrow_mut(|slot| {
                    let Some(list) = slot else { return };
                    let hit = list.row_at(x, y);
                    match msg {
                        WM_LBUTTONDOWN => {
                            list.pressed = hit;
                            if let Some(thumb) = list.thumb()
                                && x >= thumb.left - scale(4, list.layout.dpi)
                            {
                                let h = thumb.bottom - thumb.top;
                                list.drag = Some(if y >= thumb.top && y < thumb.bottom {
                                    y - thumb.top
                                } else {
                                    h / 2
                                });
                                list.drag_to(y);
                            }
                            capture = hit.is_some() || list.drag.is_some();
                        }
                        WM_LBUTTONUP => {
                            if list.pressed.take() == hit {
                                chosen = hit;
                            }
                            list.drag = None;
                        }
                        WM_CAPTURECHANGED => {
                            list.drag = None;
                            list.pressed = None;
                        }
                        WM_MOUSEMOVE if list.drag.is_some() => list.drag_to(y),
                        WM_MOUSEMOVE => list.focus = hit,
                        _ => list.focus = None,
                    }
                });
                if capture && IsWindowVisible(hwnd) != 0 {
                    SetCapture(hwnd);
                }
                if msg == WM_LBUTTONUP && GetCapture() == hwnd {
                    ReleaseCapture();
                }
                if msg == WM_MOUSEMOVE && IsWindowVisible(hwnd) != 0 {
                    TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    });
                }
                if chosen.is_some() {
                    finish(chosen)
                } else {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::module::{SettingKind, ToolModule};
    use std::{cell::Cell, rc::Rc};

    fn languages() -> &'static [SelectOption] {
        let spec = crate::ai::Assistant
            .setting_specs()
            .into_iter()
            .find(|s| s.key == "language")
            .unwrap();
        let SettingKind::Select { options } = spec.kind else {
            panic!()
        };
        options
    }

    fn owner() -> HWND {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                500,
                320,
                ptr::null_mut(),
                ptr::null_mut(),
                module_handle(),
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        hwnd
    }

    fn show(owner: HWND, current: &str, result: &Rc<Cell<Option<SelectOption>>>) -> HWND {
        let result = Rc::clone(result);
        open(
            owner,
            RECT {
                left: 350,
                top: 8,
                right: 464,
                bottom: 36,
            },
            languages(),
            current,
            move |v| result.set(Some(v)),
        );
        LIST.with_borrow(|slot| slot.as_ref().unwrap().hwnd)
    }

    #[test]
    fn list_fits_above_or_below_on_scaled_negative_monitors() {
        for dpi in [96, 120, 144, 192] {
            let work = RECT {
                left: -1680,
                top: -260,
                right: 0,
                bottom: 720,
            };
            let top = RECT {
                left: -1680,
                top: -250,
                right: -1566,
                bottom: -222,
            };
            let bottom = RECT {
                left: -114,
                top: 674,
                right: 0,
                bottom: 702,
            };
            let a = Layout::new(top, work, languages().len(), dpi);
            let b = Layout::new(bottom, work, languages().len(), dpi);
            assert_eq!(a.visible, MAX_ROWS);
            assert!(a.bounds.left >= work.left && a.bounds.top > top.bottom);
            assert!(b.bounds.right <= work.right && b.bounds.bottom < bottom.top);
            assert_eq!(Layout::new(bottom, work, 2, dpi).visible, 2);
        }
    }

    #[test]
    fn scroll_and_drag_only_move_the_view_then_click_selects_the_correct_language() {
        let owner = owner();
        let result = Rc::new(Cell::new(None));
        let hwnd = show(owner, "auto", &result);
        let mut msg: MSG = unsafe { mem::zeroed() };
        msg.hwnd = owner;
        msg.message = WM_MOUSEWHEEL;
        msg.wParam = ((-60i16) as u16 as usize) << 16;
        assert!(filter(&msg) && filter(&msg));
        let (thumb, y) = LIST.with_borrow(|slot| {
            let p = slot.as_ref().unwrap();
            assert_eq!(p.first, 3);
            assert_eq!(p.selected, 0);
            (
                p.thumb().unwrap(),
                p.layout.pad + p.layout.track() - p.layout.row / 2,
            )
        });
        let mouse = |message, x: i32, y: i32| unsafe {
            SendMessageW(hwnd, message, 0, (x | (y << 16)) as LPARAM);
        };
        mouse(WM_LBUTTONDOWN, thumb.left, thumb.top + 1);
        mouse(WM_MOUSEMOVE, thumb.left, y + 50);
        mouse(WM_LBUTTONUP, thumb.left, y + 50);
        assert!(result.get().is_none());
        mouse(WM_LBUTTONDOWN, 36, y);
        mouse(WM_LBUTTONUP, 36, y);
        assert_eq!(result.get(), languages().last().copied());
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        assert_ne!(unsafe { IsWindow(owner) }, 0);
        unsafe { DestroyWindow(owner) };
    }

    #[test]
    fn outside_click_and_other_tools_keep_their_input() {
        let panel = owner();
        let pin = owner();
        let result = Rc::new(Cell::new(None));
        let mut msg: MSG = unsafe { mem::zeroed() };
        msg.hwnd = show(panel, "auto", &result);
        assert_eq!(unsafe { GetAncestor(msg.hwnd, GA_ROOTOWNER) }, panel);
        msg.message = WM_LBUTTONDOWN;
        assert!(!filter(&msg));
        msg.hwnd = panel;
        msg.pt = LIST.with_borrow(|slot| {
            let r = slot.as_ref().unwrap().anchor;
            POINT {
                x: r.left + 2,
                y: r.top + 2,
            }
        });
        assert!(filter(&msg) && LIST.with_borrow(Option::is_none));
        show(panel, "auto", &result);
        msg.pt.x -= 20;
        assert!(!filter(&msg) && LIST.with_borrow(Option::is_none));
        show(panel, "auto", &result);
        msg.hwnd = pin;
        msg.message = WM_MOUSEWHEEL;
        assert!(!filter(&msg) && LIST.with_borrow(Option::is_none));
        assert!(result.get().is_none());
        unsafe {
            DestroyWindow(panel);
            DestroyWindow(pin);
        }
    }

    #[test]
    fn current_language_is_visible_and_only_explicit_changes_call_back() {
        let owner = owner();
        let result = Rc::new(Cell::new(None));
        let key = |vk: u16| {
            let mut msg: MSG = unsafe { mem::zeroed() };
            msg.hwnd = owner;
            msg.message = WM_KEYDOWN;
            msg.wParam = vk as usize;
            assert!(filter(&msg));
        };
        show(owner, "fa", &result);
        LIST.with_borrow(|slot| {
            let p = slot.as_ref().unwrap();
            assert_eq!(p.first, p.max_first());
        });
        key(VK_HOME);
        key(VK_ESCAPE);
        assert!(result.get().is_none() && LIST.with_borrow(Option::is_none));
        show(owner, "auto", &result);
        key(VK_HOME);
        key(VK_RETURN);
        assert!(result.get().is_none());
        show(owner, "auto", &result);
        key(VK_END);
        key(VK_RETURN);
        assert_eq!(result.take(), languages().last().copied());
        let hwnd = show(owner, "auto", &result);
        unsafe { DestroyWindow(owner) };
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        assert!(result.get().is_none() && LIST.with_borrow(Option::is_none));
    }
}
