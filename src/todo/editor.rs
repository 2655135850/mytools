//! 编辑器独立于列表。失去焦点不清空草稿，也不启动识别或保存。
use super::{
    intake::{self, Input, LocalText},
    store::{self, Repeat, Status, Task},
};
use crate::app::{clipboard, module::SelectOption, theme::*, ui::*};
use std::{cell::RefCell, mem, ptr, sync::mpsc, thread, time::Instant};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    UI::{
        Controls::{EM_LIMITTEXT, EM_SETSEL, WM_MOUSELEAVE},
        HiDpi::AdjustWindowRectExForDpi,
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const TIMER: usize = 1;
const STYLE: u32 = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
const STATES: [Status; 3] = [Status::Open, Status::Waiting, Status::Done];
const REPEATS: [Repeat; 4] = [Repeat::None, Repeat::Daily, Repeat::Weekly, Repeat::Monthly];
const STATE_ITEMS: &[SelectOption] = &[
    SelectOption {
        value: "open",
        label: "待办",
    },
    SelectOption {
        value: "waiting",
        label: "待回复",
    },
    SelectOption {
        value: "done",
        label: "已完成",
    },
];
const REPEAT_ITEMS: &[SelectOption] = &[
    SelectOption {
        value: "none",
        label: "不重复",
    },
    SelectOption {
        value: "daily",
        label: "每天",
    },
    SelectOption {
        value: "weekly",
        label: "每周",
    },
    SelectOption {
        value: "monthly",
        label: "每月",
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Status,
    Repeat,
    Paste,
    Ai,
    Cancel,
    Save,
}

enum Reply {
    Import(Input),
    Ocr(LocalText),
    Draft(Task),
}

struct Pending {
    poll: Box<dyn Fn() -> Option<Result<Reply, String>>>,
    changed: bool,
    message: &'static str,
}

struct Editor {
    hwnd: HWND,
    edits: [HWND; 4],
    dpi: u32,
    fonts: FontSet,
    task: Task,
    image: Option<Input>,
    pending: Option<Pending>,
    notice: Option<(String, bool)>,
    hover: Option<Button>,
    pressed: Option<Button>,
}

thread_local! {
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

fn panel<T>(f: impl FnOnce(&Editor) -> T) -> Option<T> {
    EDITOR.with_borrow(|slot| slot.as_ref().map(f))
}

fn update(f: impl FnOnce(&mut Editor)) {
    let hwnd = EDITOR.with_borrow_mut(|slot| {
        let p = slot.as_mut()?;
        f(p);
        Some(p.hwnd)
    });
    if let Some(hwnd) = hwnd {
        unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
    }
}

fn notify(text: impl Into<String>, error: bool) {
    update(|p| p.notice = Some((text.into(), error)));
}

impl Editor {
    fn rect(&self, l: i32, t: i32, r: i32, b: i32) -> RECT {
        let s = |v| scale(v, self.dpi);
        RECT {
            left: s(l),
            top: s(t),
            right: s(r),
            bottom: s(b),
        }
    }

    fn fields(&self) -> [RECT; 4] {
        [
            self.rect(18, 35, 506, 73),
            self.rect(18, 104, 254, 140),
            self.rect(270, 104, 506, 140),
            self.rect(18, 230, 506, 336),
        ]
    }

    fn buttons(&self) -> [(Button, RECT); 6] {
        use Button::*;
        [
            (Status, self.rect(66, 154, 254, 186)),
            (Repeat, self.rect(318, 154, 506, 186)),
            (Paste, self.rect(320, 195, 390, 224)),
            (Ai, self.rect(396, 195, 506, 224)),
            (Cancel, self.rect(316, 389, 396, 425)),
            (Save, self.rect(406, 389, 506, 425)),
        ]
    }

    fn enabled(&self, b: Button) -> bool {
        self.pending.is_none() || !matches!(b, Button::Ai | Button::Paste)
    }

    fn hit(&self, lp: LPARAM) -> Option<Button> {
        self.buttons().into_iter().find_map(|(b, r)| {
            (self.enabled(b) && pt_in_rect(r, lp as i16 as i32, (lp >> 16) as i16 as i32))
                .then_some(b)
        })
    }

    fn changed(&mut self) {
        if let Some(job) = self.pending.as_mut() {
            job.changed = true;
        }
        self.notice = None;
    }

    fn read(&self) -> Task {
        let [title, source, due, notes] = self.edits.map(get_window_text);
        Task {
            title,
            source,
            due,
            notes: notes.replace("\r\n", "\n"),
            ..self.task.clone()
        }
    }

    fn choices(&self, b: Button) -> (&'static [SelectOption], usize) {
        if b == Button::Status {
            (
                STATE_ITEMS,
                STATES
                    .iter()
                    .position(|v| *v == self.task.status)
                    .unwrap_or(0),
            )
        } else {
            (
                REPEAT_ITEMS,
                REPEATS
                    .iter()
                    .position(|v| *v == self.task.repeat)
                    .unwrap_or(0),
            )
        }
    }

    fn paint(&self, target: HDC) {
        let rc = |l, t, r, b| self.rect(l, t, r, b);
        let area = rc(0, 0, 524, 438);
        let Some(buf) = DoubleBuffer::new(target, area.right, area.bottom) else {
            return;
        };
        let dc = buf.hdc;
        let f = &self.fonts;
        let s = |v| scale(v, self.dpi);
        let text = |label: &str, r, font, color, align| {
            draw_text(
                dc,
                label,
                r,
                font,
                color,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | align,
            );
        };
        fill_rect(dc, area, BG_WINDOW);
        for (label, r) in [
            ("标题", rc(18, 5, 200, 35)),
            ("来源 / 交办人", rc(18, 75, 254, 103)),
            ("到期提醒", rc(270, 75, 506, 103)),
            ("状态", rc(18, 154, 65, 186)),
            ("重复", rc(270, 154, 317, 186)),
            ("备注与原文", rc(18, 195, 113, 224)),
        ] {
            text(label, r, f.body_bold, TEXT_PRIMARY, DT_LEFT);
        }
        text(
            "例如 明天 15:00",
            rc(352, 75, 506, 103),
            f.caption,
            TEXT_SECONDARY,
            DT_RIGHT,
        );
        let focus = unsafe { GetFocus() };
        for (field, r) in self.edits.into_iter().zip(self.fields()) {
            let edge = if field == focus {
                BORDER_FOCUS
            } else {
                BORDER_STRONG
            };
            fill_round_rect(dc, r, s(7), BG_SURFACE, Some(edge));
        }
        let scope = if self.image.is_some() {
            "点 AI 整理时发送原图"
        } else {
            "点 AI 整理时发送备注，留空发标题"
        };
        text(
            scope,
            rc(110, 195, 317, 224),
            f.caption,
            TEXT_SECONDARY,
            DT_LEFT,
        );
        fill_rect(dc, rc(0, 376, 524, 438), BG_SURFACE);
        draw_line(dc, 0, s(376), area.right, s(376), BORDER_LIGHT);
        for (b, r) in self.buttons() {
            let hovered = self.hover == Some(b);
            let label = match b {
                Button::Status | Button::Repeat => {
                    let (opts, i) = self.choices(b);
                    config_window::draw_select(dc, r, opts[i].label, hovered, self.dpi, f);
                    continue;
                }
                Button::Paste => "粘贴",
                Button::Ai if self.image.is_some() => "AI 整理原图",
                Button::Ai => "AI 整理",
                Button::Save => "保存",
                Button::Cancel => "取消",
            };
            let primary = b == Button::Save;
            let (bg, fg) = if primary {
                (if hovered { ACCENT_HOVER } else { ACCENT }, ACCENT_TEXT)
            } else if !self.enabled(b) {
                (BG_WINDOW, TEXT_MUTED)
            } else if hovered {
                (BG_SELECTED, TEXT_PRIMARY)
            } else {
                (BG_SURFACE, TEXT_PRIMARY)
            };
            fill_round_rect(dc, r, s(7), bg, (!primary).then_some(BORDER_STRONG));
            text(
                label,
                r,
                if primary { f.body_bold } else { f.body },
                fg,
                DT_CENTER,
            );
        }
        let (msg, color) = if let Some((notice, err)) = &self.notice {
            (
                notice.as_str(),
                if *err { TEXT_DANGER } else { TEXT_SECONDARY },
            )
        } else if let Some(job) = &self.pending {
            (job.message, TEXT_SECONDARY)
        } else {
            (
                "支持粘贴文字或截图。截图先在本机识别，原图不保存。",
                TEXT_SECONDARY,
            )
        };
        text(msg, rc(18, 338, 506, 374), f.caption, color, DT_LEFT);
        text(
            "Ctrl+Enter 保存    Esc 取消",
            rc(18, 389, 300, 425),
            f.caption,
            TEXT_SECONDARY,
            DT_LEFT,
        );
        buf.present(target);
    }
}

fn import_text(task: &mut Task, raw: &str) -> Result<(), String> {
    if raw.contains('\0') {
        return Err("原文含无效字符，请检查后再粘贴".into());
    }
    let text = raw.replace("\r\n", "\n").replace('\r', "\n");
    let first = text
        .lines()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .ok_or("没有可导入的文字")?;
    let sep = if task.notes.is_empty() { "" } else { "\n\n" };
    let notes = format!("{}{sep}{text}", task.notes);
    if notes.encode_utf16().count() > store::NOTES_LIMIT {
        return Err("原文过长，请缩短后再粘贴".into());
    }
    if task.title.trim().is_empty() {
        let mut n = 0;
        task.title = first
            .chars()
            .take_while(|c| {
                n += c.len_utf16();
                n <= store::TITLE_LIMIT
            })
            .collect();
    }
    task.notes = notes;
    Ok(())
}

// 程序回填会同步发送 EN_CHANGE。只在释放窗口借用后更新真正改变的控件。
fn fill(task: Task) {
    let Some(edits) = panel(|p| p.edits) else {
        return;
    };
    let notes = task.notes.replace("\r\n", "\n").replace('\n', "\r\n");
    for (edit, value) in edits
        .into_iter()
        .zip([&task.title, &task.source, &task.due, &notes])
    {
        if get_window_text(edit) != *value {
            set_window_text(edit, value);
        }
    }
    update(|p| {
        p.task = task;
        p.image = None;
    });
}

fn save() -> Result<(), String> {
    let Some(mut task) = panel(Editor::read) else {
        return Ok(());
    };
    task.title = task.title.trim().into();
    if task.title.is_empty() {
        return Err("请输入待办标题".into());
    }
    task.due = store::normalize_due(&task.due)?;
    if task.repeat != Repeat::None && task.due.is_empty() {
        return Err("重复待办需要填写到期提醒".into());
    }
    super::save(task)?;
    close();
    Ok(())
}

fn wait_for<T: 'static>(
    rx: mpsc::Receiver<Result<T, String>>,
    wrap: fn(T) -> Reply,
    message: &'static str,
) -> Result<(), String> {
    let Some(hwnd) = panel(|p| p.hwnd) else {
        return Ok(());
    };
    if unsafe { SetTimer(hwnd, TIMER, 100, None) } == 0 {
        return Err("无法等待处理结果，请重试".into());
    }
    let started = Instant::now();
    update(|p| {
        p.notice = None;
        p.pending = Some(Pending {
            changed: false,
            message,
            poll: Box::new(move || match rx.try_recv() {
                Ok(result) => Some(result.map(wrap)),
                Err(mpsc::TryRecvError::Empty) if started.elapsed().as_secs() < 120 => None,
                Err(mpsc::TryRecvError::Empty) => Some(Err("处理超时，请稍后重试".into())),
                Err(_) => Some(Err("处理已中断，请重试".into())),
            }),
        });
    });
    Ok(())
}

fn import(input: Input) -> Result<(), String> {
    match input {
        Input::Text(text) => {
            let Some(mut task) = panel(Editor::read) else {
                return Ok(());
            };
            import_text(&mut task, &text)?;
            fill(task);
        }
        image @ Input::Image(_) => {
            // 原图交给识别线程，敏感、过期或被取消的结果不会留在 AI 按钮上。
            update(|p| p.image = None);
            wait_for(intake::local_text(image)?, Reply::Ocr, "正在本机识别截图…")?;
        }
    }
    Ok(())
}

fn organize() -> Result<(), String> {
    let Some(input) = panel(|p| {
        p.image.clone().unwrap_or_else(|| {
            let notes = get_window_text(p.edits[3]).replace("\r\n", "\n");
            Input::Text(if notes.trim().is_empty() {
                get_window_text(p.edits[0])
            } else {
                notes
            })
        })
    }) else {
        return Ok(());
    };
    if matches!(&input, Input::Text(text) if text.trim().is_empty()) {
        return Err("请先填写标题、备注或粘贴截图".into());
    }
    wait_for(
        intake::organize(input, store::now())?,
        Reply::Draft,
        "AI 正在整理草稿…",
    )
}

fn poll(hwnd: HWND) -> Result<(), String> {
    let result = EDITOR.with_borrow_mut(|slot| {
        let p = slot.as_mut()?;
        let job = p.pending.as_ref()?;
        let result = (job.poll)()?;
        let changed = job.changed;
        p.pending = None;
        Some((result, changed))
    });
    let Some((result, changed)) = result else {
        return Ok(());
    };
    unsafe { KillTimer(hwnd, TIMER) };
    if changed {
        return Err("处理期间内容已更改，已保留当前草稿。请按需重试。".into());
    }
    match result? {
        Reply::Import(input) => import(input),
        Reply::Ocr(LocalText::Text(text)) => import(Input::Text(text)),
        Reply::Ocr(LocalText::Unrecognized(image, reason)) => {
            update(|p| p.image = Some(Input::Image(image)));
            Err(reason)
        }
        Reply::Draft(mut draft) => {
            let Some((old, from_image)) = panel(|p| (p.read(), p.image.is_some())) else {
                return Ok(());
            };
            draft.id = old.id;
            draft.reminded = old.reminded;
            draft.status = old.status;
            draft.repeat = old.repeat;
            if draft.source.is_empty() {
                draft.source = old.source;
            }
            if draft.due.is_empty() {
                draft.due = old.due;
            }
            if from_image && !old.notes.is_empty() {
                draft.notes = format!("{}\n\n{}", old.notes, draft.notes);
                if draft.notes.encode_utf16().count() > store::NOTES_LIMIT {
                    return Err("合并原文后备注过长，已保留当前草稿。".into());
                }
            }
            fill(draft);
            notify("AI 草稿已生成，请核对标题和提醒时间后保存。", false);
            Ok(())
        }
    }
}

fn choose(button: Button) {
    let Some((hwnd, anchor, options, i)) = panel(|p| {
        let (options, i) = p.choices(button);
        let anchor = p
            .buttons()
            .into_iter()
            .find(|(b, _)| *b == button)
            .unwrap()
            .1;
        (p.hwnd, anchor, options, i)
    }) else {
        return;
    };
    select::open(hwnd, anchor, options, options[i].value, move |item| {
        let Some(index) = options.iter().position(|v| *v == item) else {
            return;
        };
        update(|p| {
            if p.hwnd != hwnd {
                return;
            }
            if button == Button::Status {
                p.task.status = STATES[index];
            } else {
                p.task.repeat = REPEATS[index];
            }
            p.changed();
        });
    });
}

fn paste() -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("todo-paste".into())
        .spawn(move || {
            let _ = tx.send(intake::clipboard());
        })
        .map_err(|_| "无法读取剪贴板")?;
    // 新一次读取失败时，不能让 AI 按钮继续指向上一张未识别的截图。
    update(|p| p.image = None);
    wait_for(rx, Reply::Import, "正在读取剪贴板…")
}

fn invoke(button: Button) {
    if panel(|p| p.enabled(button)) != Some(true) {
        return;
    }
    let result = match button {
        Button::Cancel => return close(),
        Button::Save => save(),
        Button::Status | Button::Repeat => return choose(button),
        Button::Paste => paste(),
        Button::Ai => organize(),
    };
    if let Err(err) = result {
        notify(err, true);
    }
}

pub(super) fn handle_key(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    let Some((hwnd, edits)) = panel(|p| (p.hwnd, p.edits)) else {
        return false;
    };
    let field = edits.iter().position(|&e| e == msg.hwnd);
    if msg.hwnd != hwnd && field.is_none() {
        return false;
    }
    let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    match msg.wParam as u16 {
        VK_ESCAPE => close(),
        VK_RETURN if ctrl => {
            if msg.lParam & (1 << 30) == 0 {
                invoke(Button::Save);
            }
        }
        VK_TAB => {
            let back = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
            let next = (field.unwrap_or(3) + if back { 3 } else { 1 }) % 4;
            unsafe { SetFocus(edits[next]) };
        }
        VK_A if ctrl && field.is_some() => unsafe {
            SendMessageW(msg.hwnd, EM_SETSEL, 0, -1);
        },
        VK_V if ctrl => {
            // 空白待办可直接粘贴原文。已在编辑时保留文本框原生插入、替换和撤销行为。
            if clipboard::has_text()
                && (matches!(field, Some(1 | 2))
                    || !get_window_text(edits[0]).is_empty()
                    || !get_window_text(edits[3]).is_empty())
            {
                return false;
            }
            if msg.lParam & (1 << 30) == 0 {
                invoke(Button::Paste);
            }
        }
        _ => return false,
    }
    true
}

pub(super) fn active() -> bool {
    // 窗口消息可能在控件更新中重入。此时保留当前草稿对应的存储快照。
    EDITOR.with(|slot| slot.try_borrow().map_or(true, |editor| editor.is_some()))
}

pub(super) fn close() {
    if let Some(p) = EDITOR.take() {
        unsafe {
            KillTimer(p.hwnd, TIMER);
            DestroyWindow(p.hwnd);
        }
        super::release_idle_store();
    }
}

fn arrange() {
    let Some((hwnd, edits, fields, dpi, title, body)) = panel(|p| {
        (
            p.hwnd,
            p.edits,
            p.fields(),
            p.dpi,
            p.fonts.title,
            p.fonts.body,
        )
    }) else {
        return;
    };
    let s = |v| scale(v, dpi);
    for (i, (edit, r)) in edits.into_iter().zip(fields).enumerate() {
        let pad = s(10);
        let height = if i == 3 {
            r.bottom - r.top - s(16)
        } else {
            s(22)
        };
        let y = r.top + (r.bottom - r.top - height) / 2;
        unsafe {
            let font = if i == 0 { title } else { body };
            SendMessageW(edit, WM_SETFONT, font as usize, 1);
            MoveWindow(edit, r.left + pad, y, r.right - r.left - 2 * pad, height, 1);
        }
    }
    unsafe { InvalidateRect(hwnd, ptr::null(), 0) };
}

fn size(dpi: u32) -> (i32, i32) {
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: scale(524, dpi),
        bottom: scale(438, dpi),
    };
    unsafe { AdjustWindowRectExForDpi(&mut rc, STYLE, 0, 0, dpi) };
    (rc.right - rc.left, rc.bottom - rc.top)
}

pub(super) fn show(task: Task, input: Option<Input>) -> Result<(), String> {
    if let Some((hwnd, id)) = panel(|p| (p.hwnd, p.task.id)) {
        if input.is_some() || task.id != id {
            notify("已有待办正在编辑，请先保存或取消当前草稿。", true);
        }
        super::activate(hwnd);
        return Ok(());
    }
    let (hwnd, title) = create(task)?;
    super::activate(hwnd);
    unsafe { SetFocus(title) };
    if let Some(input) = input
        && let Err(err) = import(input)
    {
        notify(err, true);
    }
    Ok(())
}

fn create(task: Task) -> Result<(HWND, HWND), String> {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hInstance: module_handle(),
            lpszClassName: w!("PanToolsTodoEditor"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let title = if task.id == 0 {
            "新建待办 · PanTools"
        } else {
            "编辑待办 · PanTools"
        };
        let hwnd = CreateWindowExW(
            0,
            class.lpszClassName,
            to_wide(title).as_ptr(),
            STYLE,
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
            return Err("无法创建待办编辑窗口".into());
        }
        let dpi = window_dpi(hwnd);
        let (w, h) = size(dpi);
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER,
        );
        position_on_cursor_monitor(hwnd, w, h, 0.2);
        apply_dwm_rounded_corners(hwnd);
        let mut edits = [ptr::null_mut(); 4];
        let placeholders = ["要做什么？", "姓名、团队或消息来源", "例如 明天 15:00", ""];
        for (i, edit) in edits.iter_mut().enumerate() {
            let style = if i == 3 {
                WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32
            } else {
                ES_AUTOHSCROLL as u32
            };
            *edit = CreateWindowExW(
                0,
                w!("EDIT"),
                ptr::null(),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                1,
                1,
                hwnd,
                ptr::null_mut(),
                class.hInstance,
                ptr::null(),
            );
            if edit.is_null() {
                DestroyWindow(hwnd);
                return Err("无法创建待办输入框".into());
            }
            // 多行 EDIT 按 CRLF 计数，最终长度在保存前按实际存储内容校验。
            SendMessageW(*edit, EM_LIMITTEXT, store::NOTES_LIMIT * 2, 0);
            set_edit_placeholder(*edit, placeholders[i]);
        }
        EDITOR.replace(Some(Editor {
            hwnd,
            edits,
            dpi,
            fonts: FontSet::new(dpi),
            task: Task::default(),
            image: None,
            pending: None,
            notice: None,
            hover: None,
            pressed: None,
        }));
        fill(task);
        arrange();
        Ok((hwnd, edits[0]))
    }
}

fn pointer(hwnd: HWND, msg: u32, lp: LPARAM) {
    let mut capture = false;
    let mut click = None;
    let redraw = EDITOR.with_borrow_mut(|slot| {
        let Some(p) = slot else { return false };
        let hit = p.hit(lp);
        match msg {
            WM_LBUTTONDOWN => {
                p.pressed = hit;
                capture = hit.is_some();
            }
            WM_CAPTURECHANGED | WM_CANCELMODE | WM_LBUTTONUP => {
                let down = p.pressed.take();
                if msg == WM_LBUTTONUP && hit == down {
                    click = down;
                }
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                let next = if msg == WM_MOUSEMOVE { hit } else { None };
                if p.hover == next {
                    return false;
                }
                p.hover = next;
            }
            _ => {}
        }
        true
    });
    unsafe {
        if capture {
            SetCapture(hwnd);
        }
        if matches!(msg, WM_LBUTTONUP | WM_CANCELMODE) && GetCapture() == hwnd {
            ReleaseCapture();
        }
        if msg == WM_MOUSEMOVE && redraw {
            TrackMouseEvent(&mut TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            });
        }
        if redraw {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
    }
    if let Some(b) = click {
        invoke(b);
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => close(),
            WM_ERASEBKGND => return 1,
            WM_CTLCOLOREDIT => {
                SetTextColor(wp as HDC, TEXT_PRIMARY);
                SetBkColor(wp as HDC, BG_SURFACE);
                return GetStockObject(WHITE_BRUSH) as isize;
            }
            WM_COMMAND => match (wp >> 16) as u32 {
                EN_CHANGE => update(|p| {
                    p.changed();
                    if lp as HWND == p.edits[3] {
                        p.image = None;
                    }
                }),
                EN_SETFOCUS | EN_KILLFOCUS => {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                EN_MAXTEXT => notify("文字过长，请缩短输入内容。", true),
                _ => {}
            },
            WM_TIMER if wp == TIMER => {
                if let Err(err) = poll(hwnd) {
                    notify(err, true);
                }
            }
            WM_DPICHANGED => {
                let dpi = wp as u16 as u32;
                let old = EDITOR.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    p.dpi = dpi;
                    Some(mem::replace(&mut p.fonts, FontSet::new(dpi)))
                });
                if let Some(_old) = old {
                    let suggested = *(lp as *const RECT);
                    let (w, h) = size(dpi);
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        suggested.left,
                        suggested.top,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                    arrange();
                }
            }
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let _ = panel(|p| p.paint(dc));
                EndPaint(hwnd, &ps);
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_CAPTURECHANGED
            | WM_CANCELMODE => pointer(hwnd, msg, lp),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_keeps_original_text_and_does_not_replace_a_title() {
        let mut task = Task::default();
        let line = format!("{}😀", "甲".repeat(store::TITLE_LIMIT - 1));
        import_text(&mut task, &format!("\r\n{line}\r\n第二行")).unwrap();
        assert_eq!(task.title, "甲".repeat(store::TITLE_LIMIT - 1));
        assert_eq!(task.notes, format!("\n{line}\n第二行"));
        let title = task.title.clone();
        import_text(&mut task, "补充").unwrap();
        assert_eq!(task.title, title);
        assert!(task.notes.ends_with("第二行\n\n补充"));
        let old = task.clone();
        assert!(import_text(&mut task, &"A".repeat(store::NOTES_LIMIT)).is_err());
        assert_eq!(task, old);
    }

    #[test]
    fn hidden_editor_rejects_stale_replies_and_keeps_local_metadata() {
        let mut task = Task {
            id: 27,
            title: "跟进".into(),
            notes: "第一行\n第二行".into(),
            source: "同事".into(),
            due: "2027-01-01 15:00".into(),
            status: Status::Waiting,
            repeat: Repeat::Weekly,
            reminded: true,
        };
        let (hwnd, title) = create(task.clone()).unwrap();
        assert_eq!(panel(Editor::read).unwrap(), task);
        let send = || {
            let (tx, rx) = mpsc::channel();
            wait_for(rx, Reply::Draft, "模拟处理").unwrap();
            tx.send(Ok(Task {
                title: "整理后的标题".into(),
                notes: task.notes.clone(),
                ..Task::default()
            }))
            .unwrap();
        };
        send();
        set_window_text(title, "手动编辑");
        assert!(poll(hwnd).is_err());
        assert_eq!(get_window_text(title), "手动编辑");
        send();
        poll(hwnd).unwrap();
        task.title = "整理后的标题".into();
        assert_eq!(panel(Editor::read).unwrap(), task);
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        close();
        assert!(!active());
    }
}
