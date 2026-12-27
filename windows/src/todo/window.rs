//! 按需创建待办列表。保留标题和两行摘要所需的数据，不在窗口内复制整份备注。
use super::{
    chrome::{self, Caption, GREEN},
    editor,
    store::{self, Filter, Repeat, Status, Task},
    with_store,
};
use crate::app::{
    self, AppAction,
    theme::*,
    ui::{
        apply_dwm_rounded_corners, get_window_text, module_handle, popup,
        position_on_cursor_monitor, set_edit_placeholder, set_window_text, show_info_message,
        to_wide, window_dpi,
    },
};
use std::{cell::RefCell, mem, ptr};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        UI::{
            Controls::{EM_LIMITTEXT, EM_SETSEL, WM_MOUSELEAVE},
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
const AMBER: u32 = rgb(172, 91, 8);
const LEFT: u32 = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
const CENTER: u32 = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
const RIGHT: u32 = DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
const CLOCK: usize = 1;
const SEARCH: usize = 2;
const NOTICE: usize = 3;
const WM_DISMISS: u32 = WM_APP + 43;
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
    expanded: Option<usize>,
}

impl Layout {
    fn new(width: i32, height: i32, dpi: u32) -> Self {
        Self {
            width,
            height,
            dpi,
            top: scale(chrome::HEIGHT + 92, dpi),
            bottom: height - scale(38, dpi),
            row_height: scale(64, dpi),
            expanded: None,
        }
    }
    fn s(&self, n: i32) -> i32 {
        scale(n, self.dpi)
    }
    fn search(&self) -> RECT {
        rect(
            self.s(18),
            self.s(chrome::HEIGHT + 4),
            self.width - self.s(242),
            self.s(chrome::HEIGHT + 40),
        )
    }
    fn buttons(&self) -> [(Command, &'static str, RECT); 3] {
        let right = |l, r| {
            rect(
                self.width - self.s(l),
                self.s(chrome::HEIGHT + 4),
                self.width - self.s(r),
                self.s(chrome::HEIGHT + 40),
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
        rect(
            left,
            self.s(chrome::HEIGHT + 48),
            left + self.s(72),
            self.top,
        )
    }
    fn page(&self) -> usize {
        ((self.bottom - self.top - self.extra_height()) / self.row_height).max(1) as usize
    }
    fn extra_height(&self) -> i32 {
        if self.expanded.is_some() {
            self.s(38)
        } else {
            0
        }
    }
    fn in_actions(&self, y: i32) -> bool {
        self.expanded.is_some_and(|n| {
            let top = self.row(n).bottom;
            y >= top && y < top + self.extra_height()
        })
    }
    fn row(&self, n: usize) -> RECT {
        let mut y = self.top + n as i32 * self.row_height;
        if self.expanded.is_some_and(|expanded| n > expanded) {
            y += self.extra_height();
        }
        rect(0, y, self.width, y + self.row_height)
    }
    // 展开区只占用一行的额外高度。绘制和点击共用相同的标签位置。
    fn chips(&self, row: &Row, top: i32) -> [(Command, &'static str, RECT); 5] {
        let id = row.id;
        let done = match row.status {
            Status::Done => "重新打开",
            _ if row.repeats => "完成并顺延",
            _ => "完成",
        };
        let waiting = if row.status == Status::Waiting {
            "移回待办"
        } else {
            "待回复"
        };
        let source = if row.has_source {
            "只看此来源"
        } else {
            "无来源"
        };
        let mut left = self.s(50);
        [
            (Command::Edit(id), "编辑"),
            (Command::Complete(id), done),
            (Command::Waiting(id), waiting),
            (Command::Source(id), source),
            (Command::Delete(id), "删除"),
        ]
        .map(|(cmd, label)| {
            let width = self.s(26 + 14 * label.chars().count() as i32);
            let r = rect(left, top, left + width, top + self.s(27));
            left = r.right + self.s(8);
            (cmd, label, r)
        })
    }
    fn hit(&self, first: usize, rows: &[Row], x: i32, y: i32, right: bool) -> Option<Command> {
        for (action, _, r) in self.buttons() {
            if pt_in_rect(r, x, y) {
                return (!right).then_some(action);
            }
        }
        for (i, (filter, _)) in FILTERS.iter().enumerate() {
            if pt_in_rect(self.tab(i), x, y) {
                return (!right).then_some(Command::Filter(*filter));
            }
        }
        if y < self.top || y >= self.bottom {
            return None;
        }
        let mut offset = y - self.top;
        if let Some(n) = self.expanded {
            let top = self.row(n).bottom;
            if self.in_actions(y) {
                let row = rows.get(first + n)?;
                if right {
                    return Some(Command::Actions(row.id));
                }
                return self.chips(row, top).into_iter().find_map(|(cmd, _, r)| {
                    let disabled = matches!(cmd, Command::Source(_)) && !row.has_source;
                    (pt_in_rect(r, x, y) && !disabled).then_some(cmd)
                });
            }
            if y >= top + self.extra_height() {
                offset -= self.extra_height();
            }
        }
        let visible = (offset / self.row_height) as usize;
        if visible >= self.page() {
            return None;
        }
        let row = rows.get(first + visible)?;
        let id = row.id;
        Some(if right || x >= self.width - self.s(48) {
            Command::Actions(id)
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
    Actions(u64),
    Delete(u64),
}

struct Row {
    id: u64,
    title: String,
    detail: String,
    when: String,
    status: Status,
    overdue: bool,
    repeats: bool,
    has_source: bool,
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
            repeats: task.repeat != Repeat::None,
            has_source: !task.source.trim().is_empty(),
        }
    }
}

struct Panel {
    hwnd: HWND,
    edit: HWND,
    dpi: u32,
    fonts: FontSet,
    caption: Caption,
    notice: Option<String>,
    filter: Filter,
    query: String,
    rows: Vec<Row>,
    first: usize,
    selected: usize,
    expanded: Option<u64>,
    hover: Option<Command>,
    minimized: bool,
    resume_id: Option<u64>,
    minute: String,
    dirty: bool,
}

thread_local! {static PANEL: RefCell<Option<Panel>> = const {RefCell::new(None)};}
fn panel<T>(f: impl FnOnce(&mut Panel) -> T) -> Option<T> {
    PANEL.with(|slot| slot.try_borrow_mut().ok()?.as_mut().map(f))
}

pub(super) fn hwnd() -> HWND {
    panel(|p| if p.minimized { ptr::null_mut() } else { p.hwnd }).unwrap_or(ptr::null_mut())
}

pub(super) fn draft_changed() {
    panel(|p| p.redraw());
}

pub(super) fn show_error(message: String) {
    panel(|p| {
        p.notice = Some(message);
        unsafe { SetTimer(p.hwnd, NOTICE, 6_000, None) };
        p.redraw();
    });
}

fn clear_notice() {
    panel(|p| {
        if p.notice.take().is_some() {
            unsafe { KillTimer(p.hwnd, NOTICE) };
            p.redraw();
        }
    });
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
        let mut layout = Layout::new(rc.right, rc.bottom, self.dpi);
        if self.expanded.is_some() && self.expanded == self.selected_id() {
            layout.expanded = Some(self.selected.saturating_sub(self.first));
        }
        layout
    }
    fn redraw(&self) {
        unsafe { InvalidateRect(self.hwnd, ptr::null(), 0) };
    }
    fn selected_id(&self) -> Option<u64> {
        self.resume_id
            .or_else(|| self.rows.get(self.selected).map(|item| item.id))
    }
    fn collapse(&mut self) -> bool {
        self.hover = None;
        if self.expanded.take().is_none() {
            return false;
        }
        self.navigate(0);
        true
    }
    fn toggle_actions(&mut self, id: u64) {
        let Some(index) = self.rows.iter().position(|row| row.id == id) else {
            return;
        };
        self.selected = index;
        self.hover = None;
        self.expanded = (self.expanded != Some(id)).then_some(id);
        self.navigate(0);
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
        // 从操作标签带入的 @来源 作为整段匹配，保留客户名或团队名中的空格。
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
        if self.expanded != self.selected_id() {
            self.expanded = None;
            self.hover = None;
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
        self.caption
            .draw(dc, w, f, "待办管理", Some(self.rows.len()));
        let search = m.search();
        fill_round_rect(dc, search, s(8), BG_SURFACE, Some(BORDER_STRONG));
        let x = search.left + s(17);
        let y = (search.top + search.bottom) / 2 - s(2);
        draw_circle(dc, x, y, s(6), TEXT_SECONDARY);
        draw_circle(dc, x, y, s(4), BG_SURFACE);
        draw_line(dc, x + s(4), y + s(4), x + s(10), y + s(10), TEXT_SECONDARY);
        for (command, label, r) in m.buttons() {
            let label = if command == Command::New && editor::suspended() {
                "继续编辑"
            } else {
                label
            };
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
            let expanded = m.expanded == Some(n);
            let bottom = r.bottom + if expanded { m.extra_height() } else { 0 };
            if self.first + n == self.selected {
                fill_rect(dc, RECT { bottom, ..r }, rgb(241, 249, 246));
                fill_rect(dc, rect(0, y, s(3), bottom), GREEN);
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
            let more = rect(w - s(48), y, w - s(5), r.bottom);
            if expanded {
                text("收起", more, f.caption, GREEN, CENTER);
                for (cmd, label, bounds) in m.chips(item, r.bottom) {
                    let (ink, bg, edge) = match cmd {
                        Command::Complete(_) => (GREEN, rgb(224, 245, 235), rgb(186, 229, 211)),
                        Command::Waiting(_) => (AMBER, rgb(255, 247, 228), rgb(246, 224, 176)),
                        Command::Source(_) if !item.has_source => (TEXT_MUTED, BG_BADGE, BG_BADGE),
                        Command::Delete(_) => (TEXT_DANGER, BG_DANGER, rgb(249, 216, 216)),
                        _ => (TEXT_PRIMARY, BG_SURFACE, BORDER_STRONG),
                    };
                    let border = if self.hover == Some(cmd) { ink } else { edge };
                    fill_round_rect(dc, bounds, s(13), bg, Some(border));
                    text(label, bounds, f.caption, ink, CENTER);
                }
            } else {
                text("•••", more, f.caption, TEXT_SECONDARY, CENTER);
            }
            draw_line(dc, s(18), bottom - 1, w - s(18), bottom - 1, BORDER_LIGHT);
        }
        if self.rows.len() > m.page() {
            let track = m.row_height * m.page() as i32 + m.extra_height();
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
        let hint = if m.expanded.is_some() {
            "点击标签操作     Esc 收起     Enter 编辑     Ctrl+Enter 切换完成"
        } else {
            "↑↓ 选择     Enter 编辑     Ctrl+N 新建     Ctrl+V 导入     右键展开操作"
        };
        text(
            self.notice.as_deref().unwrap_or(hint),
            rect(s(18), m.bottom, w - s(16), h),
            f.caption,
            if self.notice.is_some() {
                TEXT_DANGER
            } else {
                TEXT_SECONDARY
            },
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
        p.collapse();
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

fn execute(command: Command) -> Result<(), String> {
    let Some(hwnd) = panel(|p| p.hwnd) else {
        return Ok(());
    };
    match command {
        Command::New => super::draft(None)?,
        Command::Paste => {
            clear_notice();
            if let Err(err) = super::capture_clipboard() {
                show_error(err);
            }
        }
        Command::Settings => {
            // 设置页会接管外部点击监听，保留列表直到用户切回。
            popup::unwatch(hwnd);
            app::post_action(AppAction::OpenToolConfig("todo".into()));
        }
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
        Command::Actions(id) => {
            panel(|p| p.toggle_actions(id));
        }
        Command::Complete(id) | Command::Waiting(id) | Command::Delete(id) => {
            if editor::editing(id) {
                show_error("这条待办正在编辑，请先保存或取消草稿。".into());
                return Ok(());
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
        let cmd = m.hit(p.first, &p.rows, x, y, right);
        if cmd.is_none() && m.in_actions(y) {
            return None;
        }
        if !matches!(cmd, Some(Command::Actions(_))) {
            p.collapse();
        }
        let cmd = cmd?;
        if let Command::Edit(id) | Command::Complete(id) = cmd {
            p.selected = p.rows.iter().position(|r| r.id == id)?;
            p.navigate(0);
        }
        Some(cmd)
    })
    .flatten();
    if let Some(c) = cmd {
        run(c)
    }
}

fn list_key(msg: &MSG, shift: bool) -> Option<u16> {
    let vk = msg.wParam as u16;
    // F10 可能走系统按键消息。仅把 Shift+F10 当作菜单键，保留 Alt 组合键。
    match (msg.message, vk) {
        (WM_KEYDOWN | WM_SYSKEYDOWN, VK_F10) => {
            (shift && msg.lParam & (1 << 29) == 0).then_some(VK_APPS)
        }
        (WM_KEYDOWN, _) => Some(vk),
        _ => None,
    }
}

pub(super) fn handle_key(msg: &MSG) -> bool {
    let Some((hwnd, edit, dirty)) = panel(|p| (p.hwnd, p.edit, p.dirty)) else {
        return false;
    };
    if msg.hwnd != hwnd && msg.hwnd != edit {
        return false;
    }
    let Some(vk) = list_key(msg, unsafe { GetKeyState(VK_SHIFT as i32) } < 0) else {
        return false;
    };
    let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    if dirty
        && matches!(
            vk,
            VK_UP | VK_DOWN | VK_RETURN | VK_PRIOR | VK_NEXT | VK_APPS
        )
    {
        refresh(None);
    }
    let selected = || panel(|p| p.selected_id()).flatten();
    if vk == VK_APPS {
        if msg.lParam & (1 << 30) == 0
            && let Some(id) = selected()
        {
            run(Command::Actions(id));
        }
        return true;
    }
    if matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU) {
        return false;
    }
    if panel(Panel::collapse) == Some(true) && vk == VK_ESCAPE {
        return true;
    }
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

fn watch(hwnd: HWND) {
    // 外部点击异步送达，若期间窗口已最小化或弹出了确认框，不按显式关闭处理。
    popup::watch_with_dismiss(hwnd, ptr::null_mut(), WM_DISMISS);
}

fn resize(hwnd: HWND, minimized: bool) {
    if minimized {
        popup::unwatch(hwnd);
        clear_notice();
        unsafe {
            KillTimer(hwnd, SEARCH);
            KillTimer(hwnd, CLOCK);
        }
        panel(|p| {
            p.resume_id = p.selected_id();
            p.expanded = None;
            p.hover = None;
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
        if unsafe { GetForegroundWindow() == hwnd } {
            watch(hwnd);
        }
    }
    arrange();
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(result) = chrome::message(hwnd, msg, wp, lp) {
        return result;
    }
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
                    p.collapse();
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
            WM_TIMER if wp == NOTICE => {
                clear_notice();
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
            WM_SYSCOMMAND if wp as u32 & 0xfff0 == SC_MINIMIZE => {
                popup::unwatch(hwnd);
            }
            WM_DPICHANGED => {
                let dpi = wp as u16 as u32;
                let caption = Caption::attach(hwnd, dpi);
                let _old_fonts = panel(|p| {
                    p.dpi = dpi;
                    p.caption = caption;
                    mem::replace(&mut p.fonts, FontSet::new(dpi))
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
            WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => {
                panel(Panel::collapse);
                // 交给同线程的编辑器、设置页或确认框时，保留列表和筛选状态。
                if wp >> 16 == 0
                    && (lp == 0
                        || GetWindowThreadProcessId(lp as HWND, ptr::null_mut())
                            != GetWindowThreadProcessId(hwnd, ptr::null_mut()))
                {
                    popup::deactivated(hwnd, lp);
                }
            }
            WM_ACTIVATE if wp >> 16 == 0 && IsIconic(hwnd) == 0 => {
                watch(hwnd);
            }
            WM_MOUSEMOVE => {
                panel(|p| {
                    if p.expanded.is_none() {
                        return;
                    }
                    let m = p.layout();
                    let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
                    let hover = if m.in_actions(y) {
                        m.hit(p.first, &p.rows, x, y, false)
                    } else {
                        None
                    };
                    if p.hover != hover {
                        if p.hover.is_none() {
                            let mut track = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            TrackMouseEvent(&mut track);
                        }
                        p.hover = hover;
                        p.redraw();
                    }
                });
                return 0;
            }
            WM_MOUSELEAVE => {
                panel(|p| {
                    if p.hover.take().is_some() {
                        p.redraw();
                    }
                });
                return 0;
            }
            WM_MOUSEWHEEL => {
                let delta = (wp >> 16) as i16;
                panel(|p| {
                    p.collapse();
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
            WM_DISMISS => {
                if IsWindowEnabled(hwnd) != 0 && IsIconic(hwnd) == 0 && self::hwnd() == hwnd {
                    close();
                }
                return 0;
            }
            WM_CLOSE => {
                close();
                return 0;
            }
            WM_DESTROY => {
                popup::unwatch(hwnd);
                super::cancel_clipboard();
                KillTimer(hwnd, SEARCH);
                KillTimer(hwnd, CLOCK);
                KillTimer(hwnd, NOTICE);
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
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: w!("PanToolsTodoList"),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt: POINT = mem::zeroed();
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            0,
            class.lpszClassName,
            w!("待办管理 · PanTools"),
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
            caption: Caption::attach(hwnd, dpi),
            notice: None,
            filter: Filter::All,
            query: String::new(),
            rows: vec![],
            first: 0,
            selected: 0,
            expanded: None,
            hover: None,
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
        watch(hwnd);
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
    fn shift_f10_maps_to_menu_key_without_consuming_alt_shortcuts() {
        let mut key: MSG = unsafe { mem::zeroed() };
        key.wParam = VK_F10 as WPARAM;
        for message in [WM_KEYDOWN, WM_SYSKEYDOWN] {
            key.message = message;
            assert_eq!(list_key(&key, true), Some(VK_APPS));
            assert_eq!(list_key(&key, false), None);
        }
        key.lParam = 1 << 29;
        assert_eq!(list_key(&key, true), None);
        key.wParam = VK_RETURN as WPARAM;
        assert_eq!(list_key(&key, true), None);
    }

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
            let m = Layout::new(scale(MIN_WIDTH, dpi), scale(MIN_HEIGHT, dpi), dpi);
            assert!(m.search().top > m.s(chrome::HEIGHT));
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
            assert!(m.tab(4).right < m.width - m.s(12));
            let y = m.top + m.row_height / 2;
            assert_eq!(
                m.hit(0, &rows, m.s(25), y, false),
                Some(Command::Complete(11))
            );
            assert_eq!(m.hit(0, &rows, m.s(120), y, false), Some(Command::Edit(11)));
            assert_eq!(
                m.hit(0, &rows, m.width - m.s(25), y, false),
                Some(Command::Actions(11))
            );
            assert_eq!(m.hit(0, &rows, m.s(120), m.bottom, false), None);
        }
    }

    #[test]
    fn inline_actions_share_layout_and_hit_targets_at_each_scale() {
        let mut rows: Vec<_> = (1..=12)
            .map(|id| {
                Row::new(
                    &Task {
                        id,
                        source: "项目组".into(),
                        status: Status::Waiting,
                        repeat: Repeat::Weekly,
                        ..Default::default()
                    },
                    "2026-12-26 10:00",
                )
            })
            .collect();
        rows[0].has_source = false;
        rows[0].status = Status::Done;
        for dpi in [96, 120, 144, 168, 192] {
            let mut m = Layout::new(scale(MIN_WIDTH, dpi), scale(MIN_HEIGHT, dpi), dpi);
            m.expanded = Some(0);
            let top = m.row(0).bottom;
            let tags = m.chips(&rows[0], top);
            assert_eq!(tags[1].1, "重新打开");
            let disabled = tags[3].2;
            assert_eq!(m.hit(0, &rows, disabled.left + 2, top + 2, false), None);
            assert_eq!(
                m.hit(0, &rows, m.s(80), m.row(1).top + 1, false),
                Some(Command::Edit(2))
            );
            let n = m.page() - 1;
            m.expanded = Some(n);
            let first = rows.len() - m.page();
            let current = &rows[first + n];
            let top = m.row(n).bottom;
            let tags = m.chips(current, top);
            assert_eq!(tags[1].1, "完成并顺延");
            assert_eq!(tags[2].1, "移回待办");
            assert_eq!(current.id, 12);
            let mut edge = 0;
            for (cmd, _, r) in tags {
                assert!(r.left > edge && r.right < m.width && r.bottom < m.bottom);
                assert_eq!(m.hit(first, &rows, r.left + 2, r.top + 1, false), Some(cmd));
                edge = r.right;
            }
        }
    }

    #[test]
    fn reminders_retry_with_current_privacy_and_return_to_the_due_list() {
        use crate::todo;
        let dir =
            Path::new(env!("OUT_DIR")).join(format!("todo-notify-test-{}", std::process::id()));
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
        let dir =
            Path::new(env!("OUT_DIR")).join(format!("todo-schedule-test-{}", std::process::id()));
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
    fn late_paste_does_not_reopen_the_editor_or_replace_a_newer_draft() {
        use crate::todo::{self, Input, Pending};
        create().unwrap();
        let list = hwnd();
        let mut config = crate::app::config::ToolConfig {
            enabled: true,
            ..Default::default()
        };
        config.settings.insert("reminders".into(), false.into());
        todo::configure(list, Path::new(env!("OUT_DIR")), &config);
        let pending = || {
            let (tx, receiver) = std::sync::mpsc::channel();
            todo::STATE.with_borrow_mut(|slot| {
                slot.as_mut().unwrap().pending = Some(Pending {
                    receiver,
                    started: std::time::Instant::now(),
                    origin: list,
                    from_list: true,
                });
            });
            tx
        };
        // 隐藏列表不可能是前台窗口。工作线程晚到的结果只能被丢弃。
        pending().send(Ok(Input::text("已切走".into()))).unwrap();
        todo::receive_input();
        assert!(!editor::active());
        let tx = pending();
        close();
        assert!(tx.send(Ok(Input::text("已关闭".into()))).is_err());
        assert!(!editor::active());
        todo::shutdown();
    }

    #[test]
    fn hidden_list_keeps_icon_and_ignores_dismiss_while_minimized_or_disabled() {
        create().unwrap();
        let list = hwnd();
        assert!(!list.is_null());
        unsafe {
            assert_eq!(IsWindowVisible(list), 0);
            for kind in [ICON_SMALL, ICON_BIG] {
                assert_ne!(SendMessageW(list, WM_GETICON, kind as usize, 0), 0);
            }
            show_error("剪贴板内容已变化".into());
            assert_eq!(panel(|p| p.notice.is_some()), Some(true));
            SendMessageW(list, WM_TIMER, NOTICE, 0);
            assert_eq!(panel(|p| p.notice.is_none()), Some(true));
            EnableWindow(list, 0);
            SendMessageW(list, WM_DISMISS, 0, 0);
            assert_eq!(hwnd(), list);
            EnableWindow(list, 1);
            resize(list, true);
            assert!(hwnd().is_null());
            SendMessageW(list, WM_DISMISS, 0, 0);
            assert_ne!(IsWindow(list), 0);
            SendMessageW(list, WM_CLOSE, 0, 0);
            assert_eq!(IsWindow(list), 0);
            create().unwrap();
            let list = hwnd();
            SendMessageW(list, WM_DISMISS, 0, 0);
            assert_eq!(IsWindow(list), 0);
            assert!(hwnd().is_null());
        }
    }

    #[test]
    fn hidden_list_filters_changes_status_and_reopens_local_data() {
        let dir = Path::new(env!("OUT_DIR")).join(format!("todo-list-test-{}", std::process::id()));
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
        let press = |r: RECT, right: bool| {
            let x = (r.left + r.right) / 2;
            let y = (r.top + r.bottom) / 2;
            click((x | (y << 16)) as LPARAM, right);
        };
        let first = panel(|p| p.layout().row(0)).unwrap();
        press(first, true);
        assert_eq!(panel(|p| p.expanded), Some(Some(id)));
        let mut key: MSG = unsafe { mem::zeroed() };
        key.hwnd = edit;
        key.message = WM_KEYDOWN;
        key.wParam = VK_ESCAPE as WPARAM;
        assert!(super::super::handle_key(&key));
        assert_eq!(panel(|p| p.expanded), Some(None));
        key.wParam = VK_APPS as WPARAM;
        assert!(super::super::handle_key(&key));
        assert_eq!(panel(|p| p.expanded), Some(Some(id)));
        key.message = WM_SYSKEYDOWN;
        key.wParam = VK_RETURN as WPARAM;
        assert!(!super::super::handle_key(&key));
        assert_eq!(panel(|p| p.expanded), Some(Some(id)));
        key.message = WM_KEYDOWN;
        key.wParam = VK_APPS as WPARAM;
        assert!(super::super::handle_key(&key));
        assert_eq!(panel(|p| p.expanded), Some(None));
        let tag = |idx: usize| {
            panel(|p| {
                let m = p.layout();
                m.chips(&p.rows[p.selected], m.row(m.expanded.unwrap()).bottom)[idx].2
            })
            .unwrap()
        };
        click(
            ((first.right - 15) | ((first.top + 9) << 16)) as LPARAM,
            false,
        );
        press(tag(3), false);
        assert_eq!(get_window_text(edit), "@项目 A");
        assert_eq!(panel(|p| p.expanded), Some(None));
        assert_eq!(visible(), vec![id]);
        resize(hwnd, true);
        assert!(visible().is_empty());
        assert!(super::super::STATE.with_borrow(|s| s.as_ref().unwrap().store.is_none()));
        resize(hwnd, false);
        assert_eq!(visible(), vec![id]);
        assert_eq!(panel(|p| p.selected_id()), Some(Some(id)));
        press(first, true);
        press(tag(2), false);
        execute(Command::Filter(Filter::Waiting)).unwrap();
        assert_eq!(visible(), vec![id]);
        press(first, true);
        press(tag(1), false);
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
