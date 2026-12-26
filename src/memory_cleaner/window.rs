use super::Action;
use crate::app::{self, AppAction, theme::*, ui::*};
use std::{cell::RefCell, mem, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN},
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const WIDTH: i32 = 420;
const ROW_TOP: i32 = 112;
const ROW: i32 = 28;
const TIMER: usize = 1;
const FLAGS: u32 = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
const GREEN: u32 = rgb(5, 122, 87);
const WARNING: u32 = rgb(159, 92, 15);
const RESTART_LABEL: &str = "以管理员身份重启";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Button {
    RestartAsAdmin,
    Settings,
    Close,
    Clean,
}

struct Panel {
    hwnd: HWND,
    dpi: u32,
    fonts: FontSet,
    plan: Vec<Action>,
    admin: bool,
    pressed: Option<Button>,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

impl Panel {
    fn can_run(&self) -> bool {
        self.plan.iter().any(|a| a.allowed(self.admin))
    }

    fn notes(&self) -> impl Iterator<Item = (&'static str, u32)> {
        let notes = if self.admin {
            let risk = self.plan.iter().any(|a| a.risky());
            [
                risk.then_some(("清理所选区域可能导致系统短暂卡顿。", WARNING)),
                (!cfg!(debug_assertions)).then_some((
                    "可在「App 本体设置」中选择登录时以管理员身份启动。",
                    TEXT_SECONDARY,
                )),
            ]
        } else {
            let scope = if self.can_run() {
                "普通权限仅清理本次登录中可访问的进程工作集。"
            } else {
                "所选项目均需管理员权限，请点击上方「以管理员身份重启」。"
            };
            [
                Some((scope, TEXT_SECONDARY)),
                Some((
                    "重启后整个工具箱以管理员身份运行，剪贴板历史将清空。",
                    WARNING,
                )),
            ]
        };
        notes.into_iter().flatten()
    }

    fn footer(&self) -> i32 {
        ROW_TOP + ROW * self.plan.len() as i32 + 12 + 22 * self.notes().count() as i32
    }

    fn size(&self) -> (i32, i32) {
        (scale(WIDTH, self.dpi), scale(self.footer() + 68, self.dpi))
    }

    fn rect(&self, left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        let s = |v| scale(v, self.dpi);
        RECT {
            left: s(left),
            top: s(top),
            right: s(right),
            bottom: s(bottom),
        }
    }

    fn button(&self, target: Button) -> RECT {
        match target {
            Button::RestartAsAdmin => self.rect(146, 8, 310, 40),
            Button::Settings => self.rect(317, 8, 369, 40),
            Button::Close => self.rect(374, 8, 406, 40),
            Button::Clean => self.rect(292, self.footer() + 14, 400, self.footer() + 54),
        }
    }

    fn restart_label(&self) -> RECT {
        self.rect(179, 8, 303, 40)
    }

    fn enabled(&self, target: Button, busy: bool) -> bool {
        match target {
            Button::RestartAsAdmin => !busy && !self.admin,
            Button::Settings => !busy,
            Button::Close => true,
            Button::Clean => !busy && self.can_run(),
        }
    }

    fn hit(&self, lp: LPARAM) -> Option<Button> {
        let x = lp as i16 as i32;
        let y = (lp >> 16) as i16 as i32;
        [
            Button::Close,
            Button::Settings,
            Button::RestartAsAdmin,
            Button::Clean,
        ]
        .into_iter()
        .find(|&b| pt_in_rect(self.button(b), x, y) && self.enabled(b, super::busy()))
    }

    fn release(&mut self, msg: u32, lp: LPARAM) -> Option<Button> {
        let down = self.pressed.take()?;
        (msg == WM_LBUTTONUP && self.hit(lp) == Some(down)).then_some(down)
    }

    fn draw_usage(&self, dc: HDC) {
        let label = self.rect(20, 49, 270, 77);
        let mut bar = self.rect(20, 83, 400, 91);
        let radius = scale(4, self.dpi);
        fill_round_rect(dc, bar, radius, BG_SELECTED, None);
        let Some(m) = super::memory().filter(|m| m.total > 0) else {
            draw_text(
                dc,
                "暂时无法读取内存用量",
                label,
                self.fonts.body,
                TEXT_SECONDARY,
                FLAGS,
            );
            return;
        };
        let used = m.used();
        let fraction = used as f64 / m.total as f64;
        let gib = |bytes: u64| bytes as f64 / (1u64 << 30) as f64;
        let usage = format!(
            "已用 {:.0}%    {:.1} / {:.1} GiB",
            fraction * 100.,
            gib(used),
            gib(m.total)
        );
        let free = format!("可用 {:.1} GiB", gib(m.available));
        draw_text(dc, &usage, label, self.fonts.body_bold, TEXT_PRIMARY, FLAGS);
        draw_text(
            dc,
            &free,
            self.rect(270, 49, 400, 77),
            self.fonts.body,
            TEXT_PRIMARY,
            FLAGS | DT_RIGHT,
        );
        bar.right = bar.left + (f64::from(bar.right - bar.left) * fraction).round() as i32;
        if bar.right > bar.left {
            fill_round_rect(dc, bar, radius, STATUS_ON, None);
        }
    }

    fn paint(&self, target: HDC) {
        let (w, h) = self.size();
        let Some(buffer) = DoubleBuffer::new(target, w, h) else {
            return;
        };
        let dc = buffer.hdc;
        let s = |v| scale(v, self.dpi);
        let rc = |l, t, r, b| self.rect(l, t, r, b);
        let text = |value: &str, area, font, color, align| {
            draw_text(dc, value, area, font, color, FLAGS | align);
        };
        let f = &self.fonts;
        let busy = super::busy();
        let report = if busy { None } else { super::last_report() };
        fill_rect(dc, rc(0, 0, WIDTH, self.footer() + 68), BG_SURFACE);
        text(
            "内存清理",
            rc(20, 0, 140, 48),
            f.title,
            TEXT_PRIMARY,
            DT_LEFT,
        );
        if self.admin {
            draw_circle(dc, s(251), s(24), s(3), STATUS_ON);
            text("管理员", rc(261, 8, 310, 40), f.body, GREEN, DT_LEFT);
        } else {
            let button = self.button(Button::RestartAsAdmin);
            let bg = if self.pressed == Some(Button::RestartAsAdmin) {
                BG_SELECTED
            } else {
                BG_WINDOW
            };
            fill_round_rect(dc, button, s(6), bg, Some(BORDER_LIGHT));
            // 系统共享盾牌图标的生命周期由 Windows 管理。
            unsafe {
                let icon = LoadIconW(ptr::null_mut(), IDI_SHIELD);
                if !icon.is_null() {
                    DrawIconEx(
                        dc,
                        s(158),
                        s(16),
                        icon,
                        s(16),
                        s(16),
                        0,
                        ptr::null_mut(),
                        DI_NORMAL,
                    );
                }
            }
            let color = if busy { TEXT_MUTED } else { TEXT_PRIMARY };
            text(
                RESTART_LABEL,
                self.restart_label(),
                f.body,
                color,
                DT_CENTER,
            );
        }
        for b in [Button::Settings, Button::Close] {
            if self.pressed == Some(b) {
                fill_round_rect(dc, self.button(b), s(6), BG_SELECTED, None);
            }
        }
        let color = if busy { TEXT_MUTED } else { TEXT_SECONDARY };
        text(
            "设置",
            self.button(Button::Settings),
            f.body,
            color,
            DT_CENTER,
        );
        draw_line(dc, s(385), s(19), s(395), s(29), TEXT_SECONDARY);
        draw_line(dc, s(395), s(19), s(385), s(29), TEXT_SECONDARY);
        self.draw_usage(dc);
        draw_line(dc, s(20), s(104), s(400), s(104), BORDER_LIGHT);

        let mut top = ROW_TOP;
        for &action in &self.plan {
            let row = report
                .as_ref()
                .and_then(|r| r.rows.iter().find(|v| v.0 == action));
            let (status, color, dot) = if !action.allowed(self.admin) {
                ("需管理员", TEXT_SECONDARY, STATUS_OFF)
            } else if busy {
                ("清理中…", TEXT_SECONDARY, STATUS_ON)
            } else if let Some((_, ok, message)) = row {
                let color = if *ok { GREEN } else { TEXT_DANGER };
                (message.as_str(), color, color)
            } else {
                ("待清理", TEXT_SECONDARY, STATUS_ON)
            };
            draw_circle(dc, s(24), s(top + ROW / 2), s(3), dot);
            text(
                action.label(),
                rc(37, top, 196, top + ROW),
                f.body,
                TEXT_PRIMARY,
                DT_LEFT,
            );
            text(
                status,
                rc(196, top, 400, top + ROW),
                f.caption,
                color,
                DT_RIGHT,
            );
            top += ROW;
        }
        for (note, color) in self.notes() {
            text(
                note,
                rc(20, top + 3, 400, top + 25),
                f.caption,
                color,
                DT_LEFT,
            );
            top += 22;
        }

        let foot = self.footer();
        draw_line(dc, 0, s(foot), w, s(foot), BORDER_LIGHT);
        let (summary, hint) = if busy {
            ("正在清理内存…", "关闭窗口后会继续清理")
        } else if !self.can_run() {
            ("没有可执行的项目", "Esc 关闭")
        } else if let Some(r) = &report {
            (r.summary.as_str(), "Enter 再次清理    Esc 关闭")
        } else {
            ("Enter 立即清理    Esc 关闭", "")
        };
        let bottom = if hint.is_empty() {
            foot + 56
        } else {
            foot + 34
        };
        text(
            summary,
            rc(20, foot + 12, 282, bottom),
            f.body,
            TEXT_PRIMARY,
            DT_LEFT,
        );
        text(
            hint,
            rc(20, foot + 34, 282, foot + 56),
            f.caption,
            TEXT_SECONDARY,
            DT_LEFT,
        );
        let color = if !self.enabled(Button::Clean, busy) {
            TEXT_MUTED
        } else if self.pressed == Some(Button::Clean) {
            ACCENT_HOVER
        } else {
            ACCENT
        };
        let button = self.button(Button::Clean);
        fill_round_rect(dc, button, s(8), color, None);
        let label = if busy { "清理中…" } else { "立即清理" };
        text(label, button, f.body_bold, ACCENT_TEXT, DT_CENTER);
        buffer.present(target);
    }
}

pub(crate) fn close() {
    if let Some(p) = PANEL.take() {
        popup::unwatch(p.hwnd);
        unsafe {
            KillTimer(p.hwnd, TIMER);
            DestroyWindow(p.hwnd);
        }
    }
}

pub(super) fn show(plan: Vec<Action>, admin: bool) -> Result<(), String> {
    close();
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW | CS_DBLCLKS,
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpfnWndProc: Some(proc),
            lpszClassName: w!("PanToolsMemoryCleaner"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            w!("内存清理"),
            WS_POPUP,
            pt.x,
            pt.y,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            class.hInstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("无法创建内存清理窗口".into());
        }
        let dpi = window_dpi(hwnd);
        let panel = Panel {
            hwnd,
            dpi,
            fonts: FontSet::new(dpi),
            plan,
            admin,
            pressed: None,
        };
        let (w, h) = panel.size();
        PANEL.replace(Some(panel));
        if SetTimer(hwnd, TIMER, 1000, None) == 0 {
            close();
            return Err("无法启动内存用量刷新计时器".into());
        }
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, w, h, SWP_NOMOVE | SWP_NOACTIVATE);
        position_on_cursor_monitor(hwnd, w, h, 0.22);
        apply_dwm_rounded_corners(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        popup::watch(hwnd);
    }
    Ok(())
}

fn confirm(start: impl FnOnce(Vec<Action>, bool) -> Result<(), String>) -> Result<(), String> {
    let request = PANEL.with_borrow(|slot| {
        let p = slot.as_ref()?;
        p.can_run().then(|| (p.plan.clone(), p.admin))
    });
    if let Some((plan, admin)) = request {
        // 后台任务不依赖窗口。启动失败时保留浮窗，方便重试。
        start(plan, admin)?;
        close();
    }
    Ok(())
}

fn invoke(hwnd: HWND, button: Button) {
    let enabled = PANEL.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|p| p.hwnd == hwnd && p.enabled(button, super::busy()))
    });
    if !enabled {
        return;
    }
    match button {
        Button::Close => close(),
        Button::RestartAsAdmin => {
            close();
            app::post_action(AppAction::RestartAsAdmin);
        }
        Button::Settings => {
            close();
            app::post_action(AppAction::OpenToolConfig("memory_cleaner".into()));
        }
        Button::Clean => {
            if let Err(err) = confirm(super::start) {
                show_info_message(hwnd, "内存清理", &err);
            }
        }
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => close(),
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => popup::deactivated(hwnd, lp),
            WM_ERASEBKGND => return 1,
            WM_TIMER if wp == TIMER => {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            WM_DPICHANGED => {
                let size = PANEL.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    p.dpi = wp as u16 as u32;
                    p.fonts = FontSet::new(p.dpi);
                    Some(p.size())
                });
                if let Some((w, h)) = size {
                    let rc = *(lp as *const RECT);
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        rc.left,
                        rc.top,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                PANEL.with_borrow(|slot| {
                    if let Some(p) = slot {
                        p.paint(dc);
                    }
                });
                EndPaint(hwnd, &ps);
            }
            WM_KEYDOWN if wp as u16 == VK_ESCAPE => close(),
            WM_KEYDOWN if wp as u16 == VK_RETURN => {
                // 长按快捷启动的回车键不能在新窗口里继续触发清理。
                if lp & (1 << 30) == 0 {
                    invoke(hwnd, Button::Clean);
                }
            }
            WM_MOUSEMOVE => {
                if PANEL.with_borrow(|slot| slot.as_ref()?.hit(lp)).is_some() {
                    SetCursor(LoadCursorW(ptr::null_mut(), IDC_HAND));
                }
            }
            WM_LBUTTONDOWN => {
                let hit = PANEL.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    p.pressed = p.hit(lp);
                    p.pressed
                });
                if hit.is_some() {
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE => {
                let click = PANEL.with_borrow_mut(|slot| slot.as_mut()?.release(msg, lp));
                // 释放捕获会同步触发 WM_CAPTURECHANGED，不能持有 PANEL 借用。
                if msg != WM_CAPTURECHANGED && GetCapture() == hwnd {
                    ReleaseCapture();
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                if let Some(button) = click {
                    invoke(hwnd, button);
                }
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

#[test]
fn confirmation_closes_the_window_only_after_successful_start() {
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            module_handle(),
            ptr::null(),
        )
    };
    assert!(!hwnd.is_null());
    PANEL.replace(Some(Panel {
        hwnd,
        dpi: 96,
        fonts: FontSet::new(96),
        plan: vec![Action::WorkingSets],
        admin: false,
        pressed: None,
    }));
    assert!(confirm(|_, _| Err("启动失败".into())).is_err());
    assert_ne!(unsafe { IsWindow(hwnd) }, 0);
    confirm(|plan, admin| {
        assert_eq!(plan, [Action::WorkingSets]);
        assert!(!admin);
        Ok(())
    })
    .unwrap();
    assert_eq!(unsafe { IsWindow(hwnd) }, 0);
    assert!(PANEL.with_borrow(Option::is_none));
}

#[test]
fn confirmation_needs_permission_and_a_complete_click() {
    let mut p = Panel {
        hwnd: ptr::null_mut(),
        dpi: 144,
        fonts: FontSet::new(144),
        plan: vec![Action::Standby],
        admin: false,
        pressed: None,
    };
    let point = |r: RECT| ((r.top as LPARAM + 2) << 16) | (r.left as LPARAM + 2);
    let clean = point(p.button(Button::Clean));
    assert!(!p.can_run());
    assert_eq!(p.hit(clean), None);
    p.admin = true;
    assert!(p.notes().any(|(note, _)| note.contains("卡顿")));
    let clean = point(p.button(Button::Clean));
    assert_eq!(p.release(WM_LBUTTONUP, clean), None);
    p.pressed = p.hit(clean);
    assert_eq!(p.release(WM_CAPTURECHANGED, clean), None);
    p.pressed = p.hit(clean);
    let settings = point(p.button(Button::Settings));
    assert_eq!(p.release(WM_LBUTTONUP, settings), None);
    p.pressed = p.hit(clean);
    assert_eq!(p.release(WM_LBUTTONUP, clean), Some(Button::Clean));
    p.admin = false;
    p.plan.push(Action::WorkingSets);
    assert!(p.can_run());
    assert!(!Action::Standby.allowed(p.admin));
}

#[test]
fn restart_button_fits_and_needs_an_explicit_click_in_normal_mode() {
    for dpi in [96, 120, 144, 192] {
        let mut p = Panel {
            hwnd: ptr::null_mut(),
            dpi,
            fonts: FontSet::new(dpi),
            plan: vec![Action::FileCache],
            admin: false,
            pressed: None,
        };
        let restart = Button::RestartAsAdmin;
        let area = p.button(restart);
        let label = p.restart_label();
        let dc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
        assert!(!dc.is_null());
        let width = measure_text_width(dc, RESTART_LABEL, p.fonts.body);
        let notes_fit = p
            .notes()
            .all(|(note, _)| measure_text_width(dc, note, p.fonts.caption) <= scale(380, dpi));
        unsafe { DeleteDC(dc) };
        assert!(width > 0 && width <= label.right - label.left);
        assert!(notes_fit);
        assert!(p.notes().any(|(note, _)| note.contains("剪贴板历史")));
        assert!(area.left >= scale(140, dpi) && area.right < p.button(Button::Settings).left);
        assert!(area.left < label.left && label.right < area.right);
        assert!(!p.enabled(Button::Clean, false));
        assert!(!p.enabled(restart, true));
        let click = ((label.top as LPARAM + 2) << 16) | (label.left as LPARAM + 2);
        assert_eq!(p.release(WM_LBUTTONUP, click), None);
        p.pressed = p.hit(click);
        assert_eq!(p.release(WM_LBUTTONUP, click), Some(restart));
        p.admin = true;
        assert_eq!(p.hit(click), None);
        assert!(p.enabled(Button::Clean, false));
    }
}
