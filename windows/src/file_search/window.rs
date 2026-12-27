//! 可调整大小的独立搜索窗。索引与搜索都在后台执行，窗口只持有本页的快照。
use super::{
    caption::{self, Caption},
    index::{Engine, Hit, READY},
    query::{Column, Input, Kind},
};
use crate::app::{clipboard, theme::*, ui::*};
use std::{
    cell::RefCell,
    mem,
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    Storage::FileSystem::FileTimeToLocalFileTime,
    System::Time::FileTimeToSystemTime,
    UI::{
        Controls::WM_MOUSELEAVE, Input::KeyboardAndMouse::*, Shell::ShellExecuteW,
        WindowsAndMessaging::*,
    },
};
use windows_sys::core::w;

const DELAY: usize = 1;
const TYPES: [(Kind, &str); 3] = [
    (Kind::All, "全部"),
    (Kind::File, "文件"),
    (Kind::Folder, "文件夹"),
];
const HEADERS: [(Column, &str); 4] = [
    (Column::Name, "名称"),
    (Column::Path, "所在目录"),
    (Column::Size, "大小"),
    (Column::Modified, "修改时间"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Open,
    Reveal,
    Copy,
}

struct Layout {
    area: RECT,
    search: RECT,
    types: [RECT; 3],
    paths: RECT,
    refresh: RECT,
    columns: [RECT; 4],
    top: i32,
    step: i32,
    end: i32,
}
impl Layout {
    fn new(area: RECT, dpi: u32) -> Self {
        let s = |n| scale(n, dpi);
        let w = area.right;
        let control = |x, r| RECT {
            left: x,
            right: r,
            top: s(caption::HEIGHT + 4),
            bottom: s(caption::HEIGHT + 40),
        };
        let start = w - s(320);
        let search = control(s(16), start - s(12));
        let types = std::array::from_fn(|i| {
            control(start + s(54 * i as i32), start + s(54 * (i as i32 + 1)))
        });
        let paths = control(w - s(148), w - s(80));
        let refresh = control(w - s(72), w - s(16));
        let top = s(caption::HEIGHT + 86);
        let left = w - s(262);
        let bounds = [s(12), left * 44 / 100, left, w - s(164), w - s(14)];
        let columns = std::array::from_fn(|i| RECT {
            left: bounds[i],
            right: bounds[i + 1],
            top: s(caption::HEIGHT + 52),
            bottom: top,
        });
        Self {
            area,
            search,
            types,
            paths,
            refresh,
            columns,
            top,
            step: s(34),
            end: area.bottom - s(36),
        }
    }
    fn page(&self) -> usize {
        ((self.end - self.top) / self.step).max(1) as usize
    }
    fn row(&self, y: i32) -> Option<usize> {
        if y < self.top || y >= self.end {
            return None;
        }
        let row = ((y - self.top) / self.step) as usize;
        (row < self.page()).then_some(row)
    }
}

#[derive(PartialEq)]
pub(super) enum Scope {
    Configured(Vec<PathBuf>),
    Folder(PathBuf),
}

struct Search {
    scope: Scope,
    engine: Engine,
    input: Input,
}

impl Search {
    fn new(hwnd: HWND, scope: Scope) -> Result<Self, String> {
        let roots = match &scope {
            Scope::Configured(roots) => roots.clone(),
            Scope::Folder(path) => vec![path.clone()],
        };
        let engine = Engine::new(hwnd, roots)?;
        let input = match &scope {
            Scope::Configured(_) => REGULAR.take(),
            Scope::Folder(_) => Input::default(),
        };
        Ok(Self {
            scope,
            engine,
            input,
        })
    }

    fn remember(mut self, text: String) {
        if self.folder().is_none() {
            // 关闭和切换范围时，输入框里的最新文字可能还在等待防抖定时器。
            self.input.text = text;
            REGULAR.replace(self.input);
        }
    }

    fn folder(&self) -> Option<&Path> {
        match &self.scope {
            Scope::Folder(path) => Some(path),
            Scope::Configured(_) => None,
        }
    }
}

struct Window {
    hwnd: HWND,
    edit: HWND,
    fonts: FontSet,
    caption: Caption,
    grip: Option<i32>,
    loaded: bool,
    dpi: u32,
    current: Search,
    version: u64,
    first: usize,
    selected: Option<usize>,
    rows: Vec<Hit>,
    count: usize,
    status: String,
    notice: Option<String>,
}
thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
    static REGULAR: RefCell<Input> = RefCell::default();
}
fn with<T>(f: impl FnOnce(&mut Window) -> T) -> Option<T> {
    WINDOW.with_borrow_mut(|v| v.as_mut().map(f))
}

impl Window {
    fn layout(&self) -> Layout {
        let mut area = unsafe { mem::zeroed() };
        unsafe {
            GetClientRect(self.hwnd, &mut area);
        }
        Layout::new(area, self.dpi)
    }
    fn request(&mut self, reset: bool) {
        self.loaded = false;
        self.version = self
            .current
            .engine
            .request(Some(self.current.input.clone()), reset);
        self.first = 0;
        self.selected = None;
        self.rows.clear();
        self.count = 0;
        self.notice = None;
        self.status = if reset {
            "正在重建索引…"
        } else {
            "正在搜索…"
        }
        .into();
    }
    fn selected(&self) -> Option<&Hit> {
        self.rows.get(self.selected?.checked_sub(self.first)?)
    }
    fn update(&mut self, keep_selection: bool) {
        let page = self.layout().page();
        let view = self.current.engine.view();
        if self.version != 0 && self.version == view.version {
            self.loaded = true;
            let first_results = self.count == 0;
            let old = if keep_selection {
                self.selected().map(Hit::path)
            } else {
                None
            };
            self.count = view.rows.len();
            self.first = self.first.min(self.count.saturating_sub(page));
            self.rows = view.rows[self.first..(self.first + page).min(self.count)].to_vec();
            if let Some(path) = old {
                self.selected = self
                    .rows
                    .iter()
                    .position(|h| h.path() == path)
                    .map(|i| self.first + i);
            } else if first_results && self.count > 0 && self.first == 0 {
                self.selected = Some(0);
            }
            let suffix = if view.partial {
                " · 部分目录需 F5 刷新"
            } else if view.skipped > 0 {
                " · 已跳过不可读目录"
            } else {
                ""
            };
            self.status = format!(
                "{} {} 项{}",
                if view.building {
                    "正在索引"
                } else {
                    "已索引"
                },
                view.total,
                suffix
            );
        }
    }

    // 将滚动条限制在结果区内，计算位置时保留完整索引范围。
    fn thumb(&self, m: &Layout) -> Option<RECT> {
        let page = m.page();
        if self.count <= page {
            return None;
        }
        let s = |n| scale(n, self.dpi);
        let track = m.end - m.top;
        if track <= s(24) {
            return None;
        }
        let height = ((track as usize * page / self.count) as i32).max(s(22));
        let top = m.top
            + (self.first.min(self.count - page) * (track - height) as usize / (self.count - page))
                as i32;
        Some(RECT {
            left: m.area.right - s(11),
            right: m.area.right - s(6),
            top,
            bottom: top + height,
        })
    }

    fn paint(&self, target: HDC) {
        let m = self.layout();
        let s = |n| scale(n, self.dpi);
        let w = m.area.right;
        let Some(buf) = DoubleBuffer::new(target, w, m.area.bottom) else {
            return;
        };
        let dc = buf.hdc;
        let text = |label: &str, r: RECT, font, color, align| {
            draw_text(
                dc,
                label,
                r,
                font,
                color,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | align,
            )
        };
        let body = self.fonts.body;
        let caption = self.fonts.caption;
        let ink = rgb(27, 72, 143);
        let light = rgb(232, 241, 255);
        fill_rect(dc, m.area, BG_SURFACE);
        self.caption.draw(
            dc,
            w,
            &self.fonts,
            self.loaded.then_some(self.count),
            self.current.folder(),
            unsafe { IsZoomed(self.hwnd) != 0 },
        );
        fill_round_rect(dc, m.search, s(8), BG_SURFACE, Some(BORDER_STRONG));
        let x = m.search.left + s(17);
        let y = (m.search.top + m.search.bottom) / 2 - s(2);
        draw_circle(dc, x, y, s(6), TEXT_SECONDARY);
        draw_circle(dc, x, y, s(4), BG_SURFACE);
        draw_line(dc, x + s(4), y + s(4), x + s(10), y + s(10), TEXT_SECONDARY);
        fill_round_rect(
            dc,
            RECT {
                right: m.types[2].right,
                ..m.types[0]
            },
            s(8),
            BG_WINDOW,
            Some(BORDER_LIGHT),
        );
        for (i, &(kind, label)) in TYPES.iter().enumerate() {
            let on = kind == self.current.input.kind;
            let r = m.types[i];
            if on {
                fill_round_rect(dc, r, s(8), light, Some(rgb(196, 216, 246)));
            }
            text(
                label,
                r,
                if on { self.fonts.body_bold } else { body },
                if on { ink } else { TEXT_SECONDARY },
                DT_CENTER,
            );
        }
        for (r, label, on) in [
            (m.paths, "匹配路径", self.current.input.paths),
            (m.refresh, "刷新", false),
        ] {
            fill_round_rect(
                dc,
                r,
                s(8),
                if on { light } else { BG_SURFACE },
                Some(BORDER_LIGHT),
            );
            text(
                label,
                r,
                caption,
                if on { ink } else { TEXT_PRIMARY },
                DT_CENTER,
            );
        }
        fill_rect(
            dc,
            RECT {
                left: 0,
                right: w,
                top: m.columns[0].top,
                bottom: m.top,
            },
            BG_WINDOW,
        );
        for (i, &(col, label)) in HEADERS.iter().enumerate() {
            let mut r = m.columns[i];
            r.left += s(6);
            r.right -= s(10);
            let arrow = match self.current.input.order {
                Some((c, d)) if c == col => {
                    if d {
                        " ↓"
                    } else {
                        " ↑"
                    }
                }
                _ => "",
            };
            text(
                &format!("{label}{arrow}"),
                r,
                caption,
                TEXT_SECONDARY,
                if col == Column::Size {
                    DT_RIGHT
                } else {
                    DT_LEFT
                },
            );
        }
        draw_line(dc, 0, m.top - 1, w, m.top - 1, BORDER_LIGHT);
        if self.rows.is_empty() {
            let msg = if self.loaded && !self.status.starts_with("正在") {
                "没有匹配项，试试其他关键词或筛选条件"
            } else {
                &self.status
            };
            text(
                msg,
                RECT {
                    left: 0,
                    right: w,
                    top: m.top,
                    bottom: m.end,
                },
                body,
                TEXT_SECONDARY,
                DT_CENTER,
            );
        }
        for (i, hit) in self.rows.iter().enumerate() {
            let entry = hit.item();
            let top = m.top + i as i32 * m.step;
            let bottom = top + m.step;
            let row = RECT {
                left: s(6),
                right: w - s(15),
                top,
                bottom,
            };
            if self.selected == Some(self.first + i) {
                fill_round_rect(dc, row, s(5), light, None)
            }
            let cell = |idx: usize| RECT {
                left: m.columns[idx].left + s(6),
                right: m.columns[idx].right - s(10),
                top,
                bottom,
            };
            let mut name = cell(0);
            let x = name.left;
            let y = top + (m.step - s(16)) / 2;
            let icon = |l, t, r, b| RECT {
                left: x + s(l),
                top: y + s(t),
                right: x + s(r),
                bottom: y + s(b),
            };
            if entry.folder {
                fill_round_rect(dc, icon(0, 1, 9, 8), s(2), rgb(224, 153, 46), None);
                fill_round_rect(dc, icon(0, 4, 17, 16), s(2), rgb(250, 192, 69), None);
            } else {
                fill_round_rect(
                    dc,
                    icon(2, 0, 15, 17),
                    s(2),
                    BG_SURFACE,
                    Some(rgb(132, 160, 194)),
                );
                for a in [5, 9] {
                    draw_line(
                        dc,
                        x + s(5),
                        y + s(a),
                        x + s(12),
                        y + s(a),
                        rgb(110, 147, 196),
                    );
                }
            }
            name.left += s(25);
            text(hit.name(), name, body, TEXT_PRIMARY, DT_LEFT);
            draw_text(
                dc,
                &hit.parent().to_string_lossy(),
                cell(1),
                caption,
                TEXT_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_PATH_ELLIPSIS,
            );
            if !entry.folder {
                text(
                    &file_size(entry.size),
                    cell(2),
                    caption,
                    TEXT_SECONDARY,
                    DT_RIGHT,
                )
            }
            text(&date(entry.time), cell(3), caption, TEXT_SECONDARY, DT_LEFT);
        }
        if let Some(r) = self.thumb(&m) {
            fill_round_rect(
                dc,
                r,
                s(3),
                if self.grip.is_some() {
                    TEXT_MUTED
                } else {
                    SCROLLBAR_THUMB
                },
                None,
            );
        }
        draw_line(dc, 0, m.end, w, m.end, BORDER_LIGHT);
        let bar = RECT {
            left: s(16),
            right: w - s(16),
            top: m.end,
            bottom: m.area.bottom,
        };
        let hint = "Enter 打开    Ctrl+Enter 定位    Ctrl+C 路径    Esc 关闭";
        text(
            self.notice.as_deref().unwrap_or(&self.status),
            RECT {
                right: bar.right - s(311),
                ..bar
            },
            caption,
            TEXT_SECONDARY,
            DT_LEFT,
        );
        text(hint, bar, caption, TEXT_SECONDARY, DT_RIGHT);
        buf.present(target);
    }
}

fn file_size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut unit = "B";
    for u in ["KB", "MB", "GB", "TB"] {
        v /= 1024.0;
        unit = u;
        if v < 1024. {
            break;
        }
    }
    format!("{v:.1} {unit}")
}
fn date(t: u64) -> String {
    unsafe {
        let utc = FILETIME {
            dwLowDateTime: t as u32,
            dwHighDateTime: (t >> 32) as u32,
        };
        let mut local = mem::zeroed();
        let mut value = mem::zeroed();
        if FileTimeToLocalFileTime(&utc, &mut local) == 0
            || FileTimeToSystemTime(&local, &mut value) == 0
        {
            return String::new();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            value.wYear, value.wMonth, value.wDay, value.wHour, value.wMinute
        )
    }
}

fn update(keep: bool) {
    let Some(hwnd) = with(|p| {
        p.update(keep);
        p.hwnd
    }) else {
        return;
    };
    unsafe {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}
fn arrange() {
    let Some((edit, r, dpi)) = with(|p| (p.edit, p.layout().search, p.dpi)) else {
        return;
    };
    let s = |n| scale(n, dpi);
    unsafe {
        MoveWindow(
            edit,
            r.left + s(37),
            r.top + s(8),
            (r.right - r.left - s(48)).max(1),
            s(21),
            1,
        );
    }
    update(false);
}
fn request(reset: bool) {
    let Some(edit) = with(|p| p.edit) else { return };
    let input = get_window_text(edit);
    with(|p| {
        unsafe {
            KillTimer(p.hwnd, DELAY);
        }
        p.current.input.text = input;
        p.request(reset);
    });
    update(false);
}
fn close() {
    // 先解除窗口借用和点击监听。销毁控件可能同步回到窗口过程。
    if let Some(p) = WINDOW.take() {
        popup::unwatch(p.hwnd);
        p.current.remember(get_window_text(p.edit));
        unsafe {
            KillTimer(p.hwnd, DELAY);
            DestroyWindow(p.hwnd);
        }
    }
}
pub(crate) fn shutdown() {
    close();
    REGULAR.take();
}

fn perform(action: Action, hit: Hit) {
    let Some(hwnd) = with(|p| p.hwnd) else { return };
    let path = hit.path();
    let result = match action {
        Action::Copy => clipboard::copy_text(hwnd, &path.to_string_lossy()),
        Action::Reveal => crate::mouse_actions::reveal(&path),
        Action::Open if hit.item().folder => open_directory_in_explorer(&path),
        Action::Open => {
            let wide = to_wide(&path.to_string_lossy());
            if !path.is_file() {
                Err("文件已移动或无法访问".into())
            } else if unsafe {
                ShellExecuteW(
                    hwnd,
                    w!("open"),
                    wide.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    SW_SHOWNORMAL,
                )
            } as isize
                <= 32
            {
                Err("无法打开文件，请检查默认应用".into())
            } else {
                Ok(())
            }
        }
    };
    with(|p| {
        p.notice = match result {
            Err(e) => Some(e),
            Ok(()) if action == Action::Copy => Some("已复制完整路径".into()),
            _ => None,
        }
    });
    unsafe {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}
fn popup(hwnd: HWND, hit: Hit) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        for (n, label) in [
            "打开\tEnter",
            "打开所在目录\tCtrl+Enter",
            "复制完整路径\tCtrl+C",
        ]
        .iter()
        .enumerate()
        {
            if n == 2 {
                AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            }
            AppendMenuW(menu, MF_STRING, n + 1, to_wide(label).as_ptr());
        }
        let mut pt = mem::zeroed();
        GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        );
        DestroyMenu(menu);
        if let Some(action) =
            [Action::Open, Action::Reveal, Action::Copy].get(cmd.wrapping_sub(1) as usize)
        {
            perform(*action, hit);
        }
    }
}
fn click(hwnd: HWND, msg: u32, pt: POINT) {
    let Some((m, edit)) = with(|p| (p.layout(), p.edit)) else {
        return;
    };
    let inside = |r: RECT| pt_in_rect(r, pt.x, pt.y);
    if let Some(row) = m.row(pt.y) {
        let selected = with(|p| {
            let hit = p.rows.get(row)?.clone();
            // 防止两次点击之间目录变化，导致打开落到同一行的其他文件。
            if msg == WM_LBUTTONDBLCLK && p.selected != Some(p.first + row) {
                return None;
            }
            p.selected = Some(p.first + row);
            p.notice = None;
            Some(hit)
        })
        .flatten();
        if let Some(hit) = selected {
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            match msg {
                WM_RBUTTONUP => popup(hwnd, hit),
                WM_LBUTTONDBLCLK => perform(Action::Open, hit),
                _ => unsafe {
                    SetFocus(edit);
                    SendMessageW(
                        edit,
                        windows_sys::Win32::UI::Controls::EM_SETSEL,
                        -1isize as usize,
                        0,
                    );
                },
            }
        }
        return;
    }
    if msg != WM_LBUTTONDOWN {
        return;
    }
    if inside(m.search) {
        unsafe {
            SetFocus(edit);
        }
        return;
    }
    if inside(m.refresh) {
        request(true);
        return;
    }
    if let Some(i) = m.types.iter().position(|r| inside(*r)) {
        with(|p| p.current.input.kind = TYPES[i].0);
    } else if inside(m.paths) {
        with(|p| p.current.input.paths = !p.current.input.paths);
    } else if let Some(i) = m.columns.iter().position(|r| inside(*r)) {
        with(|p| {
            let col = HEADERS[i].0;
            let desc = match p.current.input.order {
                Some((c, d)) if c == col => !d,
                _ => matches!(col, Column::Modified | Column::Size),
            };
            p.current.input.order = Some((col, desc));
        });
    } else {
        return;
    }
    request(false);
    unsafe {
        SetFocus(edit);
    }
}

pub(crate) fn handle_key(target: HWND, key: u16) -> bool {
    let Some((hwnd, edit)) = with(|p| (p.hwnd, p.edit)) else {
        return false;
    };
    if target != hwnd && target != edit {
        return false;
    }
    let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    match key {
        VK_ESCAPE => close(),
        VK_F5 => request(true),
        VK_F | VK_L if ctrl => unsafe {
            SetFocus(edit);
            SendMessageW(edit, windows_sys::Win32::UI::Controls::EM_SETSEL, 0, -1);
        },
        VK_A if ctrl && target == edit => unsafe {
            SendMessageW(edit, windows_sys::Win32::UI::Controls::EM_SETSEL, 0, -1);
        },
        VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
            with(|p| {
                if p.count == 0 {
                    return;
                }
                let page = p.layout().page();
                let old = p.selected.unwrap_or(p.first);
                let n = match key {
                    VK_UP => old.saturating_sub(1),
                    VK_DOWN => old + 1,
                    VK_PRIOR => old.saturating_sub(page),
                    _ => old + page,
                }
                .min(p.count - 1);
                p.selected = Some(n);
                p.first = p.first.min(n).max((n + 1).saturating_sub(page));
                p.notice = None;
            });
            update(false);
        }
        VK_RETURN | VK_C if key == VK_RETURN || ctrl => {
            if key == VK_C && target == edit {
                let sel = unsafe {
                    SendMessageW(edit, windows_sys::Win32::UI::Controls::EM_GETSEL, 0, 0)
                } as u32;
                if sel & 65535 != sel >> 16 {
                    return false;
                }
            }
            if let Some(hit) = with(|p| p.selected().cloned()).flatten() {
                perform(
                    if key == VK_C {
                        Action::Copy
                    } else if ctrl {
                        Action::Reveal
                    } else {
                        Action::Open
                    },
                    hit,
                )
            }
        }
        _ => return false,
    }
    true
}

fn move_to(p: &mut Window, first: usize, page: usize) {
    p.first = first.min(p.count.saturating_sub(page));
    if p.selected
        .is_some_and(|i| i < p.first || i >= p.first + page)
    {
        p.selected = None
    }
}

fn scroll(lines: isize) {
    with(|p| move_to(p, p.first.saturating_add_signed(lines), p.layout().page()));
    update(false)
}

fn position(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}

fn pointer(hwnd: HWND, msg: u32, pt: POINT) {
    let mut capture = false;
    let mut refresh = false;
    let mut redraw = false;
    let mut forward = false;
    let mut command = None;
    with(|p| {
        let m = p.layout();
        let button = p
            .caption
            .button(m.area.right, pt, p.current.folder().is_some());
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if let Some(cmd) = button {
                    p.caption.pressed = Some(cmd);
                    p.caption.hot = Some(cmd);
                    capture = true;
                    redraw = true;
                } else if let Some(thumb) = p.thumb(&m)
                    && pt.x >= m.area.right - scale(15, p.dpi)
                    && pt.y >= m.top
                    && pt.y < m.end
                {
                    let page = m.page();
                    if pt.y < thumb.top {
                        move_to(p, p.first.saturating_sub(page), page);
                        refresh = true;
                    } else if pt.y >= thumb.bottom {
                        move_to(p, p.first + page, page);
                        refresh = true;
                    } else {
                        p.grip = Some(pt.y - thumb.top);
                        capture = true;
                        redraw = true;
                    }
                } else {
                    forward = true
                }
            }
            WM_MOUSEMOVE if p.grip.is_some() => {
                if let Some(thumb) = p.thumb(&m) {
                    let travel = m.end - m.top - (thumb.bottom - thumb.top);
                    let delta = (pt.y - m.top - p.grip.unwrap()).clamp(0, travel);
                    let first = delta as usize * (p.count - m.page()) / travel as usize;
                    move_to(p, first, m.page());
                    refresh = true;
                }
            }
            WM_MOUSEMOVE | WM_MOUSELEAVE => {
                let next = if msg == WM_MOUSEMOVE { button } else { None };
                if p.caption.hot != next {
                    p.caption.hot = next;
                    redraw = true;
                }
            }
            WM_LBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE => {
                let down = p.caption.pressed.take();
                redraw = down.is_some() || p.grip.is_some();
                p.grip = None;
                if msg == WM_LBUTTONUP && down == button {
                    command = down;
                }
                if msg != WM_LBUTTONUP {
                    p.caption.hot = None;
                }
            }
            _ => {}
        }
    });
    // ReleaseCapture、系统窗口命令都可能同步进入本窗口过程。
    unsafe {
        if forward {
            click(hwnd, msg, pt);
            return;
        }
        if capture {
            SetCapture(hwnd);
        }
        if msg == WM_MOUSEMOVE && redraw {
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
        }
        if matches!(msg, WM_LBUTTONUP | WM_CANCELMODE) && GetCapture() == hwnd {
            ReleaseCapture();
        }
        if refresh {
            update(false)
        } else if redraw {
            InvalidateRect(hwnd, ptr::null(), 0);
        }
        if command == Some(caption::CLEAR_FOLDER) {
            crate::app::post_action(crate::app::AppAction::LaunchTool("file_search".into(), None));
        } else if let Some(mut cmd) = command {
            if cmd == SC_MAXIMIZE && IsZoomed(hwnd) != 0 {
                cmd = SC_RESTORE;
            }
            SendMessageW(hwnd, WM_SYSCOMMAND, cmd as usize, 0);
        }
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            // 使用整块客户区绘制标题栏。最大化时排除系统隐藏的边框，避开任务栏。
            WM_NCCALCSIZE if wp != 0 => {
                if IsZoomed(hwnd) != 0 {
                    let rect = &mut (*(lp as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                    let mut mon: MONITORINFO = mem::zeroed();
                    mon.cbSize = size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST), &mut mon)
                        != 0
                    {
                        *rect = mon.rcWork;
                    }
                }
                return 0;
            }
            WM_NCHITTEST => {
                let mut pt = position(lp);
                ScreenToClient(hwnd, &mut pt);
                return with(|p| {
                    p.caption.hit(
                        p.layout().area,
                        pt,
                        IsZoomed(hwnd) != 0,
                        p.current.folder().is_some(),
                    )
                })
                .unwrap_or(HTCLIENT) as LRESULT;
            }
            WM_NCACTIVATE => return DefWindowProcW(hwnd, msg, wp, -1),
            WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => popup::deactivated(hwnd, lp),
            WM_CLOSE => close(),
            WM_SYSCOMMAND if wp as u32 & 0xfff0 == SC_MINIMIZE => close(),
            WM_ERASEBKGND => return 1,
            WM_CTLCOLOREDIT => {
                SetTextColor(wp as HDC, TEXT_PRIMARY);
                SetBkColor(wp as HDC, BG_SURFACE);
                return GetStockObject(WHITE_BRUSH) as isize;
            }
            WM_GETMINMAXINFO => {
                let min = &mut (*(lp as *mut MINMAXINFO)).ptMinTrackSize;
                let dpi = window_dpi(hwnd);
                min.x = scale(710, dpi);
                min.y = scale(335, dpi);
            }
            WM_SIZE if wp as u32 == SIZE_MINIMIZED => {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            WM_SIZE => arrange(),
            WM_DPICHANGED => {
                let dpi = wp as u16 as u32;
                let caption = Caption::attach(hwnd, dpi);
                if let Some((edit, font, _old)) = with(|p| {
                    p.dpi = dpi;
                    p.caption = caption;
                    let old = mem::replace(&mut p.fonts, FontSet::new(dpi));
                    (p.edit, p.fonts.body, old)
                }) {
                    SendMessageW(edit, WM_SETFONT, font as usize, 1);
                    let rc = *(lp as *const RECT);
                    SetWindowPos(
                        hwnd,
                        ptr::null_mut(),
                        rc.left,
                        rc.top,
                        rc.right - rc.left,
                        rc.bottom - rc.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    arrange();
                }
            }
            WM_COMMAND if (wp >> 16) as u16 == EN_CHANGE as u16 => {
                // 输入一改变就使旧行失效，防止延迟查询期间回车打开上一次的结果。
                with(|p| {
                    p.version = 0;
                    p.loaded = false;
                    p.rows.clear();
                    p.count = 0;
                    p.selected = None;
                    p.status = "正在搜索…".into();
                    p.notice = None;
                });
                InvalidateRect(hwnd, ptr::null(), 0);
                SetTimer(hwnd, DELAY, 90, None);
            }
            WM_TIMER if wp == DELAY => request(false),
            READY => {
                if IsWindowVisible(hwnd) != 0 {
                    update(true)
                }
            }
            WM_MOUSEWHEEL => scroll(-((wp >> 16) as i16 as isize) * 3 / 120),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_MOUSEMOVE | WM_MOUSELEAVE
            | WM_CAPTURECHANGED | WM_CANCELMODE => pointer(hwnd, msg, position(lp)),
            WM_RBUTTONUP => click(hwnd, msg, position(lp)),
            WM_PAINT => {
                let mut ps = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                WINDOW.with_borrow(|p| {
                    if let Some(v) = p {
                        v.paint(dc)
                    }
                });
                EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    0
}

fn create(scope: Scope) -> Result<(), String> {
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            hInstance: module_handle(),
            lpfnWndProc: Some(proc),
            lpszClassName: w!("PanToolsFileSearch"),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let mut pt = mem::zeroed();
        GetCursorPos(&mut pt);
        let hwnd = CreateWindowExW(
            0,
            class.lpszClassName,
            w!("文件搜索"),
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
            return Err("无法创建文件搜索窗口".into());
        }
        let dpi = window_dpi(hwnd);
        let mut w = scale(960, dpi);
        let mut h = scale(590, dpi);
        let mut mon: MONITORINFO = mem::zeroed();
        mon.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mon) != 0 {
            w = w.min(mon.rcWork.right - mon.rcWork.left);
            h = h.min(mon.rcWork.bottom - mon.rcWork.top);
        }
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            w,
            h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        position_on_cursor_monitor(hwnd, w, h, 0.27);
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
            return Err("无法创建文件搜索框".into());
        }
        let fonts = FontSet::new(dpi);
        SendMessageW(edit, WM_SETFONT, fonts.body as usize, 1);
        set_edit_placeholder(
            edit,
            "搜索文件名或路径    例如  *.pdf   或   项目 ext:docx;xlsx",
        );
        let current = match Search::new(hwnd, scope) {
            Ok(s) => s,
            Err(e) => {
                DestroyWindow(hwnd);
                return Err(e);
            }
        };
        WINDOW.replace(Some(Window {
            hwnd,
            edit,
            dpi,
            fonts,
            caption: Caption::attach(hwnd, dpi),
            grip: None,
            loaded: false,
            current,
            version: 0,
            rows: Vec::new(),
            selected: None,
            first: 0,
            count: 0,
            status: String::new(),
            notice: None,
        }));
        arrange();
    }
    Ok(())
}

fn prepare(scope: Scope) -> Result<(), String> {
    let Some((hwnd, edit)) = with(|p| (p.hwnd, p.edit)) else {
        create(scope)?;
        let (edit, text) = with(|p| (p.edit, p.current.input.text.clone())).unwrap();
        if !text.is_empty() {
            set_window_text(edit, &text);
        }
        request(false);
        return Ok(());
    };
    let text = get_window_text(edit);
    let next_text = with(|p| -> Result<_, String> {
        if p.current.scope == scope {
            if p.current.folder().is_none() {
                return Ok(None);
            }
            p.current.input = Input::default();
        } else {
            let old = mem::replace(&mut p.current, Search::new(hwnd, scope)?);
            if p.current.folder().is_some() {
                old.remember(text);
            }
        }
        Ok(Some(p.current.input.text.clone()))
    })
    .unwrap()?;
    if let Some(text) = next_text {
        // 设置文本同步触发 EN_CHANGE，须在释放窗口借用后进行。
        set_window_text(edit, &text);
        request(false);
    }
    Ok(())
}

pub(super) fn show(scope: Scope) -> Result<(), String> {
    prepare(scope)?;
    let (hwnd, edit) = with(|p| (p.hwnd, p.edit)).unwrap();
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(edit);
        SendMessageW(edit, windows_sys::Win32::UI::Controls::EM_SETSEL, 0, -1);
    }
    popup::watch(hwnd);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_keeps_headers_and_controls_separate() {
        for dpi in [96, 120, 144, 192] {
            let s = |n| scale(n, dpi);
            for width in [670, 925, 1400] {
                let m = Layout::new(
                    RECT {
                        left: 0,
                        top: 0,
                        right: s(width),
                        bottom: s(410),
                    },
                    dpi,
                );
                assert!(m.search.right < m.types[0].left && m.types[2].right < m.paths.left);
                assert!(m.paths.right < m.refresh.left);
                assert!(m.columns.iter().all(|c| c.right - c.left > s(80)));
                assert_eq!(m.row(m.top - 1), None);
                assert_eq!(m.row(m.top + m.step), Some(1));
                assert_eq!(m.row(m.end), None);
            }
        }
        assert_eq!(file_size(1536), "1.5 KB");
    }

    fn wait_for_search() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        loop {
            update(true);
            if with(|p| {
                let v = p.current.engine.view();
                p.loaded && v.version == p.version && !v.building
            })
            .unwrap()
            {
                break;
            }
            assert!(now.elapsed() < Duration::from_secs(6));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn temporary_scope_limits_results_and_preserves_regular_search() {
        let root = std::env::current_dir().unwrap();
        let configured = || Scope::Configured(vec![root.join("src/file_search")]);
        let app = root.join("src/app");
        let docs = root.join("docs/07-file-search");
        prepare(configured()).unwrap();
        wait_for_search();
        let regular_released = with(|p| p.current.engine.release_check()).unwrap();
        let edit = with(|p| p.edit).unwrap();
        with(|p| p.current.input.kind = Kind::File);
        // 输入尚在防抖期间时，通过侧键进入另一个未列入普通索引的目录。
        set_window_text(edit, "window.rs");
        prepare(Scope::Folder(app.clone())).unwrap();
        regular_released();
        wait_for_search();
        assert_eq!(get_window_text(edit), "");
        assert_eq!(with(|p| p.current.input.kind), Some(Kind::All));
        assert!(
            with(|p| {
                let view = p.current.engine.view();
                view.rows.iter().all(|h| h.parent().starts_with(&app))
                    && view
                        .rows
                        .iter()
                        .any(|h| h.path() == app.join("ui/main_window.rs"))
            })
            .unwrap()
        );
        set_window_text(edit, "main_window.rs");
        assert!(handle_key(edit, VK_F5));
        wait_for_search();
        assert_eq!(with(|p| p.count), Some(1));
        let temporary_released = with(|p| p.current.engine.release_check()).unwrap();
        prepare(Scope::Folder(docs.clone())).unwrap();
        temporary_released();
        wait_for_search();
        assert!(with(|p| p.count > 0 && p.rows.iter().all(|h| h.parent() == docs)).unwrap());
        prepare(configured()).unwrap();
        wait_for_search();
        assert_eq!(get_window_text(edit), "window.rs");
        assert_eq!(with(|p| p.current.input.kind), Some(Kind::File));
        assert_eq!(
            with(|p| p.selected().unwrap().path()),
            Some(root.join("src/file_search/window.rs"))
        );
        prepare(Scope::Folder(app.clone())).unwrap();
        let temporary_released = with(|p| p.current.engine.release_check()).unwrap();
        assert!(handle_key(edit, VK_ESCAPE));
        assert!(WINDOW.with_borrow(Option::is_none));
        assert_eq!(unsafe { IsWindow(edit) }, 0);
        prepare(configured()).unwrap();
        temporary_released();
        let edit = with(|p| p.edit).unwrap();
        assert_eq!(get_window_text(edit), "window.rs");
        assert!(with(|p| p.current.scope == configured()).unwrap());
        shutdown();

        // 第一次就从目录入口启动时，关闭不会顺带创建一个全盘索引。
        prepare(Scope::Folder(app)).unwrap();
        close();
        assert!(WINDOW.with_borrow(Option::is_none));
    }

    #[test]
    fn close_and_minimize_destroy_window_and_restore_only_regular_input() {
        let root = std::env::current_dir().unwrap().join("src/file_search");
        let configured = || Scope::Configured(vec![root.clone()]);
        prepare(configured()).unwrap();
        wait_for_search();
        let (hwnd, edit, released) = with(|p| {
            p.current.input.kind = Kind::File;
            p.current.input.paths = true;
            p.current.input.order = Some((Column::Name, true));
            (p.hwnd, p.edit, p.current.engine.release_check())
        })
        .unwrap();
        set_window_text(edit, "window.rs");
        unsafe {
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            assert_eq!(IsWindow(hwnd), 0);
            assert_eq!(IsWindow(edit), 0);
        }
        assert!(WINDOW.with_borrow(Option::is_none));
        prepare(configured()).unwrap();
        released();
        wait_for_search();
        let (hwnd, released) = with(|p| {
            assert_eq!(p.current.input.kind, Kind::File);
            assert!(p.current.input.paths);
            assert_eq!(p.current.input.order, Some((Column::Name, true)));
            assert_eq!(p.count, 1);
            assert_eq!(p.selected().unwrap().path(), root.join("window.rs"));
            (p.hwnd, p.current.engine.release_check())
        })
        .unwrap();
        unsafe {
            SendMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0);
            assert_eq!(IsWindow(hwnd), 0);
        }
        released();
        shutdown();
        prepare(configured()).unwrap();
        assert!(
            with(|p| p.current.input.text.is_empty() && p.current.input.kind == Kind::All).unwrap()
        );
        shutdown();
    }

    #[test]
    fn hidden_window_updates_results_and_keeps_stale_rows_inactive() {
        create(Scope::Configured(vec![
            std::env::current_dir().unwrap().join("src"),
        ]))
        .unwrap();
        let (hwnd, edit) = with(|p| (p.hwnd, p.edit)).unwrap();
        request(false);
        wait_for_search();
        assert!(with(|p| p.count > p.rows.len() && !p.rows.is_empty()).unwrap());
        unsafe {
            for kind in [ICON_SMALL, ICON_BIG] {
                assert_ne!(SendMessageW(hwnd, WM_GETICON, kind as usize, 0), 0);
            }
            let mut bounds = mem::zeroed();
            GetWindowRect(hwnd, &mut bounds);
            let area = with(|p| p.layout().area).unwrap();
            assert_eq!(bounds.bottom - bounds.top, area.bottom);
        }
        let end = with(|p| {
            let m = p.layout();
            p.grip = Some(1);
            POINT {
                x: m.area.right - 8,
                y: m.end - 1,
            }
        })
        .unwrap();
        pointer(hwnd, WM_MOUSEMOVE, end);
        pointer(hwnd, WM_CAPTURECHANGED, end);
        assert!(with(|p| p.grip.is_none() && p.first + p.rows.len() == p.count).unwrap());
        scroll(-1000);
        with(|p| p.selected = Some(0));
        assert!(handle_key(edit, VK_DOWN));
        assert_eq!(with(|p| p.selected), Some(Some(1)));
        set_window_text(edit, "main.rs");
        assert!(with(|p| p.selected().is_none()).unwrap());
        request(false);
        wait_for_search();
        assert!(with(|p| p.selected().unwrap().path().ends_with("src/main.rs")).unwrap());
        let r = with(|p| p.layout().types[2]).unwrap();
        click(
            hwnd,
            WM_LBUTTONDOWN,
            POINT {
                x: r.left + 2,
                y: r.top + 1,
            },
        );
        wait_for_search();
        assert_eq!(with(|p| p.count), Some(0));
        shutdown();
    }
}
