//! 外部点击收起未保存的草稿。图片只留在本次编辑中，主动选择 AI 整理才发送。
use super::{
    chrome, due,
    intake::{self, Input},
    store::{self, Repeat, Status, Task},
    window,
};
use crate::app::{clipboard, module::SelectOption, theme::*, ui::*};
use crate::screenshot::recognition::Image;
use std::{
    cell::RefCell,
    mem, ptr,
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::DataExchange::GetClipboardSequenceNumber,
    UI::{
        Controls::{
            DTN_DATETIMECHANGE, EM_LIMITTEXT, EM_SETSEL, NM_KILLFOCUS, NM_SETFOCUS, NMHDR,
            WM_MOUSELEAVE,
        },
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const TIMER: usize = 1;
const DISMISS: u32 = WM_APP + 47;
const WIDTH: i32 = 524;
const HEIGHT: i32 = chrome::HEIGHT + 466;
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
    Remove(usize),
    Ai,
    Cancel,
    Save,
}

enum Reply {
    Import(Input),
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
    caption: chrome::Caption,
    original: Task,
    task: Task,
    images: Vec<Arc<Image>>,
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
            top: s(t + chrome::HEIGHT),
            right: s(r),
            bottom: s(b + chrome::HEIGHT),
        }
    }

    fn fields(&self) -> [RECT; 4] {
        [
            self.rect(18, 35, 506, 73),
            self.rect(18, 104, 254, 140),
            self.rect(270, 104, 506, 140),
            self.rect(18, if self.images.is_empty() { 230 } else { 282 }, 506, 364),
        ]
    }

    fn buttons(&self) -> [(Button, RECT); 6] {
        use Button::*;
        [
            (Status, self.rect(66, 154, 254, 186)),
            (Repeat, self.rect(318, 154, 506, 186)),
            (Paste, self.rect(320, 195, 390, 224)),
            (Ai, self.rect(396, 195, 506, 224)),
            (Cancel, self.rect(316, 417, 396, 453)),
            (Save, self.rect(406, 417, 506, 453)),
        ]
    }

    fn enabled(&self, b: Button) -> bool {
        self.pending.is_none() || !matches!(b, Button::Ai | Button::Paste | Button::Remove(_))
    }

    fn thumbnail(&self, i: usize) -> (RECT, RECT) {
        let left = 18 + 82 * i as i32;
        (
            self.rect(left, 230, left + 76, 275),
            self.rect(left + 53, 230, left + 76, 275),
        )
    }

    fn hit(&self, lp: LPARAM) -> Option<Button> {
        let inside = |r| pt_in_rect(r, lp as i16 as i32, (lp >> 16) as i16 as i32);
        self.buttons()
            .into_iter()
            .chain((0..self.images.len()).map(|i| (Button::Remove(i), self.thumbnail(i).1)))
            .find_map(|(b, r)| (self.enabled(b) && inside(r)).then_some(b))
    }

    fn changed(&mut self) {
        if let Some(job) = self.pending.as_mut() {
            job.changed = true;
        }
        self.notice = None;
    }

    fn read(&self) -> Result<Task, String> {
        let [title, source, picker, notes] = self.edits;
        Ok(Task {
            title: get_window_text(title),
            source: get_window_text(source),
            due: due::read(picker)?,
            notes: get_window_text(notes).replace("\r\n", "\n"),
            ..self.task.clone()
        })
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
        let area = rc(0, -chrome::HEIGHT, WIDTH, HEIGHT - chrome::HEIGHT);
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
        fill_rect(dc, area, BG_SURFACE);
        let title = if self.task.id == 0 {
            "新建待办"
        } else {
            "编辑待办"
        };
        self.caption.draw(dc, area.right, f, title, None);
        draw_line(
            dc,
            0,
            s(chrome::HEIGHT),
            area.right,
            s(chrome::HEIGHT),
            BORDER_LIGHT,
        );
        for (label, r) in [
            ("标题", rc(18, 5, 200, 35)),
            ("来源 / 交办人", rc(18, 75, 254, 103)),
            ("到期提醒", rc(270, 75, 506, 103)),
            ("状态", rc(18, 154, 65, 186)),
            ("重复", rc(270, 154, 317, 186)),
            ("备注与原文", rc(18, 195, 98, 224)),
        ] {
            text(label, r, f.body_bold, TEXT_PRIMARY, DT_LEFT);
        }
        text(
            "勾选启用 · 24 小时制",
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
        let scope = if self.images.is_empty() {
            "整理时发送备注，留空发标题".to_owned()
        } else {
            format!("已附 {} 张图 · 随备注或标题发送", self.images.len())
        };
        text(
            &scope,
            rc(110, 195, 316, 224),
            f.caption,
            TEXT_SECONDARY,
            DT_LEFT,
        );
        for (i, image) in self.images.iter().enumerate() {
            let (r, remove) = self.thumbnail(i);
            let hot = self.hover == Some(Button::Remove(i));
            let (bg, ink) = if hot {
                (BG_DANGER, TEXT_DANGER)
            } else {
                (BG_WINDOW, TEXT_SECONDARY)
            };
            fill_round_rect(dc, r, s(6), bg, Some(BORDER_LIGHT));
            let ratio = (s(48) as f64 / image.width as f64).min(s(37) as f64 / image.height as f64);
            let w = ((image.width as f64 * ratio).round() as i32).max(1);
            let h = ((image.height as f64 * ratio).round() as i32).max(1);
            image.paint(
                dc,
                r.left + (remove.left - r.left - w) / 2,
                r.top + (r.bottom - r.top - h) / 2,
                w,
                h,
            );
            text("×", remove, f.body, ink, DT_CENTER);
        }
        let footer = rc(0, 404, WIDTH, 466);
        fill_rect(dc, footer, BG_WINDOW);
        draw_line(dc, 0, footer.top, area.right, footer.top, BORDER_LIGHT);
        for (b, r) in self.buttons() {
            let hovered = self.hover == Some(b);
            let label = match b {
                Button::Status | Button::Repeat => {
                    let (opts, i) = self.choices(b);
                    config_window::draw_select(dc, r, opts[i].label, hovered, self.dpi, f);
                    continue;
                }
                Button::Paste => "粘贴",
                Button::Remove(_) => unreachable!(),
                Button::Ai if !self.images.is_empty() => "AI 整理图文",
                Button::Ai => "AI 整理",
                Button::Save => "保存",
                Button::Cancel => "取消",
            };
            let primary = b == Button::Save;
            let (bg, fg) = if primary {
                (if hovered { ACCENT_HOVER } else { ACCENT }, ACCENT_TEXT)
            } else if !self.enabled(b) {
                (BG_WINDOW, TEXT_MUTED)
            } else if b == Button::Ai {
                (
                    if hovered {
                        rgb(214, 245, 233)
                    } else {
                        rgb(237, 250, 245)
                    },
                    chrome::GREEN,
                )
            } else if hovered {
                (BG_SELECTED, TEXT_PRIMARY)
            } else {
                (BG_SURFACE, TEXT_PRIMARY)
            };
            let edge = if b == Button::Ai && self.enabled(b) {
                rgb(167, 224, 202)
            } else {
                BORDER_STRONG
            };
            fill_round_rect(dc, r, s(7), bg, (!primary).then_some(edge));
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
        } else if !self.images.is_empty() {
            (
                "整理前请核对图片中的敏感信息。点 × 可移除，原图不随待办保存。",
                TEXT_SECONDARY,
            )
        } else {
            (
                "Ctrl+V 粘贴文字、截图或多张图片，最多 6 张。图片不随待办保存。",
                TEXT_SECONDARY,
            )
        };
        text(msg, rc(18, 366, 506, 402), f.caption, color, DT_LEFT);
        text(
            "Ctrl+Enter 保存    Esc 取消",
            rc(18, 417, 300, 453),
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

// 程序回填会同步发送变更通知。只在释放窗口借用后更新真正改变的控件。
fn fill(task: Task) -> Result<(), String> {
    let Some([title, source, picker, notes_edit]) = panel(|p| p.edits) else {
        return Ok(());
    };
    due::fill(picker, &task.due)?;
    let notes = task.notes.replace("\r\n", "\n").replace('\n', "\r\n");
    for (edit, value) in [
        (title, &task.title),
        (source, &task.source),
        (notes_edit, &notes),
    ] {
        if get_window_text(edit) != *value {
            set_window_text(edit, value);
        }
    }
    update(|p| p.task = task);
    Ok(())
}

fn save() -> Result<(), String> {
    let Some(mut task) = panel(Editor::read).transpose()? else {
        return Ok(());
    };
    task.title = task.title.trim().into();
    if task.title.is_empty() {
        return Err("请输入待办标题".into());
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

fn import(mut input: Input) -> Result<(), String> {
    intake::validate(&input)?;
    let Some((task, mut images, notes)) = panel(|p| (p.read(), p.images.clone(), p.edits[3]))
    else {
        return Ok(());
    };
    let added = !input.images.is_empty();
    if added {
        // 先校验整批，任何一张超限都不改变之前已确认的图片和原文。
        images.append(&mut input.images);
        input.images = images;
        input.validate_images()?;
    }
    if !input.text.is_empty() {
        let mut task = task?;
        import_text(&mut task, &input.text)?;
        fill(task)?;
    }
    update(|p| {
        p.notice = None;
        if added {
            p.images = input.images;
        }
    });
    if added {
        arrange();
        if panel(|p| unsafe { GetForegroundWindow() == p.hwnd }) == Some(true) {
            unsafe {
                SetFocus(notes);
                SendMessageW(
                    notes,
                    EM_SETSEL,
                    get_window_text(notes).encode_utf16().count(),
                    -1,
                );
            }
        }
    }
    Ok(())
}

fn request_input(p: &Editor) -> Input {
    let notes = get_window_text(p.edits[3]).replace("\r\n", "\n");
    let text = if notes.trim().is_empty() {
        get_window_text(p.edits[0])
    } else {
        notes
    };
    Input {
        text,
        images: p.images.clone(),
    }
}

fn organize() -> Result<(), String> {
    let Some(input) = panel(request_input) else {
        return Ok(());
    };
    if input.images.is_empty() && input.text.trim().is_empty() {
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
        Reply::Draft(mut draft) => {
            let Some(old) = panel(Editor::read).transpose()? else {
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
            fill(draft)?;
            // 成功后释放像素，避免下一次纯文字整理又发送旧截图。
            update(|p| p.images.clear());
            arrange();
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

fn paste(sequence: u32) -> Result<(), String> {
    if panel(|p| p.pending.is_some()) == Some(true) {
        return Err("正在处理上一条内容，请稍后再粘贴。".into());
    }
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("todo-paste".into())
        .spawn(move || {
            let _ = tx.send(intake::clipboard_at(sequence));
        })
        .map_err(|_| "无法读取剪贴板")?;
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
        Button::Paste => paste(unsafe { GetClipboardSequenceNumber() }),
        Button::Remove(i) => {
            update(|p| {
                if i < p.images.len() {
                    p.images.remove(i);
                    p.hover = None;
                    p.changed();
                }
            });
            arrange();
            Ok(())
        }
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
    // 日历弹出时让系统处理方向键、回车和 Esc，避免连同草稿一起关闭。
    if field == Some(2) && due::calendar_open(edits[2]) {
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
        VK_A if ctrl && matches!(field, Some(0 | 1 | 3)) => unsafe {
            SendMessageW(msg.hwnd, EM_SETSEL, 0, -1);
        },
        VK_V if ctrl => {
            // 截图常同时带有来源文字。只导入图像，纯文本编辑保留系统的插入和撤销。
            if !clipboard::may_have_image()
                && clipboard::has_text()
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

pub(super) fn suspended() -> bool {
    panel(|p| unsafe { IsWindowVisible(p.hwnd) == 0 }).unwrap_or(false)
}

pub(super) fn editing(id: u64) -> bool {
    panel(|p| p.task.id == id).unwrap_or(false)
}

fn watch(hwnd: HWND) {
    popup::watch_with_dismiss(hwnd, window::hwnd(), DISMISS);
}

fn resume(hwnd: HWND) {
    super::cancel_clipboard();
    watch(hwnd);
    super::activate(hwnd);
    window::draft_changed();
}

pub(super) fn resume_and_paste(sequence: u32) {
    if let Some(hwnd) = panel(|p| p.hwnd) {
        resume(hwnd);
        if let Err(err) = paste(sequence) {
            notify(err, true);
        }
    }
}

fn dismiss(hwnd: HWND) {
    if unsafe { IsIconic(hwnd) != 0 || IsWindowEnabled(hwnd) == 0 } {
        return;
    }
    let Some((current, keep)) = panel(|p| {
        let keep =
            p.pending.is_some() || !p.images.is_empty() || p.read().as_ref() != Ok(&p.original);
        (p.hwnd, keep)
    }) else {
        return;
    };
    if current != hwnd {
        return;
    }
    if keep {
        popup::unwatch(hwnd);
        select::dismiss_for(hwnd);
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        window::draft_changed();
    } else {
        close();
    }
}

pub(super) fn close() {
    if let Some(p) = EDITOR.take() {
        popup::unwatch(p.hwnd);
        unsafe {
            KillTimer(p.hwnd, TIMER);
            DestroyWindow(p.hwnd);
        }
        window::draft_changed();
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
        let pad = if i == 2 { s(6) } else { s(10) };
        let height = match i {
            2 => s(26),
            3 => r.bottom - r.top - s(16),
            _ => s(22),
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
    (scale(WIDTH, dpi), scale(HEIGHT, dpi))
}

pub(super) fn show(task: Task, input: Option<Input>) -> Result<(), String> {
    let (hwnd, title) =
        if let Some((hwnd, id, busy)) = panel(|p| (p.hwnd, p.task.id, p.pending.is_some())) {
            if (task.id != 0 && task.id != id) || (input.is_some() && busy) {
                resume(hwnd);
                notify("已有待办正在编辑，请先完成当前草稿。", true);
                return Ok(());
            }
            (hwnd, ptr::null_mut())
        } else {
            create(task)?
        };
    resume(hwnd);
    if !title.is_null() {
        unsafe { SetFocus(title) };
    }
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
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        position_on_cursor_monitor(hwnd, w, h, 0.2);
        apply_dwm_rounded_corners(hwnd);
        let mut edits = [ptr::null_mut(); 4];
        let placeholders = [
            "要做什么？",
            "姓名、团队或消息来源",
            "",
            "粘贴原文，或为截图补充说明",
        ];
        for (i, edit) in edits.iter_mut().enumerate() {
            if i == 2 {
                match due::create(hwnd) {
                    Ok(picker) => *edit = picker,
                    Err(err) => {
                        DestroyWindow(hwnd);
                        return Err(err);
                    }
                }
                continue;
            }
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
            caption: chrome::Caption::attach(hwnd, dpi),
            original: if task.id == 0 {
                Task::default()
            } else {
                task.clone()
            },
            task: Task::default(),
            images: Vec::new(),
            pending: None,
            notice: None,
            hover: None,
            pressed: None,
        }));
        if let Err(err) = fill(task) {
            close();
            return Err(err);
        }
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
    if let Some(result) = chrome::message(hwnd, msg, wp, lp) {
        return result;
    }
    unsafe {
        match msg {
            WM_CLOSE => close(),
            DISMISS => dismiss(hwnd),
            WM_SIZE if wp == SIZE_MINIMIZED as usize => popup::unwatch(hwnd),
            WM_SIZE if wp == SIZE_RESTORED as usize && GetForegroundWindow() == hwnd => watch(hwnd),
            WM_SYSCOMMAND if wp as u32 & 0xfff0 == SC_MINIMIZE => {
                popup::unwatch(hwnd);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_ACTIVATE => {
                if wp as u16 as u32 == WA_INACTIVE {
                    popup::deactivated(hwnd, lp);
                } else if IsIconic(hwnd) == 0 {
                    watch(hwnd);
                }
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            WM_ERASEBKGND => return 1,
            WM_CTLCOLOREDIT => {
                SetTextColor(wp as HDC, TEXT_PRIMARY);
                SetBkColor(wp as HDC, BG_SURFACE);
                return GetStockObject(WHITE_BRUSH) as isize;
            }
            WM_NOTIFY if lp != 0 => {
                let header = &*(lp as *const NMHDR);
                if panel(|p| p.edits[2]) == Some(header.hwndFrom) {
                    match header.code {
                        DTN_DATETIMECHANGE => update(Editor::changed),
                        NM_SETFOCUS | NM_KILLFOCUS => {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                        _ => {}
                    }
                }
            }
            WM_COMMAND => match (wp >> 16) as u32 {
                EN_CHANGE => update(Editor::changed),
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
                let caption = chrome::Caption::attach(hwnd, dpi);
                let old = EDITOR.with_borrow_mut(|slot| {
                    let p = slot.as_mut()?;
                    p.dpi = dpi;
                    p.caption = caption;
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
    fn fixed_reminder_is_optional_and_manual_changes_protect_the_draft() {
        let (hwnd, _) = create(Task::default()).unwrap();
        let picker = panel(|p| p.edits[2]).unwrap();
        assert_eq!(due::read(picker).unwrap(), "");
        assert!(!due::calendar_open(picker));
        let preview = get_window_text(picker);
        assert!(store::parse_time(&preview).is_ok());
        assert!(due::fill(picker, "明天3点").is_err());
        assert_eq!(due::read(picker).unwrap(), "");

        let (tx, rx) = mpsc::channel();
        wait_for(rx, Reply::Draft, "测试").unwrap();
        tx.send(Ok(Task {
            title: "确认时间".into(),
            due: "2028-02-29 03:05".into(),
            ..Task::default()
        }))
        .unwrap();
        poll(hwnd).unwrap();
        assert_eq!(get_window_text(picker), "2028-02-29 03:05");
        assert_eq!(due::read(picker).unwrap(), "2028-02-29 03:05");

        let (tx, rx) = mpsc::channel();
        wait_for(rx, Reply::Draft, "测试").unwrap();
        // 在真实日期控件上切换复选框，验证原生变更通知也能阻止迟到的 AI 回填。
        let toggle = || unsafe {
            SendMessageW(picker, WM_KEYDOWN, VK_SPACE as usize, 1);
            SendMessageW(picker, WM_CHAR, VK_SPACE as usize, 1);
            SendMessageW(picker, WM_KEYUP, VK_SPACE as usize, 1);
        };
        toggle();
        assert_eq!(due::read(picker).unwrap(), "");
        tx.send(Ok(Task::default())).unwrap();
        assert!(poll(hwnd).is_err());
        assert_eq!(panel(Editor::read).unwrap().unwrap().title, "确认时间");
        toggle();
        assert_eq!(due::read(picker).unwrap(), "2028-02-29 03:05");
        close();
    }

    #[test]
    fn editor_keeps_images_with_text_and_only_removes_the_clicked_one() {
        let (hwnd, _) = create(Task::default()).unwrap();
        let image = |n| {
            Input::image(Image {
                width: 1,
                height: 1,
                pixels: vec![n, 0, 0, 255],
            })
        };
        import(image(1)).unwrap();
        import(Input::text("周五前确认".into())).unwrap();
        import(image(2)).unwrap();
        let notes = panel(|p| p.edits[3]).unwrap();
        set_window_text(notes, "只核对这次交期");
        let request = panel(request_input).unwrap();
        assert_eq!(request.text, "只核对这次交期");
        assert_eq!(request.images.len(), 2);
        assert_eq!(request.images[0].pixels[0], 1);
        let remove = panel(|p| {
            let (thumb, remove) = p.thumbnail(0);
            let point = |x: i32| ((thumb.top + 8) << 16 | x) as LPARAM;
            assert!(p.hit(point(thumb.left + 5)).is_none());
            p.hit(point(remove.left + 3)).unwrap()
        })
        .unwrap();
        assert!(matches!(remove, Button::Remove(0)));
        invoke(remove);
        let pending = panel(request_input).unwrap();
        assert_eq!(pending.images.len(), 1);
        assert!(Arc::ptr_eq(&pending.images[0], &request.images[1]));
        let batch = Input {
            images: vec![request.images[0].clone(); Input::MAX_IMAGES],
            ..Default::default()
        };
        assert!(import(batch).is_err());
        assert_eq!(panel(request_input).unwrap().images.len(), 1);
        unsafe { SendMessageW(hwnd, DISMISS, 0, 0) };
        assert!(suspended());
        assert_eq!(panel(request_input).unwrap().text, pending.text);
        assert_eq!(panel(request_input).unwrap().images[0].pixels[0], 2);
        unsafe { SendMessageW(hwnd, WM_CLOSE, 0, 0) };
        assert!(!active());
    }

    #[test]
    fn outside_click_closes_clean_editor_and_failed_analysis_keeps_attachments() {
        let (hwnd, _) = create(Task::default()).unwrap();
        dismiss(hwnd);
        assert!(!active());
        let (hwnd, _) = create(Task::default()).unwrap();
        let input = Input::image(Image {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        });
        let image = Arc::downgrade(&input.images[0]);
        import(input).unwrap();
        let reply = |result| {
            let (tx, rx) = mpsc::channel();
            wait_for(rx, Reply::Draft, "测试").unwrap();
            tx.send(result).unwrap();
            poll(hwnd)
        };
        assert!(reply(Err("图片模型不可用".to_owned())).is_err());
        assert!(image.upgrade().is_some());
        reply(Ok(Task {
            title: "核对截图".into(),
            ..Default::default()
        }))
        .unwrap();
        assert!(image.upgrade().is_none());
        assert_eq!(panel(request_input).unwrap().text, "核对截图");
        close();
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
        assert_eq!(panel(Editor::read).unwrap().unwrap(), task);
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
        assert_eq!(panel(Editor::read).unwrap().unwrap(), task);
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        close();
        assert!(!active());
    }
}
