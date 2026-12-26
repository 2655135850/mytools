//! 主线程只管理窗口。每次请求独占一个通道，关闭窗口后旧响应无法覆盖下一次结果。
use std::{cell::RefCell, mem, ptr, sync::mpsc, thread};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

use crate::app::{self, clipboard, theme::*, ui::*};

const READY: u32 = WM_APP + 71;
struct Panel {
    hwnd: HWND,
    edit: HWND,
    fonts: FontSet,
    dpi: u32,
    receiver: mpsc::Receiver<Result<String, String>>,
    text: Option<String>,
    label: &'static str,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
}

pub(super) fn close() {
    let old = PANEL.take();
    if let Some(panel) = old {
        unsafe {
            DestroyWindow(panel.hwnd);
        }
    }
}

pub fn dismiss_result(target: HWND) -> bool {
    let ours = PANEL.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|p| target == p.hwnd || target == p.edit)
    });
    if ours {
        close();
    }
    ours
}

pub(super) fn show(
    title: &str,
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    close();
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("MyToolsAIResult"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            to_wide(title).as_ptr(),
            WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
            pt.x,
            pt.y,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            module_handle(),
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("无法创建 AI 结果窗口".into());
        }
        let dpi = window_dpi(hwnd);
        let s = |n| scale(n, dpi);
        let fonts = FontSet::new(dpi);
        let (width, height) = (s(460), s(328));
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOACTIVATE,
        );
        position_on_cursor_monitor(hwnd, width, height, 0.26);
        apply_dwm_rounded_corners(hwnd);
        let mut area: RECT = mem::zeroed();
        GetClientRect(hwnd, &mut area);
        let edit = CreateWindowExW(
            0,
            w!("EDIT"),
            w!("正在处理，请稍候…"),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32,
            s(16),
            s(16),
            area.right - s(32),
            area.bottom - s(76),
            hwnd,
            ptr::null_mut(),
            class.hInstance,
            ptr::null(),
        );
        if edit.is_null() {
            DestroyWindow(hwnd);
            return Err("无法创建文本视图".into());
        }
        SendMessageW(edit, WM_SETFONT, fonts.body as usize, 1);
        let (send, receiver) = mpsc::channel();
        let dest = hwnd as isize;
        PANEL.replace(Some(Panel {
            hwnd,
            edit,
            fonts,
            dpi,
            receiver,
            text: None,
            label: "处理中",
        }));
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        if thread::Builder::new()
            .name("ai-request".into())
            .spawn(move || {
                if send.send(work()).is_ok() {
                    PostMessageW(dest as HWND, READY, 0, 0);
                }
            })
            .is_err()
        {
            close();
            return Err("无法启动 AI 请求".into());
        }
    }
    Ok(())
}

fn buttons(area: RECT, dpi: u32) -> [RECT; 2] {
    let s = |v| scale(v, dpi);
    let top = area.bottom - s(44);
    let bottom = area.bottom - s(12);
    [
        RECT {
            left: s(12),
            right: s(95),
            top,
            bottom,
        },
        RECT {
            left: area.right - s(116),
            right: area.right - s(16),
            top,
            bottom,
        },
    ]
}

fn paint(target: HDC, area: RECT, dpi: u32, fonts: &FontSet, label: &str) {
    // 与配置窗口共用透明文字背景，避免默认的白色字框覆盖按钮底色。
    let Some(buffer) = DoubleBuffer::new(target, area.right, area.bottom) else {
        return;
    };
    let dc = buffer.hdc;
    fill_rect(dc, area, BG_SURFACE);
    let [left, right] = buttons(area, dpi);
    let divider = area.bottom - scale(55, dpi);
    draw_line(dc, 0, divider, area.right, divider, BORDER_LIGHT);
    let flags = DT_CENTER | DT_VCENTER | DT_SINGLELINE;
    draw_text(dc, "AI 设置", left, fonts.body, TEXT_SECONDARY, flags);
    let busy = label == "处理中";
    fill_round_rect(
        dc,
        right,
        scale(7, dpi),
        if busy { BG_HOVER } else { BG_WINDOW },
        Some(if busy { BORDER_LIGHT } else { BORDER_STRONG }),
    );
    draw_text(
        dc,
        label,
        right,
        fonts.body_bold,
        if busy { TEXT_SECONDARY } else { TEXT_PRIMARY },
        flags,
    );
    buffer.present(target);
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => {
                close();
                0
            }
            WM_ERASEBKGND => 1,
            WM_CTLCOLORSTATIC => {
                SetTextColor(wp as HDC, TEXT_PRIMARY);
                SetBkColor(wp as HDC, BG_SURFACE);
                GetStockObject(WHITE_BRUSH) as isize
            }
            READY => {
                let update = PANEL.with_borrow_mut(|slot| {
                    let panel = slot.as_mut()?;
                    let result = panel.receiver.try_recv().ok()?;
                    let display = match result {
                        Ok(text) => {
                            let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
                            panel.label = "复制全文";
                            panel.text = Some(text.clone());
                            text
                        }
                        Err(err) => {
                            panel.label = "关闭";
                            err
                        }
                    };
                    Some((panel.edit, display))
                });
                if let Some((edit, display)) = update {
                    set_window_text(edit, &display);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                0
            }
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut area = mem::zeroed();
                GetClientRect(hwnd, &mut area);
                PANEL.with_borrow(|slot| {
                    if let Some(p) = slot {
                        paint(dc, area, p.dpi, &p.fonts, p.label);
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_LBUTTONUP => {
                let mut area = mem::zeroed();
                GetClientRect(hwnd, &mut area);
                let x = lp as i16 as i32;
                let y = (lp >> 16) as i16 as i32;
                let action = PANEL.with_borrow(|slot| {
                    let panel = slot.as_ref()?;
                    let [left, right] = buttons(area, panel.dpi);
                    if pt_in_rect(left, x, y) {
                        Some((true, None))
                    } else if pt_in_rect(right, x, y) && panel.label != "处理中" {
                        Some((false, panel.text.clone()))
                    } else {
                        None
                    }
                });
                match action {
                    Some((false, Some(text))) => match clipboard::copy_text(hwnd, &text) {
                        Ok(()) => close(),
                        Err(err) => show_info_message(hwnd, "复制失败", &err),
                    },
                    Some((false, None)) => close(),
                    Some((true, _)) => {
                        close();
                        app::post_action(app::AppAction::OpenToolConfig("ai".into()));
                    }
                    _ => {}
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_labels_are_visible_on_light_buttons() {
        unsafe {
            let screen = GetDC(ptr::null_mut());
            let canvas = DoubleBuffer::new(screen, 690, 120);
            ReleaseDC(ptr::null_mut(), screen);
            let dc = canvas.as_ref().unwrap().hdc;
            // 模拟 BeginPaint 返回的默认不透明白色文本背景。
            SetBkMode(dc, OPAQUE as i32);
            SetBkColor(dc, BG_SURFACE);
            for dpi in [96, 144] {
                let fonts = FontSet::new(dpi);
                let area = RECT {
                    left: 0,
                    top: 0,
                    right: scale(460, dpi),
                    bottom: scale(80, dpi),
                };
                let [_, button] = buttons(area, dpi);
                for label in ["关闭", "复制全文", "处理中"] {
                    paint(dc, area, dpi, &fonts, label);
                    let middle = (button.top + button.bottom) / 2;
                    let fill = GetPixel(dc, button.left + scale(6, dpi), middle);
                    let mut ink = 0;
                    let mut white = 0;
                    for y in button.top + scale(6, dpi)..button.bottom - scale(6, dpi) {
                        for x in button.left + scale(10, dpi)..button.right - scale(10, dpi) {
                            let color = GetPixel(dc, x, y);
                            if color & 255 < 160 {
                                ink += 1;
                            }
                            if color == BG_SURFACE {
                                white += 1;
                            }
                        }
                    }
                    assert!(fill & 255 > 220, "{label} @ {dpi} DPI 按钮底色过暗");
                    assert!(ink > 20, "{label} @ {dpi} DPI 缺少深色字形");
                    assert!(white < 10, "{label} @ {dpi} DPI 出现白色字框");
                }
            }
        }
    }
}
