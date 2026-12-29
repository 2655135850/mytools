use super::{
    Input, Settings,
    files::{self, Batch},
    net::{self, Event, Target, Worker, addresses},
    receive::{Decision, Offer},
};
use crate::app::{
    clipboard,
    theme::*,
    tray,
    ui::{self, popup, to_wide},
};
use std::{
    cell::RefCell,
    net::{IpAddr, Ipv4Addr},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::DataExchange::GetClipboardSequenceNumber,
    UI::{
        Input::KeyboardAndMouse::*,
        Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
        WindowsAndMessaging::*,
    },
};

mod paint;

const W: i32 = 596;
const H: i32 = 520;
const DISMISS: u32 = WM_APP + 180;
const PAGE: usize = 5;
const COMPACT: usize = 3;
const EXPANDED: usize = 7;
const LIST_TOP: i32 = 165;
const ITEM_HEIGHT: i32 = 40;
const BLUE: u32 = rgb(28, 91, 166);
thread_local! {
    static WINDOWS: RefCell<Vec<Window>> = const { RefCell::new(vec![]) };
}

struct Row {
    peer: Target,
    checked: bool,
    status: String,
    cancel: Option<CancellationToken>,
    retry: bool,
    manual: bool,
    confirm_change: bool,
}
enum Content {
    Pending(String),
    Text(String, Option<PathBuf>),
    File(PathBuf),
}
struct Record {
    ip: IpAddr,
    label: String,
    content: Content,
}
struct Window {
    hwnd: HWND,
    edit: HWND,
    dpi: u32,
    fonts: FontSet,
    hits: Vec<(RECT, Action)>,
    cfg: Settings,
    ips: Vec<Ipv4Addr>,
    index: usize,
    port: u16,
    worker: Worker,
    receive: bool,
    pinned: bool,
    ready: bool,
    error: String,
    note: String,
    page: usize,
    batch: Arc<Batch>,
    file_page: usize,
    expanded: bool,
    adding: bool,
    rows: Vec<Row>,
    offer: Option<Offer>,
    history: Vec<Record>,
}
#[derive(Clone)]
enum Action {
    Close,
    Hide,
    Pin,
    NextIp,
    CopyIp,
    Folder,
    Previous,
    Next,
    Add,
    Select(bool),
    Scan,
    Check(usize),
    Run(Option<usize>),
    Cancel(Option<usize>),
    Paste,
    ToggleItem(usize),
    ToggleAllItems,
    Remove(Option<usize>),
    FilePage(bool),
    Expand,
    Answer(String, bool, bool),
    Record(usize),
    LocateMessage(usize),
}
fn find(receive: bool) -> HWND {
    WINDOWS.with(|slot| {
        slot.try_borrow()
            .ok()
            .and_then(|v| v.iter().find(|w| w.receive == receive).map(|w| w.hwnd))
            .unwrap_or_default()
    })
}
fn with(hwnd: HWND, f: impl FnOnce(&mut Window)) {
    WINDOWS.with(|slot| {
        if let Ok(mut list) = slot.try_borrow_mut()
            && let Some(w) = list.iter_mut().find(|w| w.hwnd == hwnd)
        {
            f(w)
        }
    });
}
pub(crate) fn receiving() -> bool {
    !find(true).is_null()
}
pub(crate) fn stop_receiving() {
    close(find(true))
}
pub(super) fn close_sender() {
    close(find(false))
}
pub(super) fn recall_sender() -> bool {
    let hwnd = find(false);
    if hwnd.is_null() {
        return false;
    }
    show(hwnd);
    true
}
fn close(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    popup::unwatch(hwnd);
    let window =
        WINDOWS.with_borrow_mut(|v| v.iter().position(|w| w.hwnd == hwnd).map(|i| v.remove(i)));
    if let Some(mut w) = window {
        w.cancel(None);
        w.worker.retire();
        unsafe {
            DestroyWindow(hwnd);
        }
    }
}
pub(super) fn update_settings(cfg: Settings) {
    with(find(true), |w| {
        w.cfg.auto = cfg.auto;
        if let Some(rx) = &w.worker.local.receiver {
            rx.auto
                .store(cfg.auto, std::sync::atomic::Ordering::Release)
        }
        if w.cfg != cfg {
            w.note = "保存目录、端口和协议在重新打开接收服务后生效".into()
        }
        unsafe {
            InvalidateRect(w.hwnd, null(), 0);
        }
    });
}

pub(super) fn open(cfg: Settings, input: Option<Input>) -> Result<(), String> {
    let receive = input.is_none();
    let existing = find(receive);
    let hwnd = if existing.is_null() {
        create(cfg, input, net::ips())?
    } else {
        // 鼠标菜单明确选取的新内容仍可追加到原窗口。
        if let Some(input) = input {
            with(existing, |w| w.add(Ok(input)))
        }
        existing
    };
    show(hwnd);
    Ok(())
}

fn show(hwnd: HWND) {
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        InvalidateRect(hwnd, null(), 0);
    }
    with(hwnd, |w| w.sync_dismissal());
}

fn hide(hwnd: HWND) {
    popup::unwatch(hwnd);
    let visible = unsafe { ShowWindow(hwnd, SW_HIDE) };
    if visible != 0 {
        with(hwnd, |w| {
            if let Some(o) = &w.offer {
                tray::notify_lan("收到局域网请求", &format!("{} 等待确认", o.ip));
            }
        });
    }
}

fn create(cfg: Settings, input: Option<Input>, ips: Vec<Ipv4Addr>) -> Result<HWND, String> {
    let receive = input.is_none();
    let worker = Worker::start(cfg.clone(), receive, ips.clone())?;
    let class = to_wide("PanTools.LanTransfer");
    let title = to_wide(if receive {
        "局域网接收"
    } else {
        "局域网发送"
    });
    unsafe {
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: ui::module_handle(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | if receive { 0 } else { WS_EX_TOPMOST },
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            W,
            H,
            null_mut(),
            null_mut(),
            wc.hInstance,
            null(),
        );
        if hwnd.is_null() {
            return Err("无法创建传输窗口".into());
        }
        let edit = if !receive {
            // 仅在发送窗接受资源管理器的文件拖放；文件仍需用户确认目标并发送。
            DragAcceptFiles(hwnd, 1);
            for msg in [WM_DROPFILES, 0x0049 /* WM_COPYGLOBALDATA */] {
                ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, null_mut());
            }
            let e = CreateWindowExW(
                0,
                to_wide("EDIT").as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32,
                0,
                0,
                0,
                0,
                hwnd,
                null_mut(),
                wc.hInstance,
                null(),
            );
            if e.is_null() {
                DestroyWindow(hwnd);
                return Err("无法创建 IP 输入框".into());
            }
            e
        } else {
            null_mut()
        };
        let dpi = ui::window_dpi(hwnd);
        let mut window = Window {
            hwnd,
            edit,
            dpi,
            fonts: FontSet::new(dpi),
            hits: vec![],
            cfg,
            ips,
            index: 0,
            port: worker.local.info.port,
            worker,
            receive,
            pinned: false,
            ready: false,
            error: String::new(),
            note: String::new(),
            page: 0,
            batch: Arc::default(),
            file_page: 0,
            expanded: false,
            adding: false,
            rows: vec![],
            offer: None,
            history: vec![],
        };
        window.resize(dpi, None);
        if let Some(input) = input {
            window.add(Ok(input))
        }
        WINDOWS.with_borrow_mut(|v| v.push(window));
        ui::position_on_cursor_monitor(hwnd, scale(W, dpi), scale(H, dpi), 0.20);
        let mut bounds: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut bounds) != 0 {
            with(hwnd, |w| w.resize(ui::window_dpi(hwnd), Some(bounds)));
        }
        ui::apply_dwm_rounded_corners(hwnd);
        if SetTimer(hwnd, 1, 100, None) == 0 {
            close(hwnd);
            return Err("无法启动传输窗口计时器".into());
        }
        Ok(hwnd)
    }
}
fn fit_window(dpi: u32, rect: RECT, work: RECT) -> (u32, i32, i32) {
    let limit = |span: i32, size: i32| (span.max(1) * 96 / size).max(1) as u32;
    let dpi = dpi
        .min(limit(work.right - work.left, W))
        .min(limit(work.bottom - work.top, H));
    let x = rect
        .left
        .clamp(work.left, (work.right - scale(W, dpi)).max(work.left));
    let y = rect
        .top
        .clamp(work.top, (work.bottom - scale(H, dpi)).max(work.top));
    (dpi, x, y)
}

impl Window {
    fn dismiss_action(&self) -> Option<Action> {
        if self.pinned || self.busy() {
            None
        } else if self.receive {
            Some(Action::Hide)
        } else {
            Some(Action::Close)
        }
    }

    fn sync_dismissal(&self) {
        if self.dismiss_action().is_some() {
            popup::watch_with_dismiss(self.hwnd, null_mut(), DISMISS);
        } else {
            popup::unwatch(self.hwnd);
        }
    }

    fn toggle_pin(&mut self) -> Result<(), String> {
        // 发送浮窗本身已置顶。接收窗解钉时恢复原来的普通窗口层级。
        if self.receive {
            let order = if self.pinned {
                HWND_NOTOPMOST
            } else {
                HWND_TOPMOST
            };
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            if unsafe { SetWindowPos(self.hwnd, order, 0, 0, 0, 0, flags) } == 0 {
                return Err("无法切换窗口置顶状态".into());
            }
        }
        self.pinned = !self.pinned;
        self.sync_dismissal();
        Ok(())
    }

    fn resize(&mut self, dpi: u32, suggested: Option<RECT>) {
        unsafe {
            let (mut x, mut y) = (0, 0);
            let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE;
            self.dpi = dpi;
            if let Some(rect) = suggested {
                let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(monitor, &mut info) != 0 {
                    (self.dpi, x, y) = fit_window(dpi, rect, info.rcWork);
                    flags &= !SWP_NOMOVE;
                }
            }
            let fonts = FontSet::new(self.dpi);
            if !self.edit.is_null() {
                // EDIT 不拥有字体。先换入新句柄，再释放旧字体。
                SendMessageW(self.edit, WM_SETFONT, fonts.body as usize, 0);
            }
            self.fonts = fonts;
            self.hits.clear();
            SetWindowPos(
                self.hwnd,
                null_mut(),
                x,
                y,
                scale(W, self.dpi),
                scale(H, self.dpi),
                flags,
            );
            if !self.edit.is_null() {
                self.position_edit();
            }
        }
    }
    fn file_capacity(&self) -> usize {
        if self.expanded { EXPANDED } else { COMPACT }
    }
    fn last_file_page(&self) -> usize {
        self.batch.items.len().saturating_sub(1) / self.file_capacity()
    }
    fn compact_rows(&self) -> usize {
        self.batch.items.len().clamp(1, COMPACT)
    }
    fn devices_top(&self) -> i32 {
        LIST_TOP + ITEM_HEIGHT * self.compact_rows() as i32 + 10
    }
    fn target_capacity(&self) -> usize {
        if self.receive {
            PAGE
        } else {
            PAGE - self.compact_rows()
        }
    }
    fn position_edit(&self) {
        let s = |v| scale(v, self.dpi);
        unsafe {
            if self.expanded {
                if GetFocus() == self.edit {
                    SetFocus(self.hwnd);
                }
                ShowWindow(self.edit, SW_HIDE);
            } else {
                MoveWindow(
                    self.edit,
                    s(31),
                    s(self.devices_top() + 44),
                    s(414),
                    s(34),
                    1,
                );
                ShowWindow(self.edit, SW_SHOWNA);
            }
        }
    }
    fn batch_changed(&mut self) {
        if self.batch.items.len() <= COMPACT {
            self.expanded = false;
        }
        self.file_page = self.file_page.min(self.last_file_page());
        self.page = self.page.min(self.last());
        self.position_edit();
        for row in &mut self.rows {
            if !row.confirm_change {
                row.status = "待发送".into();
            }
            row.retry = false;
        }
    }
    fn locked(&self) -> bool {
        self.adding || self.busy()
    }
    fn busy(&self) -> bool {
        self.rows.iter().any(|r| r.cancel.is_some())
    }
    fn endpoint(&self) -> String {
        self.ips
            .get(self.index)
            .map(|ip| format!("{ip}:{}", self.port))
            .unwrap_or_else(|| "未检测到局域网 IPv4".into())
    }
    fn add(&mut self, input: Result<Input, String>) {
        if !matches!(input, Ok(Input::Empty)) {
            self.add_with(move || input);
        }
    }
    fn add_with(&mut self, read: impl FnOnce() -> Result<Input, String> + Send + 'static) {
        if self.adding || self.busy() {
            self.note = "请等待当前操作结束".into();
            return;
        }
        self.adding = true;
        unsafe {
            InvalidateRect(self.hwnd, null(), 0);
        }
        let mut batch = (*self.batch).clone();
        let tx = self.worker.tx.clone();
        let stop = self.worker.stop.clone();
        self.worker.handle.spawn_blocking(move || {
            if stop.is_cancelled() {
                return;
            }
            let result = read()
                .and_then(|input| batch.append_until(input, &stop))
                .map(|_| batch);
            let _ = tx.send(Event::Added(result));
        });
    }
    fn insert(&mut self, peer: Target, manual: bool) {
        if let Some(i) = self.rows.iter().position(|r| r.peer.addr == peer.addr) {
            let row = &mut self.rows[i];
            if row.cancel.is_some() {
                return;
            }
            if manual {
                // 用户明确重加地址时重新查询证书，自动发现不能替用户确认变更。
                row.peer = peer;
                row.checked = true;
                row.manual = true;
                row.confirm_change = false;
                row.retry = false;
                row.status = "待发送".into();
            } else if row.peer.https && !peer.https {
                // 发现报文不能把已有 HTTPS 目标降级为明文，保持原行不变。
            } else if let Some(previous) = row.peer.pin.as_deref()
                && !peer
                    .pin
                    .as_deref()
                    .is_some_and(|p| previous.eq_ignore_ascii_case(p))
            {
                // 重绘之前，旧设备行不能用于确认新身份或重试。
                self.hits.retain(
                    |(_, a)| !matches!(a, Action::Check(n) | Action::Run(Some(n)) if *n == i),
                );
                row.peer = peer;
                row.checked = false;
                row.retry = false;
                row.confirm_change = true;
                row.status = "指纹已变，请核对后勾选".into();
            } else if !row.checked {
                row.peer = peer;
            }
        } else if self.rows.len() < 256 {
            self.rows.push(Row {
                peer,
                checked: manual,
                status: "待发送".into(),
                cancel: None,
                retry: false,
                manual,
                confirm_change: false,
            });
        } else {
            self.note = "最多 256 个目标".into()
        }
    }
    fn cancel(&mut self, index: Option<usize>) {
        for (i, r) in self.rows.iter_mut().enumerate() {
            if index.is_none_or(|n| i == n)
                && let Some(c) = &r.cancel
            {
                c.cancel();
                r.status = "正在取消".into()
            }
        }
    }
    fn run(&mut self, index: Option<usize>) -> Result<(), String> {
        if self.adding {
            return Err("正在读取，请稍候".into());
        }
        let batch = self.batch.selected_batch().ok_or("请先勾选要发送的内容")?;
        let mut count = 0;
        for (i, r) in self.rows.iter_mut().enumerate() {
            let selected = index.map_or(r.checked, |n| n == i && r.retry);
            if !selected || r.cancel.is_some() || r.confirm_change {
                continue;
            }
            r.cancel = Some(self.worker.start_transfer(r.peer.clone(), batch.clone()));
            r.status = "正在连接".into();
            r.retry = false;
            count += 1;
        }
        if count == 0 {
            return Err("请勾选待发送的目标 IP".into());
        }
        self.sync_dismissal();
        Ok(())
    }
    fn count(&self) -> usize {
        if !self.receive {
            self.rows.len()
        } else if let Some(o) = &self.offer {
            if o.text.is_some() { 1 } else { o.files.len() }
        } else {
            self.history.len()
        }
    }
    fn last(&self) -> usize {
        self.count().saturating_sub(1) / self.target_capacity()
    }
    fn action(&mut self, a: Action) -> Result<(), String> {
        self.note.clear();
        match a {
            Action::Pin => self.toggle_pin()?,
            Action::CopyIp if !self.ips.is_empty() => {
                clipboard::copy_text(self.hwnd, &self.endpoint())?;
                self.note = "已复制本机 IP 和端口".into()
            }
            Action::NextIp => self.index = (self.index + 1) % self.ips.len().max(1),
            Action::Previous => self.page = self.page.saturating_sub(1),
            Action::Next => self.page = (self.page + 1).min(self.last()),
            Action::Select(v) => {
                for row in &mut self.rows {
                    row.checked = v && !row.confirm_change
                }
            }
            Action::Check(i) => {
                if let Some(row) = self.rows.get_mut(i) {
                    if row.confirm_change {
                        row.status = "待发送".into();
                        row.confirm_change = false;
                    }
                    row.checked = !row.checked
                }
            }
            Action::Scan => {
                self.rows.retain(|r| {
                    r.manual || r.checked || r.cancel.is_some() || r.retry || r.confirm_change
                });
                self.worker.refresh();
                self.note.clear();
                self.page = 0;
            }
            Action::Add => {
                for addr in addresses(&ui::get_window_text(self.edit), self.cfg.port)? {
                    self.insert(
                        Target {
                            addr,
                            https: self.cfg.https,
                            pin: None,
                        },
                        true,
                    );
                }
                ui::set_window_text(self.edit, "");
                unsafe {
                    SetFocus(self.hwnd);
                }
                self.page = self.last();
            }
            Action::Paste => {
                let seq = unsafe { GetClipboardSequenceNumber() };
                self.add_with(move || super::input::clipboard_at(seq));
            }
            Action::FilePage(forward) => {
                self.file_page = if forward {
                    (self.file_page + 1).min(self.last_file_page())
                } else {
                    self.file_page.saturating_sub(1)
                };
            }
            Action::Expand => {
                let first = self.file_page * self.file_capacity();
                self.expanded = !self.expanded;
                self.file_page = first / self.file_capacity();
                self.position_edit();
            }
            Action::ToggleItem(_) | Action::ToggleAllItems | Action::Remove(_) if self.locked() => {
                return Err("请等待当前操作结束".into());
            }
            Action::ToggleItem(i) => {
                if let Some(item) = Arc::make_mut(&mut self.batch).items.get_mut(i) {
                    item.checked = !item.checked;
                    self.batch_changed();
                }
            }
            Action::ToggleAllItems => {
                let batch = Arc::make_mut(&mut self.batch);
                let check = !batch.items.iter().all(|item| item.checked);
                for item in &mut batch.items {
                    item.checked = check;
                }
                self.batch_changed();
            }
            Action::Remove(index) => {
                if index.is_none_or(|i| i < self.batch.items.len()) {
                    Arc::make_mut(&mut self.batch).remove(index);
                    self.batch_changed();
                }
            }
            Action::Run(_) if self.expanded => self.action(Action::Expand)?,
            Action::Run(i) => self.run(i)?,
            Action::Cancel(i) => self.cancel(i),
            Action::Folder => {
                std::fs::create_dir_all(&self.cfg.dir).map_err(|e| e.to_string())?;
                ui::open_directory_in_explorer(&self.cfg.dir)?;
            }
            Action::LocateMessage(i) => {
                if let Some(Content::Text(_, Some(p))) = self.history.get(i).map(|r| &r.content) {
                    crate::mouse_actions::reveal(p)?;
                }
            }
            Action::Record(i) => {
                if let Some(r) = self.history.get(i) {
                    match &r.content {
                        Content::File(p) => crate::mouse_actions::reveal(p)?,
                        Content::Text(s, _) => {
                            clipboard::copy_text(self.hwnd, s)?;
                            self.note = "已复制文本".into()
                        }
                        _ => {}
                    }
                }
            }
            Action::Answer(id, yes, copy) => {
                if self.offer.as_ref().is_some_and(|o| o.id == id)
                    && let Some(o) = self.offer.take()
                {
                    let _ = o.answer.send(if copy {
                        Decision::Copy
                    } else if yes {
                        Decision::Accept
                    } else {
                        Decision::Reject
                    });
                    self.page = 0;
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn events(&mut self) {
        let mut dirty = false;
        let mut notice = None;
        for _ in 0..256 {
            let Ok(event) = self.worker.events.try_recv() else {
                break;
            };
            dirty = true;
            match event {
                Event::Ready(port) => {
                    self.ready = true;
                    self.port = port
                }
                Event::Interfaces(ips) => {
                    self.index = self
                        .ips
                        .get(self.index)
                        .and_then(|ip| ips.iter().position(|other| other == ip))
                        .unwrap_or(0);
                    self.ips = ips;
                    self.error.clear();
                }
                Event::Warning(s) => self.error = s,
                Event::Failed(s) => {
                    self.error = s;
                    self.ready = false
                }
                Event::Found(t) => self.insert(t, false),
                Event::Verified(t) => {
                    if let Some(r) = self
                        .rows
                        .iter_mut()
                        .find(|r| r.peer.addr == t.addr && r.cancel.is_some())
                    {
                        r.peer = t;
                    }
                }
                Event::Added(result) => {
                    self.adding = false;
                    match result {
                        Ok(batch) => {
                            let first_new = self.batch.items.len();
                            self.batch = Arc::new(batch);
                            self.file_page = first_new / self.file_capacity();
                            self.note.clear();
                            self.batch_changed();
                        }
                        Err(e) => self.note = e,
                    }
                }
                Event::Sending(addr, status) => {
                    if let Some(r) = self.rows.iter_mut().find(|r| r.peer.addr == addr) {
                        r.status = status
                    }
                }
                Event::Sent(addr, res) => {
                    if let Some(r) = self.rows.iter_mut().find(|r| r.peer.addr == addr) {
                        r.cancel = None;
                        r.retry = res.is_err();
                        r.status = res.unwrap_or_else(|e| e);
                    }
                    if self.dismiss_action().is_some()
                        && unsafe { GetForegroundWindow() } != self.hwnd
                    {
                        popup::watch_background(self.hwnd, DISMISS);
                    } else {
                        self.sync_dismissal();
                    }
                }
                Event::Offer(offer) => {
                    notice = Some(("收到局域网请求", format!("{} 等待确认", offer.ip)));
                    self.offer = Some(offer);
                    self.page = 0;
                }
                Event::Dismiss(id) => {
                    if self.offer.as_ref().is_some_and(|o| o.id == id) {
                        self.offer = None;
                        self.page = 0
                    }
                    self.remove(&id);
                }
                Event::Progress(key, ip, label) => {
                    self.remove(&key);
                    self.history.push(Record {
                        ip,
                        label,
                        content: Content::Pending(key),
                    });
                }
                Event::Received(key, ip, path) => {
                    self.remove(&key);
                    let label = path
                        .strip_prefix(&self.cfg.dir)
                        .unwrap_or(&path)
                        .display()
                        .to_string();
                    self.history.push(Record {
                        ip,
                        label,
                        content: Content::File(path),
                    });
                    notice = Some(("局域网接收完成", format!("已保存来自 {ip} 的文件")));
                }
                Event::Message(ip, text, copy, path) => {
                    if copy {
                        self.note = clipboard::copy_text(self.hwnd, &text)
                            .map_or_else(|e| e, |_| "已接收并复制".into())
                    }
                    self.history.push(Record {
                        ip,
                        label: text
                            .split_whitespace()
                            .take(100)
                            .collect::<Vec<_>>()
                            .join(" "),
                        content: Content::Text(text, path),
                    });
                    notice = Some(("局域网接收完成", format!("收到来自 {ip} 的文本")));
                }
            }
        }
        self.page = self.page.min(self.last());
        if let Some((title, msg)) = notice
            && unsafe { IsWindowVisible(self.hwnd) } == 0
        {
            tray::notify_lan(title, &msg)
        }
        if dirty {
            unsafe {
                InvalidateRect(self.hwnd, null(), 0);
            }
        }
    }
    fn remove(&mut self, key: &str) {
        self.history
            .retain(|r| !matches!(&r.content,Content::Pending(k) if k==key))
    }
}

fn invoke(hwnd: HWND, a: Action) {
    match a {
        Action::Close => close(hwnd),
        Action::Hide => hide(hwnd),
        _ => with(hwnd, |w| {
            if let Err(e) = w.action(a) {
                w.note = e
            }
            unsafe {
                InvalidateRect(hwnd, null(), 0);
            }
        }),
    }
}
pub(crate) fn handle_key(msg: &MSG) -> bool {
    if msg.message != WM_KEYDOWN {
        return false;
    }
    let hwnd = find(false);
    if hwnd.is_null() || msg.hwnd != hwnd && unsafe { GetParent(msg.hwnd) } != hwnd {
        return false;
    }
    match msg.wParam as u16 {
        VK_ESCAPE => close(hwnd),
        VK_RETURN => {
            if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 {
                return false;
            }
            if msg.hwnd == hwnd {
                // 加入 IP 后焦点转到父窗，长按回车产生的重复消息不能触发发送。
                if msg.lParam & (1 << 30) == 0 {
                    invoke(hwnd, Action::Run(None))
                }
            } else if !ui::get_window_text(msg.hwnd).trim().is_empty() {
                invoke(hwnd, Action::Add)
            }
        }
        VK_V if msg.hwnd == hwnd && unsafe { GetKeyState(VK_CONTROL as i32) } < 0 => {
            invoke(hwnd, Action::Paste)
        }
        _ => return false,
    }
    true
}
fn dropped(drop: HDROP) -> Result<Input, String> {
    unsafe {
        let n = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
        if n == 0 || n > files::MAX_FILES as u32 {
            return Err("拖入的文件数量无效".into());
        }
        let mut paths = vec![];
        for i in 0..n {
            let len = DragQueryFileW(drop, i, null_mut(), 0);
            if len == 0 || len > 32768 {
                return Err("文件路径无效".into());
            }
            let mut buf = vec![0; len as usize + 1];
            if DragQueryFileW(drop, i, buf.as_mut_ptr(), len + 1) != len {
                return Err("拖放失败".into());
            }
            paths.push(PathBuf::from(std::ffi::OsString::from_wide(
                &buf[..len as usize],
            )));
        }
        Ok(Input::Files(paths))
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => close(hwnd),
            DISMISS => {
                // 钩子异步投递，消息到达前用户可能刚固定窗口或开始发送。
                let mut action = None;
                with(hwnd, |w| action = w.dismiss_action());
                if let Some(a) = action {
                    invoke(hwnd, a);
                }
            }
            WM_ACTIVATE if wp as u16 == WA_INACTIVE as u16 => popup::deactivated(hwnd, lp),
            WM_ACTIVATE => with(hwnd, |w| w.sync_dismissal()),
            WM_TIMER => with(hwnd, Window::events),
            WM_DPICHANGED => {
                let suggested = (lp as *const RECT).as_ref().copied();
                with(hwnd, |w| w.resize(wp as u16 as u32, suggested));
                InvalidateRect(hwnd, null(), 0);
            }
            WM_DROPFILES if hwnd == find(false) => {
                let input = dropped(wp as HDROP);
                DragFinish(wp as HDROP);
                with(hwnd, |w| w.add(input));
                InvalidateRect(hwnd, null(), 0);
            }
            WM_MOUSEWHEEL => {
                let mut pt = POINT {
                    x: lp as i16 as i32,
                    y: (lp >> 16) as i16 as i32,
                };
                ScreenToClient(hwnd, &mut pt);
                let forward = ((wp >> 16) as i16) < 0;
                let mut files = false;
                with(hwnd, |w| {
                    files = !w.receive && (w.expanded || pt.y < scale(w.devices_top(), w.dpi));
                });
                invoke(
                    hwnd,
                    if files {
                        Action::FilePage(forward)
                    } else if forward {
                        Action::Next
                    } else {
                        Action::Previous
                    },
                );
            }
            WM_LBUTTONDOWN => {
                let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
                let mut action = None;
                with(hwnd, |w| {
                    action = w
                        .hits
                        .iter()
                        .find(|(r, _)| pt_in_rect(*r, x, y))
                        .map(|(_, a)| a.clone())
                });
                if let Some(a) = action {
                    invoke(hwnd, a)
                } else if y < scale(46, ui::window_dpi(hwnd)) {
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                } else {
                    SetFocus(hwnd);
                }
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                with(hwnd, |w| {
                    if let Some(buf) = DoubleBuffer::new(dc, scale(W, w.dpi), scale(H, w.dpi)) {
                        w.paint(buf.hdc);
                        buf.present(dc)
                    } else {
                        w.paint(dc)
                    }
                });
                EndPaint(hwnd, &ps);
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

#[cfg(test)]
mod tests;
