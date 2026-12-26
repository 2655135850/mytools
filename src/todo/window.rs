//! 按需创建待办列表。保留标题和两行摘要所需的数据，不在窗口内复制整份备注。
use super::{
    editor, intake,
    store::{self, Filter, Repeat, Status, Task},
    with_store,
};
use crate::app::{
    self, AppAction,
    theme::*,
    ui::{
        apply_dwm_rounded_corners, get_window_text, module_handle, position_on_cursor_monitor,
        set_edit_placeholder, set_window_text, show_info_message, to_wide, window_dpi,
    },
};
use std::{cell::RefCell, mem, ptr};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        UI::{
            Controls::{EM_LIMITTEXT, EM_SETSEL},
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const FILTERS: [(Filter, &str); 5] = [
    (Filter::All, "全部"),
    (Filter::Today, "今天"),
    (Filter::Overdue, "逾期"),
    (Filter::Waiting, "待回复"),
    (Filter::Done, "已完成"),
];
const GREEN: u32 = rgb(5, 129, 93);
const AMBER: u32 = rgb(172, 91, 8);
const LEFT: u32 = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
const CENTER: u32 = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
const RIGHT: u32 = DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
const CLOCK: usize = 1;
const SEARCH: usize = 2;
const MIN_WIDTH: i32 = 552;
const MIN_HEIGHT: i32 = 378;

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

struct Layout {
    width: i32,
    height: i32,
    dpi: u32,
    top: i32,
    bottom: i32,
    row_height: i32,
}

impl Layout {
    fn new(width: i32, height: i32, dpi: u32) -> Self {
        Self {
            width,
            height,
            dpi,
            top: scale(104, dpi),
            bottom: height - scale(38, dpi),
            row_height: scale(64, dpi),
        }
    }
    fn s(&self, n: i32) -> i32 {
        scale(n, self.dpi)
    }
    fn search(&self) -> RECT {
        rect(self.s(18), self.s(14), self.width - self.s(242), self.s(50))
    }
    fn buttons(&self) -> [(Command, &'static str, RECT); 3] {
        let right = |l, r| {
            rect(
                self.width - self.s(l),
                self.s(14),
                self.width - self.s(r),
                self.s(50),
            )
        };
        [
            (Command::Paste, "粘贴导入", right(232, 148)),
            (Command::New, "＋ 新建", right(140, 60)),
            (Command::Settings, "设置", right(54, 12)),
        ]
    }
    fn tab(&self, index: usize) -> RECT {
        let left = self.s(14 + index as i32 * 76);
        rect(left, self.s(60), left + self.s(72), self.top)
    }
    fn page(&self) -> usize {
        ((self.bottom - self.top) / self.row_height).max(1) as usize
    }
    fn row(&self, n: usize) -> RECT {
        let y = self.top + n as i32 * self.row_height;
        rect(0, y, self.width, y + self.row_height)
    }
    fn hit(&self, first: usize, rows: &[Row], x: i32, y: i32, menu: bool) -> Option<Command> {
        for (action, _, r) in self.buttons() {
            if pt_in_rect(r, x, y) {
                return (!menu).then_some(action);
            }
        }
        for (i, (filter, _)) in FILTERS.iter().enumerate() {
            if pt_in_rect(self.tab(i), x, y) {
                return (!menu).then_some(Command::Filter(*filter));
            }
        }
        if y < self.top || y >= self.bottom {
            return None;
        }
        let visible = ((y - self.top) / self.row_height) as usize;
        if visible >= self.page() {
            return None;
        }
        let row = rows.get(first + visible)?;
        let id = row.id;
        Some(if menu || x >= self.width - self.s(48) {
            Command::Menu(id)
        } else if x < self.s(48) {
            Command::Complete(id)
        } else {
            Command::Edit(id)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    New,
    Paste,
    Settings,
    Filter(Filter),
    Edit(u64),
    Complete(u64),
    Waiting(u64),
    Source(u64),
    Menu(u64),
    Delete(u64),
}

struct Row {
    id: u64,
    title: String,
    detail: String,
    when: String,
    status: Status,
    overdue: bool,
}

impl Row {
    fn new(task: &Task, now: &str) -> Self {
        let mut details = Vec::new();
        if !task.source.is_empty() {
            details.push(format!(
                "来源  {}",
                task.source.chars().take(60).collect::<String>()
            ));
        }
        if let Some(note) = task
            .notes
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && *line != task.title)
        {
            details.push(note.chars().take(100).collect());
        }
        let mut when = if !task.due.is_empty() && task.due.get(..10) == now.get(..10) {
            format!("今天 {}", &task.due[11..])
        } else {
            task.due.clone()
        };
        let repeat = match task.repeat {
            Repeat::None => "",
            Repeat::Daily => "每天",
            Repeat::Weekly => "每周",
            Repeat::Monthly => "每月",
        };
        if !repeat.is_empty() {
            when = format!("{repeat} · {when}")
        }
        Self {
            id: task.id,
            title: task.title.clone(),
            detail: details.join("   ·   "),
            when,
            status: task.status,
            overdue: task.overdue(now),
        }
    }
}

struct Panel {
    hwnd: HWND,
    edit: HWND,
    dpi: u32,
    fonts: FontSet,
    filter: Filter,
    query: String,
    rows: Vec<Row>,
    first: usize,
    selected: usize,
    minimized: bool,
    resume_id: Option<u64>,
    minute: String,
    dirty: bool,
}

thread_local! {static PANEL: RefCell<Option<Panel>> = const {RefCell::new(None)};}
fn panel<T>(f: impl FnOnce(&mut Panel) -> T) -> Option<T> {
    PANEL.with(|slot| slot.try_borrow_mut().ok()?.as_mut().map(f))
}

pub(super) fn needs_store() -> bool {
    PANEL.with(|slot| {
        slot.try_borrow()
            .map_or(true, |p| p.as_ref().is_some_and(|p| !p.minimized))
    })
}

pub(super) fn clock_changed() {
    if let Some(hwnd) = panel(|p| (!p.minimized).then_some(p.hwnd)).flatten() {
        unsafe { SetTimer(hwnd, CLOCK, 100, None) };
    }
}

impl Panel {
    fn layout(&self) -> Layout {
        let mut rc = rect(0, 0, 0, 0);
        unsafe { GetClientRect(self.hwnd, &mut rc) };
        Layout::new(rc.right, rc.bottom, self.dpi)
    }
    fn redraw(&self) {
        unsafe { InvalidateRect(self.hwnd, ptr::null(), 0) };
    }
    fn selected_id(&self) -> Option<u64> {
        self.resume_id
            .or_else(|| self.rows.get(self.selected).map(|item| item.id))
    }
    fn navigate(&mut self, step: isize) {
        let page = self.layout().page();
        self.selected = self
            .selected
            .saturating_add_signed(step)
            .min(self.rows.len().saturating_sub(1));
        self.first = self
            .first
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(page))
            .min(self.rows.len().saturating_sub(page));
        self.redraw();
    }
    fn reload(&mut self, id: Option<u64>) -> Result<(), String> {
        if self.minimized {
            self.resume_id = id;
            return Ok(());
        }
        let query = get_window_text(self.edit);
        let now = store::now();
        if self.query != query {
            self.first = 0;
            self.selected = 0;
        }
        // 从右键菜单带入的 @来源 作为整段匹配，保留客户名或团队名中的空格。
        let source = query
            .trim()
            .strip_prefix('@')
            .filter(|name| !name.is_empty());
        self.rows = with_store(|store| {
            Ok(store
                .list(
                    self.filter,
                    if source.is_some() { "" } else { &query },
                    &now,
                )
                .into_iter()
                .filter(|task| source.is_none_or(|s| task.source.trim().eq_ignore_ascii_case(s)))
                .map(|task| Row::new(task, &now))
                .collect())
        })?;
        self.query = query;
        self.minute = now;
        self.dirty = false;
        if let Some(i) = id.and_then(|id| self.rows.iter().position(|r| r.id == id)) {
            self.selected = i;
        }
        self.navigate(0);
        Ok(())
    }
    fn paint(&self, target: HDC) {
        let m = self.layout();
        let s = |n| m.s(n);
        let (w, h) = (m.width, m.height);
        let Some(buf) = DoubleBuffer::new(target, w, h) else {
            return;
        };
        let dc = buf.hdc;
        let f = &self.fonts;
        let text = |label: &str, r, font, color, flags| draw_text(dc, label, r, font, color, flags);
        fill_rect(dc, rect(0, 0, w, h), BG_SURFACE);
        let search = m.search();
        fill_round_rect(dc, search, s(8), BG_SURFACE, Some(BORDER_STRONG));
        draw_circle(dc, s(36), s(31), s(6), TEXT_SECONDARY);
        draw_circle(dc, s(36), s(31), s(5), BG_SURFACE);
        draw_line(dc, s(40), s(35), s(44), s(39), TEXT_SECONDARY);
        for (command, label, r) in m.buttons() {
            let color = match command {
                Command::New => {
                    fill_round_rect(dc, r, s(8), ACCENT, None);
                    ACCENT_TEXT
                }
                Command::Paste => {
                    fill_round_rect(dc, r, s(8), BG_WINDOW, Some(BORDER_LIGHT));
                    TEXT_PRIMARY
                }
                _ => TEXT_SECONDARY,
            };
            text(label, r, f.body, color, CENTER);
        }
        draw_line(dc, 0, m.top - 1, w, m.top - 1, BORDER_LIGHT);
        for (index, (kind, label)) in FILTERS.iter().enumerate() {
            let r = m.tab(index);
            let active = self.filter == *kind;
            let (font, color) = if active {
                (f.body_bold, TEXT_PRIMARY)
            } else {
                (f.body, TEXT_SECONDARY)
            };
            text(label, r, font, color, CENTER);
            if active {
                fill_rect(
                    dc,
                    rect(r.left + s(12), r.bottom - s(3), r.right - s(12), r.bottom),
                    GREEN,
                );
            }
        }
        text(
            &format!("{} 项", self.rows.len()),
            rect(w - s(128), s(60), w - s(20), m.top),
            f.caption,
            TEXT_SECONDARY,
            RIGHT,
        );
        if self.rows.is_empty() {
            let mid = (m.top + m.bottom) / 2;
            let (headline, detail) = if !self.query.is_empty() {
                ("没有匹配的待办", "试试标题、来源或备注里的其他词")
            } else if self.filter != Filter::All {
                ("这里还没有待办", "切换到「全部」查看其他事项")
            } else {
                ("记下第一件事", "点击「新建」，或按 Ctrl+V 粘贴消息和截图")
            };
            fill_round_rect(
                dc,
                rect(w / 2 - s(20), mid - s(56), w / 2 + s(20), mid - s(16)),
                s(12),
                rgb(227, 247, 238),
                None,
            );
            check(dc, w / 2, mid - s(36), m.dpi, GREEN);
            text(
                headline,
                rect(0, mid - s(4), w, mid + s(22)),
                f.title,
                TEXT_PRIMARY,
                CENTER,
            );
            text(
                detail,
                rect(0, mid + s(25), w, mid + s(51)),
                f.body,
                TEXT_SECONDARY,
                CENTER,
            );
        }
        for (n, item) in self.rows.iter().skip(self.first).take(m.page()).enumerate() {
            let r = m.row(n);
            let y = r.top;
            let cy = (r.top + r.bottom) / 2;
            let done = item.status == Status::Done;
            if self.first + n == self.selected {
                fill_rect(dc, r, rgb(241, 249, 246));
                fill_rect(dc, rect(0, y, s(3), r.bottom), GREEN);
            }
            let box_rc = rect(s(18), cy - s(9), s(36), cy + s(9));
            if done {
                fill_round_rect(dc, box_rc, s(6), GREEN, None);
                check(dc, s(27), cy, self.dpi, ACCENT_TEXT);
            } else {
                fill_round_rect(dc, box_rc, s(6), BG_SURFACE, Some(BORDER_STRONG));
            }
            let (state, color, shade) = match item.status {
                Status::Done => ("已完成", GREEN, rgb(223, 245, 234)),
                Status::Waiting => ("待回复", AMBER, rgb(255, 243, 218)),
                _ if item.overdue => ("已逾期", TEXT_DANGER, BG_DANGER),
                _ => ("待办", TEXT_SECONDARY, BG_BADGE),
            };
            let heading = if item.detail.is_empty() && item.when.is_empty() {
                cy
            } else {
                y + s(21)
            };
            let tag = rect(w - s(111), heading - s(11), w - s(51), heading + s(11));
            fill_round_rect(dc, tag, s(6), shade, None);
            text(state, tag, f.caption, color, CENTER);
            let title_r = rect(s(50), tag.top, tag.left - s(8), tag.bottom);
            text(
                &item.title,
                title_r,
                f.body_bold,
                if done { TEXT_SECONDARY } else { TEXT_PRIMARY },
                LEFT,
            );
            let date_width = if item.when.is_empty() {
                0
            } else {
                measure_text_width(dc, &item.when, f.caption) + s(12)
            };
            text(
                &item.detail,
                rect(s(50), y + s(34), tag.right - date_width, y + s(55)),
                f.caption,
                TEXT_SECONDARY,
                LEFT,
            );
            if !item.when.is_empty() {
                text(
                    &item.when,
                    rect(tag.right - date_width, y + s(34), tag.right, y + s(55)),
                    f.caption,
                    if item.overdue {
                        TEXT_DANGER
                    } else {
                        TEXT_SECONDARY
                    },
                    RIGHT,
                );
            }
            text(
                "•••",
                rect(w - s(48), y, w - s(5), r.bottom),
                f.caption,
                TEXT_SECONDARY,
                CENTER,
            );
            draw_line(
                dc,
                s(18),
                r.bottom - 1,
                w - s(18),
                r.bottom - 1,
                BORDER_LIGHT,
            );
        }
        if self.rows.len() > m.page() {
            let track = m.row_height * m.page() as i32;
            let thumb = (track * m.page() as i32 / self.rows.len() as i32).max(s(18));
            let y = m.top
                + ((track - thumb) as usize * self.first / (self.rows.len() - m.page())) as i32;
            fill_round_rect(
                dc,
                rect(w - s(5), y, w - s(1), y + thumb),
                s(3),
                SCROLLBAR_THUMB,
                None,
            );
        }
        fill_rect(dc, rect(0, m.bottom, w, h), BG_WINDOW);
        draw_line(dc, 0, m.bottom, w, m.bottom, BORDER_LIGHT);
        text(
            "↑↓ 选择     Enter 编辑     Ctrl+N 新建     Ctrl+V 导入     右键更多",
            rect(s(18), m.bottom, w - s(16), h),
            f.caption,
            TEXT_SECONDARY,
            LEFT,
        );
        buf.present(target);
    }
}

fn check(dc: HDC, x: i32, y: i32, dpi: u32, color: u32) {
    let s = |n| scale(n, dpi);
    for offset in 0..s(2) {
        draw_line(dc, x - s(5), y + offset, x - s(1), y + s(4) + offset, color);
        draw_line(
            dc,
            x - s(1),
            y + s(4) + offset,
            x + s(6),
            y - s(4) + offset,
            color,
        );
    }
}

pub(super) fn refresh(id: Option<u64>) {
    let result = panel(|p| {
        unsafe { KillTimer(p.hwnd, SEARCH) };
        p.reload(id.or_else(|| p.selected_id()))
    });
    if let Some(Err(err)) = result {
        report(err)
    }
}

// 从通知进入时清空旧筛选，回到按到期时间排序的列表顶部。
pub(super) fn show_all(id: Option<u64>) {
    if let Some(edit) = panel(|p| {
        p.filter = Filter::All;
        p.first = 0;
        p.selected = 0;
        p.edit
    }) {
        if !get_window_text(edit).is_empty() {
            set_window_text(edit, "");
        }
        if let Some(Err(err)) = panel(|p| {
            unsafe { KillTimer(p.hwnd, SEARCH) };
            p.reload(id)
        }) {
            report(err);
        }
    }
}

fn report(err: String) {
    let owner = panel(|p| p.hwnd).unwrap_or(ptr::null_mut());
    show_info_message(owner, "待办管理", &err);
}

fn fetch(id: u64) -> Result<Task, String> {
    with_store(|store| {
        store
            .get(id)
            .cloned()
            .ok_or_else(|| "待办已不存在".to_string())
    })
}

fn menu(hwnd: HWND, task: &Task) -> Option<Command> {
    let id = task.id;
    let complete = if task.status == Status::Done {
        "重新打开"
    } else if task.repeat == Repeat::None {
        "标为完成"
    } else {
        "完成本次并顺延"
    };
    let waiting = if task.status == Status::Waiting {
        "移回待办"
    } else {
        "标为待回复"
    };
    let items = [
        ("编辑待办", Command::Edit(id)),
        (complete, Command::Complete(id)),
        (waiting, Command::Waiting(id)),
        ("只看此来源", Command::Source(id)),
        ("删除…", Command::Delete(id)),
    ];
    unsafe {
        let popup = CreatePopupMenu();
        if popup.is_null() {
            return None;
        }
        for (idx, (label, _)) in items.iter().enumerate() {
            if matches!(items[idx].1, Command::Source(_)) && task.source.trim().is_empty() {
                continue;
            }
            if matches!(items[idx].1, Command::Delete(_)) {
                AppendMenuW(popup, MF_SEPARATOR, 0, ptr::null());
            }
            AppendMenuW(popup, MF_STRING, idx + 1, to_wide(label).as_ptr());
        }
        let mut pt: POINT = mem::zeroed();
        GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(
            popup,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        );
        DestroyMenu(popup);
        items.get((cmd as usize).wrapping_sub(1)).map(|item| item.1)
    }
}

fn execute(command: Command) -> Result<(), String> {
    let Some(hwnd) = panel(|p| p.hwnd) else {
        return Ok(());
    };
    match command {
        Command::New => super::draft(None)?,
        Command::Paste => super::capture(intake::clipboard)?,
        Command::Settings => app::post_action(AppAction::OpenToolConfig("todo".into())),
        Command::Filter(filter) => {
            panel(|p| {
                p.filter = filter;
                p.first = 0;
                p.selected = 0;
                p.reload(None)
            })
            .transpose()?;
        }
        Command::Edit(id) => editor::show(fetch(id)?, None)?,
        Command::Source(id) => {
            let task = fetch(id)?;
            if let Some(edit) = panel(|p| p.edit) {
                set_window_text(edit, &format!("@{}", task.source.trim()));
                refresh(Some(id));
            }
        }
        Command::Menu(id) => {
            if let Some(action) = menu(hwnd, &fetch(id)?) {
                return execute(action);
            }
        }
        Command::Complete(id) | Command::Waiting(id) | Command::Delete(id) => {
            if editor::active() {
                return Err("请先保存或取消正在编辑的待办".into());
            }
            let mut task = fetch(id)?;
            if matches!(command, Command::Delete(_)) {
                let question = to_wide(&format!("确定删除「{}」？此操作无法撤销。", task.title));
                if unsafe {
                    MessageBoxW(
                        hwnd,
                        question.as_ptr(),
                        w!("删除待办"),
                        MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                    )
                } == IDYES
                {
                    with_store(|store| store.delete(id))?;
                    super::schedule();
                    refresh(None);
                }
            } else {
                let next = if matches!(command, Command::Complete(_)) {
                    Status::Done
                } else {
                    Status::Waiting
                };
                task.status = if task.status == next {
                    Status::Open
                } else {
                    next
                };
                super::save(task)?;
            }
        }
    }
    Ok(())
}

fn run(cmd: Command) {
    if let Err(err) = execute(cmd) {
        report(err);
    }
}

fn click(lp: LPARAM, right: bool) {
    let (x, y) = ((lp as u16 as i16) as i32, ((lp >> 16) as u16 as i16) as i32);
    let cmd = panel(|p| {
        let m = p.layout();
        if p.dirty && y >= m.top {
            return None;
        }
        let cmd = m.hit(p.first, &p.rows, x, y, right)?;
        if let Command::Edit(id) | Command::Complete(id) | Command::Menu(id) = cmd {
            p.selected = p.rows.iter().position(|r| r.id == id)?;
            p.redraw();
        }
        Some(cmd)
    })
    .flatten();
    if let Some(c) = cmd {
        run(c)
    }
}

pub(super) fn handle_key(msg: &MSG) -> bool {
    let Some((hwnd, edit, dirty)) = panel(|p| (p.hwnd, p.edit, p.dirty)) else {
        return false;
    };
    if msg.hwnd != hwnd && msg.hwnd != edit {
        return false;
    }
    let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    let vk = msg.wParam as u16;
    if dirty && matches!(vk, VK_UP | VK_DOWN | VK_RETURN | VK_PRIOR | VK_NEXT) {
        refresh(None);
    }
    let selected = || panel(|p| p.selected_id()).flatten();
    match vk {
        VK_ESCAPE => {
            if get_window_text(edit).is_empty() {
                close()
            } else {
                set_window_text(edit, "");
                refresh(None)
            }
        }
        VK_F | VK_A if ctrl => unsafe {
            SetFocus(edit);
            SendMessageW(edit, EM_SETSEL, 0, -1);
        },
        VK_N if ctrl => run(Command::New),
        VK_V if ctrl => {
            if msg.lParam & (1 << 30) == 0 {
                run(Command::Paste)
            }
        }
        VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
            panel(|p| {
                let step = if matches!(vk, VK_PRIOR | VK_NEXT) {
                    p.layout().page() as isize
                } else {
                    1
                };
                p.navigate(if matches!(vk, VK_UP | VK_PRIOR) {
                    -step
                } else {
                    step
                });
            });
        }
        VK_RETURN => {
            if msg.lParam & (1 << 30) != 0 {
                return true;
            }
            if let Some(id) = selected() {
                run(if ctrl {
                    Command::Complete(id)
                } else {
                    Command::Edit(id)
                });
            } else if !ctrl {
                let title = get_window_text(edit);
                if let Err(err) = editor::show(
                    Task {
                        title,
                        ..Task::default()
                    },
                    None,
                ) {
                    report(err)
                }
            }
        }
        _ => return false,
    }
    true
}

fn arrange() {
    let Some((edit, font, r, pad, eh)) = panel(|p| {
        let m = p.layout();
        p.navigate(0);
        (p.edit, p.fonts.body, m.search(), m.s(32), m.s(22))
    }) else {
        return;
    };
    unsafe {
        SendMessageW(edit, WM_SETFONT, font as usize, 1);
        MoveWindow(
            edit,
            r.left + pad,
            (r.top + r.bottom - eh) / 2,
            (r.right - r.left - pad - 10).max(4),
            eh,
            1,
        );
    }
}

pub(super) fn close() {
    if let Some(p) = PANEL.take() {
        unsafe {
            DestroyWindow(p.hwnd);
        }
    }
}

fn resize(hwnd: HWND, minimized: bool) {
    if minimized {
        unsafe {
            KillTimer(hwnd, SEARCH);
            KillTimer(hwnd, CLOCK);
        }
        panel(|p| {
            p.resume_id = p.selected_id();
            p.minimized = true;
            p.rows = Vec::new();
        });
        super::release_idle_store();
        return;
    }
    if let Some(id) = panel(|p| {
        if !p.minimized {
            return None;
        }
        p.minimized = false;
        Some(p.resume_id.take())
    })
    .flatten()
    {
        refresh(id);
        unsafe { SetTimer(hwnd, CLOCK, store::next_minute_ms(), None) };
    }
    arrange();
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                panel(|p| p.paint(dc));
                EndPaint(hwnd, &ps);
                return 0;
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                SetBkColor(wp as HDC, BG_SURFACE);
                SetTextColor(wp as HDC, TEXT_PRIMARY);
                return GetStockObject(WHITE_BRUSH) as LRESULT;
            }
            WM_COMMAND if (wp >> 16) as u32 == EN_CHANGE => {
                if panel(|p| {
                    p.dirty = true;
                    !p.minimized
                }) == Some(true)
                {
                    SetTimer(hwnd, SEARCH, 90, None);
                }
                return 0;
            }
            WM_TIMER if wp == SEARCH => {
                refresh(None);
                return 0;
            }
            WM_TIMER if wp == CLOCK => {
                if needs_store() {
                    if panel(|p| p.minute != store::now()).unwrap_or(false) {
                        refresh(None)
                    }
                    SetTimer(hwnd, CLOCK, store::next_minute_ms(), None);
                }
                return 0;
            }
            WM_GETMINMAXINFO => {
                let dpi = window_dpi(hwnd);
                let size = &mut (*(lp as *mut MINMAXINFO)).ptMinTrackSize;
                size.x = scale(MIN_WIDTH, dpi);
                size.y = scale(MIN_HEIGHT, dpi);
                return 0;
            }
            WM_SIZE => {
                resize(hwnd, wp == SIZE_MINIMIZED as usize);
                return 0;
            }
            WM_DPICHANGED => {
                let dpi = wp as u16 as u32;
                panel(|p| {
                    p.dpi = dpi;
                    p.fonts = FontSet::new(dpi);
                });
                let r = *(lp as *const RECT);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                arrange();
                return 0;
            }
            WM_SETFOCUS => {
                if let Some(edit) = panel(|p| p.edit) {
                    SetFocus(edit);
                }
                return 0;
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                click(lp, msg == WM_RBUTTONUP);
                return 0;
            }
            WM_MOUSEWHEEL => {
                let delta = (wp >> 16) as i16;
                panel(|p| {
                    let page = p.layout().page();
                    let movement = -3 * delta.signum() as isize;
                    p.first = p
                        .first
                        .saturating_add_signed(movement)
                        .min(p.rows.len().saturating_sub(page));
                    p.selected = p.selected.clamp(p.first, p.first + page - 1);
                    p.redraw();
                });
                return 0;
            }
            WM_CLOSE => {
                close();
                return 0;
            }
            WM_DESTROY => {
                KillTimer(hwnd, SEARCH);
                KillTimer(hwnd, CLOCK);
                PANEL.with_borrow_mut(|slot| {
                    if slot.as_ref().is_some_and(|p| p.hwnd == hwnd) {
                        *slot = None;
                    }
                });
                super::release_idle_store();
                return 0;
            }
            _ => (),
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn create() -> Result<(), String> {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("MyToolsTodoList"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt: POINT = mem::zeroed();
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            0,
            class.lpszClassName,
            w!("待办管理 · mytools"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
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
            return Err("无法创建待办列表".into());
        }
        let dpi = window_dpi(hwnd);
        let mut width = scale(708, dpi);
        let mut height = scale(572, dpi);
        let mut monitor: MONITORINFO = mem::zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut monitor) != 0 {
            width = width.min(monitor.rcWork.right - monitor.rcWork.left);
            height = height.min(monitor.rcWork.bottom - monitor.rcWork.top);
        }
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        position_on_cursor_monitor(hwnd, width, height, 0.22);
        apply_dwm_rounded_corners(hwnd);
        let edit = CreateWindowExW(
            0,
            w!("EDIT"),
            ptr::null(),
            WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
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
            return Err("无法创建待办搜索框".into());
        }
        SendMessageW(edit, EM_LIMITTEXT, store::SOURCE_LIMIT + 1, 0);
        set_edit_placeholder(edit, "搜索标题、来源或备注");
        PANEL.replace(Some(Panel {
            hwnd,
            edit,
            dpi,
            fonts: FontSet::new(dpi),
            filter: Filter::All,
            query: String::new(),
            rows: vec![],
            first: 0,
            selected: 0,
            minimized: false,
            resume_id: None,
            minute: String::new(),
            dirty: false,
        }));
        arrange();
        SetTimer(hwnd, CLOCK, store::next_minute_ms(), None);
    }
    Ok(())
}

pub(super) fn show() -> Result<(), String> {
    if panel(|_| ()).is_none() {
        create()?
    }
    refresh(None);
    if let Some((hwnd, edit)) = panel(|p| (p.hwnd, p.edit)) {
        super::activate(hwnd);
        unsafe {
            SetFocus(edit);
            SendMessageW(edit, EM_SETSEL, 0, -1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    #[test]
    fn scaled_header_tabs_and_row_controls_do_not_overlap() {
        let rows = [Row::new(
            &Task {
                id: 11,
                ..Default::default()
            },
            "2026-12-26 10:00",
        )];
        for dpi in [96, 120, 144, 192] {
            let m = Layout::new(scale(MIN_WIDTH - 20, dpi), scale(MIN_HEIGHT - 40, dpi), dpi);
            let mut edge = m.search().right;
            for (cmd, _, rect) in m.buttons() {
                assert!(rect.left > edge && rect.bottom < m.tab(0).top);
                assert_eq!(
                    m.hit(0, &rows, rect.left + 1, rect.top + 1, false),
                    Some(cmd)
                );
                edge = rect.right;
            }
            for (idx, (filter, _)) in FILTERS.iter().enumerate() {
                let tab = m.tab(idx);
                assert_eq!(
                    m.hit(0, &rows, tab.left + 2, tab.top + 2, false),
                    Some(Command::Filter(*filter))
                );
            }
            assert!(m.tab(4).right < m.width - m.s(128));
            let y = m.top + m.row_height / 2;
            assert_eq!(
                m.hit(0, &rows, m.s(25), y, false),
                Some(Command::Complete(11))
            );
            assert_eq!(m.hit(0, &rows, m.s(120), y, false), Some(Command::Edit(11)));
            assert_eq!(
                m.hit(0, &rows, m.width - m.s(25), y, false),
                Some(Command::Menu(11))
            );
            assert_eq!(m.hit(0, &rows, m.s(120), m.bottom, false), None);
        }
    }

    #[test]
    fn reminders_retry_with_current_privacy_and_return_to_the_due_list() {
        use crate::todo;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join(format!("todo-notify-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut config = crate::app::config::ToolConfig {
            enabled: true,
            ..Default::default()
        };
        create().unwrap();
        let (hwnd, edit) = panel(|p| (p.hwnd, p.edit)).unwrap();
        todo::configure(hwnd, &dir, &config);
        let now = "2026-12-26 08:00";
        for (title, status) in [
            ("跟进", Status::Waiting),
            ("复核", Status::Open),
            ("已处理", Status::Done),
        ] {
            todo::save(Task {
                title: title.into(),
                status,
                due: now.into(),
                ..Default::default()
            })
            .unwrap();
        }
        execute(Command::Filter(Filter::Done)).unwrap();
        set_window_text(edit, "已处理");
        refresh(None);
        let path = dir.join("tasks.json");
        todo::check_due(now, |host, title, body| {
            assert_eq!(host, hwnd);
            assert_eq!((title, body), ("2 项待办到期", "跟进 · 复核"));
            false
        });
        assert_eq!(store::Store::open(path.clone()).unwrap().due(now).len(), 2);
        config.settings.insert("show_title".into(), false.into());
        todo::configure(hwnd, &dir, &config);
        todo::check_due(now, |_, title, body| {
            assert_eq!((title, body), ("2 项待办到期", "点击查看待办列表"));
            true
        });
        assert!(!store::Store::open(path.clone()).unwrap().has_pending());
        todo::check_due("2026-12-26 08:01", |_, _, _| panic!("不应重复提醒"));
        assert_eq!(panel(|p| p.rows.len()), Some(1));
        show_all(None);
        assert_eq!(get_window_text(edit), "");
        assert_eq!(
            panel(|p| (p.filter, p.rows.len(), p.selected)),
            Some((Filter::All, 3, 0))
        );
        todo::shutdown();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn idle_reminders_reopen_at_deadline_and_recheck_after_sleep_without_duplicate_delivery() {
        use crate::todo;
        use std::os::windows::fs::OpenOptionsExt;
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join(format!("todo-schedule-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("tasks.json");
        let first = "2026-12-26 08:00";
        let later = "2026-12-26 09:00";
        let mut store = store::Store::open(path.clone()).unwrap();
        for time in [later, first] {
            store
                .save(Task {
                    title: time.into(),
                    due: time.into(),
                    ..Task::default()
                })
                .unwrap();
        }
        drop(store);
        // 借用隐藏列表的 HWND 作为测试宿主，不展示窗口，也不实际投递 Windows 通知。
        create().unwrap();
        let hwnd = panel(|p| p.hwnd).unwrap();
        resize(hwnd, true);
        todo::configure(
            hwnd,
            &dir,
            &crate::app::config::ToolConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let deadline = || {
            todo::STATE.with_borrow(|slot| {
                let rt = slot.as_ref().unwrap();
                assert!(rt.store.is_none());
                rt.next_due.clone()
            })
        };
        assert_eq!(deadline().as_deref(), Some(first));
        let locked = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        todo::clock_changed();
        todo::check_due("2026-12-26 07:59", |_, _, _| panic!("未到期不能读盘或发送"));
        todo::check_due(first, |_, title, _| {
            assert_eq!(title, "无法加载待办提醒");
            true
        });
        todo::check_due(first, |_, _, _| panic!("重复报告读取错误"));
        drop(locked);
        todo::check_due(first, |_, _, body| {
            assert_eq!(body, first);
            todo::clock_changed();
            todo::check_due(first, |_, _, _| panic!("通知重入"));
            false
        });
        assert_eq!(deadline().as_deref(), Some(first));
        todo::check_due(first, |_, _, body| {
            assert_eq!(body, first);
            true
        });
        assert_eq!(deadline().as_deref(), Some(later));
        todo::clock_changed();
        todo::check_due("2026-12-27 10:00", |_, _, body| {
            assert_eq!(body, later);
            true
        });
        assert_eq!(deadline(), None);
        assert!(!store::Store::open(path.clone()).unwrap().has_pending());
        todo::shutdown();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn hidden_list_filters_changes_status_and_reopens_local_data() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join(format!("todo-list-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut config = crate::app::config::ToolConfig {
            enabled: true,
            ..Default::default()
        };
        config.settings.insert("reminders".into(), false.into());
        create().unwrap();
        let (hwnd, edit) = panel(|p| (p.hwnd, p.edit)).unwrap();
        super::super::configure(hwnd, &dir, &config);
        let original = Task {
            title: "确认首批样品的交期".into(),
            source: "项目 A".into(),
            notes: "与供应商确认发货时间".into(),
            due: "2025-04-18 10:00".into(),
            ..Default::default()
        };
        let id = super::super::save(original).unwrap();
        super::super::save(Task {
            title: "发送新版图纸".into(),
            source: "设计组".into(),
            notes: "含项目 A 的修订说明".into(),
            status: Status::Waiting,
            ..Default::default()
        })
        .unwrap();
        let visible = || panel(|p| p.rows.iter().map(|r| r.id).collect::<Vec<_>>()).unwrap();
        assert_eq!(visible().len(), 2);
        assert_eq!(unsafe { IsWindowVisible(hwnd) }, 0);
        execute(Command::Source(id)).unwrap();
        assert_eq!(visible(), vec![id]);
        resize(hwnd, true);
        assert!(visible().is_empty());
        assert!(super::super::STATE.with_borrow(|s| s.as_ref().unwrap().store.is_none()));
        resize(hwnd, false);
        assert_eq!(visible(), vec![id]);
        assert_eq!(panel(|p| p.selected_id()), Some(Some(id)));
        execute(Command::Waiting(id)).unwrap();
        execute(Command::Filter(Filter::Waiting)).unwrap();
        assert_eq!(visible(), vec![id]);
        execute(Command::Complete(id)).unwrap();
        assert!(visible().is_empty());
        execute(Command::Filter(Filter::Done)).unwrap();
        set_window_text(edit, "供应商 样品");
        refresh(None);
        assert_eq!(visible(), vec![id]);
        let another = super::super::save(Task {
            title: "更新交付清单".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(panel(|p| p.selected_id()), Some(Some(another)));
        assert_eq!(visible().len(), 3);
        assert_eq!(get_window_text(edit), "");
        super::super::shutdown();
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
        let path = dir.join("tasks.json");
        let store = store::Store::open(path.clone()).unwrap();
        assert_eq!(store.get(id).unwrap().status, Status::Done);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
