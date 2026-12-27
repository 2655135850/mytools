use super::{
    Input, Settings,
    files::{self, Batch},
    net::{self, Event, Target, Worker},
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
    net::{IpAddr, Ipv4Addr, SocketAddr},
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
fn addresses(text: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let mut out = vec![];
    for s in text
        .split(|c: char| c.is_whitespace() || ",;，；".contains(c))
        .filter(|s| !s.is_empty())
    {
        let addr = s
            .parse::<SocketAddr>()
            .or_else(|_| {
                s.parse::<Ipv4Addr>()
                    .map(|ip| SocketAddr::new(ip.into(), port))
            })
            .map_err(|_| "请输入 IPv4 或 IPv4:端口")?;
        if !net::lan(addr.ip()) || addr.port() == 0 {
            return Err("请输入有效的局域网 IPv4 和端口".into());
        }
        if !out.contains(&addr) {
            out.push(addr)
        }
        if out.len() > 256 {
            return Err("最多添加 256 个目标".into());
        }
    }
    if out.is_empty() {
        return Err("请先输入目标 IP".into());
    }
    Ok(out)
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
                // 发现报文不能把已有 HTTPS 目标降级为明文。
                return;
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
            let token = CancellationToken::new();
            self.worker.transfers.spawn_on(
                super::send::transfer(
                    self.worker.local.clone(),
                    r.peer.clone(),
                    batch.clone(),
                    token.clone(),
                ),
                &self.worker.handle,
            );
            r.cancel = Some(token);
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
                self.add_with(move || files::clipboard_at(seq));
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

struct Canvas<'a> {
    dc: HDC,
    dpi: u32,
    fonts: &'a FontSet,
    hits: Vec<(RECT, Action)>,
}
impl Canvas<'_> {
    fn rect(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        let s = |v| scale(v, self.dpi);
        RECT {
            left: s(x),
            top: s(y),
            right: s(x + w),
            bottom: s(y + h),
        }
    }
    fn label(&self, x: i32, y: i32, width: i32, text: &str, font: HFONT, color: u32) {
        draw_text(
            self.dc,
            text,
            self.rect(x, y, width, 30),
            font,
            color,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
    fn button_face(&mut self, r: RECT, a: Action, primary: bool) -> u32 {
        fill_round_rect(
            self.dc,
            r,
            scale(7, self.dpi),
            if primary { BLUE } else { BG_HOVER },
            None,
        );
        self.hits.push((r, a));
        if primary { ACCENT_TEXT } else { TEXT_PRIMARY }
    }
    fn pin(&mut self, pinned: bool) {
        let ink = self.button_face(self.rect(498, 9, 34, 32), Action::Pin, pinned);
        let radius = scale(2, self.dpi);
        fill_round_rect(self.dc, self.rect(509, 16, 12, 3), radius, ink, None);
        fill_rect(self.dc, self.rect(511, 19, 8, 6), ink);
        fill_round_rect(self.dc, self.rect(507, 25, 16, 3), radius, ink, None);
        fill_rect(self.dc, self.rect(514, 28, 2, 6), ink);
    }
    fn button(&mut self, x: i32, y: i32, width: i32, text: &str, a: Action, primary: bool) {
        let r = self.rect(x, y, width, 32);
        let ink = self.button_face(r, a, primary);
        draw_text(
            self.dc,
            text,
            r,
            self.fonts.body_bold,
            ink,
            DT_CENTER | DT_SINGLELINE | DT_VCENTER,
        );
    }
}
fn category(item: &files::Item) -> (&'static str, u32, u32) {
    let name = &item.meta.file_name;
    let ext = name
        .rsplit_once('.')
        .map_or(String::new(), |(_, s)| s.to_ascii_lowercase());
    let kind = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "heic" | "ico" | "tiff" => "图片",
        "txt" if matches!(item.data, files::Data::Memory(_)) => "文字",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" => "压缩包",
        "txt" | "pdf" | "doc" | "docx" | "md" | "rtf" | "ppt" | "pptx" => "文档",
        "xlsx" | "xls" | "csv" | "ods" => "表格",
        "mp4" | "mov" | "mkv" | "avi" | "webm" => "视频",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => "音频",
        _ => "文件",
    };
    let (bg, ink) = match kind {
        "图片" | "视频" | "音频" => (rgb(242, 238, 255), rgb(112, 77, 174)),
        "表格" | "文字" => (rgb(226, 246, 239), rgb(12, 113, 87)),
        "压缩包" => (rgb(255, 242, 219), rgb(151, 87, 15)),
        _ => (rgb(231, 241, 255), BLUE),
    };
    (kind, bg, ink)
}

impl Canvas<'_> {
    fn check(&self, x: i32, y: i32, checked: bool, mixed: bool, disabled: bool) {
        let color = if disabled { TEXT_MUTED } else { BLUE };
        let r = self.rect(x, y, 15, 15);
        let active = checked || mixed;
        fill_round_rect(
            self.dc,
            r,
            scale(4, self.dpi),
            if active { color } else { BG_SURFACE },
            Some(if active { color } else { TEXT_MUTED }),
        );
        if mixed {
            fill_rect(self.dc, self.rect(x + 3, y + 7, 9, 2), BG_SURFACE);
        } else if checked {
            let s = |n| scale(n, self.dpi);
            for d in 0..s(2) {
                draw_line(
                    self.dc,
                    s(x + 3),
                    s(y + 7) + d,
                    s(x + 6),
                    s(y + 10) + d,
                    BG_SURFACE,
                );
                draw_line(
                    self.dc,
                    s(x + 6),
                    s(y + 10) + d,
                    s(x + 12),
                    s(y + 4) + d,
                    BG_SURFACE,
                );
            }
        }
    }
    fn pager(&mut self, x: i32, y: i32, page: usize, last: usize, files: bool) {
        let prev = if files {
            Action::FilePage(false)
        } else {
            Action::Previous
        };
        let next = if files {
            Action::FilePage(true)
        } else {
            Action::Next
        };
        self.button(x, y, 29, "‹", prev, false);
        draw_text(
            self.dc,
            &format!("{}/{}", page + 1, last + 1),
            self.rect(x + 29, y, 77, 32),
            self.fonts.caption,
            TEXT_SECONDARY,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        self.button(x + 106, y, 29, "›", next, false);
    }
}

impl Window {
    fn paint_files(&self, c: &mut Canvas<'_>) {
        let f = &self.fonts;
        let dc = c.dc;
        let n = self.batch.items.len();
        let (selected, total) = self.batch.selection();
        let locked = self.locked();
        let heading = if self.adding {
            "正在读取…".into()
        } else if n == 0 {
            "发送内容".into()
        } else {
            format!("发送内容  {selected}/{n}  ·  {}", files::size(total))
        };
        c.label(22, 104, 181, &heading, f.body_bold, TEXT_PRIMARY);
        if self.last_file_page() > 0 {
            c.pager(205, 103, self.file_page, self.last_file_page(), true);
        }
        if n > COMPACT {
            c.button(
                346,
                103,
                58,
                if self.expanded { "收起" } else { "展开" },
                Action::Expand,
                false,
            );
        }
        if locked {
            draw_text(
                dc,
                if self.adding {
                    "正在添加"
                } else {
                    "发送中 · 清单已锁定"
                },
                c.rect(410, 103, 164, 32),
                f.caption,
                TEXT_SECONDARY,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );
        } else {
            c.button(412, 103, 61, "粘贴", Action::Paste, false);
            if selected > 0 {
                c.button(481, 103, 93, "移除已选", Action::Remove(None), false);
            } else {
                draw_text(
                    dc,
                    "移除已选",
                    c.rect(481, 103, 93, 32),
                    f.body,
                    TEXT_MUTED,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }
        fill_round_rect(
            dc,
            c.rect(22, 140, 552, 25),
            scale(5, self.dpi),
            BG_HOVER,
            None,
        );
        c.check(
            31,
            145,
            n > 0 && selected == n,
            selected > 0 && selected < n,
            locked || n == 0,
        );
        if n > 0 && !locked {
            c.hits
                .push((c.rect(22, 140, 37, 25), Action::ToggleAllItems));
        }
        c.label(74, 137, 60, "类型", f.caption, TEXT_SECONDARY);
        c.label(133, 137, 255, "名称 / 内容", f.caption, TEXT_SECONDARY);
        c.label(483, 137, 45, "大小", f.caption, TEXT_SECONDARY);
        c.label(539, 137, 35, "移除", f.caption, TEXT_SECONDARY);
        if n == 0 {
            draw_text(
                dc,
                "拖入文件或文件夹，也可粘贴文字、图片",
                c.rect(22, LIST_TOP, 552, ITEM_HEIGHT),
                f.body,
                TEXT_SECONDARY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
        let first = self.file_page * self.file_capacity();
        for (i, item) in self
            .batch
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(self.file_capacity())
        {
            let y = LIST_TOP + (i - first) as i32 * ITEM_HEIGHT;
            let (tag, bg, ink) = category(item);
            c.check(31, y + 12, item.checked, false, locked);
            let badge = c.rect(60, y + 9, 53, 22);
            fill_round_rect(dc, badge, scale(6, self.dpi), bg, None);
            draw_text(
                dc,
                tag,
                badge,
                f.caption,
                ink,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER,
            );
            let flags = DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS;
            let name = item.meta.file_name.rsplit('/').next().unwrap_or_default();
            let color = if item.checked {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            };
            draw_text(
                dc,
                name,
                c.rect(133, y + 1, 281, 21),
                f.body_bold,
                color,
                flags,
            );
            let details = if matches!(item.data, files::Data::File(_)) {
                flags | DT_PATH_ELLIPSIS
            } else {
                flags
            };
            draw_text(
                dc,
                &item.detail,
                c.rect(133, y + 21, 281, 17),
                f.caption,
                TEXT_SECONDARY,
                details,
            );
            draw_text(
                dc,
                &files::size(item.meta.size),
                c.rect(418, y, 90, ITEM_HEIGHT),
                f.body,
                color,
                flags | DT_RIGHT,
            );
            if !locked {
                c.hits
                    .push((c.rect(22, y, 501, ITEM_HEIGHT), Action::ToggleItem(i)));
                c.button(535, y + 4, 32, "×", Action::Remove(Some(i)), false);
            }
            fill_rect(dc, c.rect(22, y + ITEM_HEIGHT - 1, 552, 1), BORDER_LIGHT);
        }
    }

    fn paint_devices(&self, c: &mut Canvas<'_>) {
        let f = &self.fonts;
        let dc = c.dc;
        let top = self.devices_top();
        let count = self.rows.iter().filter(|r| r.checked).count();
        c.label(
            22,
            top,
            151,
            &format!("目标 IP  {count}/{}", self.rows.len()),
            f.body_bold,
            TEXT_PRIMARY,
        );
        if self.last() > 0 {
            c.pager(156, top, self.page, self.last(), false);
        }
        c.button(306, top, 67, "全选", Action::Select(true), false);
        c.button(381, top, 77, "取消选择", Action::Select(false), false);
        c.button(466, top, 108, "刷新扫描", Action::Scan, false);
        fill_round_rect(
            dc,
            c.rect(22, top + 38, 433, 45),
            scale(6, self.dpi),
            BG_SURFACE,
            Some(BORDER_STRONG),
        );
        c.button(465, top + 44, 109, "加入 IP", Action::Add, true);
        let start = self.page * self.target_capacity();
        if self.rows.is_empty() {
            c.label(
                22,
                top + 87,
                548,
                "暂无设备，可手动输入 IP。多个地址用空格、逗号、分号或换行分隔。",
                f.caption,
                TEXT_SECONDARY,
            );
        }
        for (i, r) in self
            .rows
            .iter()
            .enumerate()
            .skip(start)
            .take(self.target_capacity())
        {
            let y = top + 87 + ((i - start) as i32) * 33;
            let rect = c.rect(22, y, 204, 32);
            if r.checked {
                fill_round_rect(dc, rect, scale(5, self.dpi), rgb(237, 245, 255), None)
            }
            c.hits.push((rect, Action::Check(i)));
            c.check(31, y + 8, r.checked, false, false);
            c.label(
                51,
                y,
                176,
                &r.peer.addr.to_string(),
                f.body_bold,
                TEXT_PRIMARY,
            );
            c.label(
                234,
                y,
                48,
                if r.peer.https { "HTTPS" } else { "HTTP" },
                f.badge,
                if r.peer.https {
                    TEXT_SECONDARY
                } else {
                    TEXT_DANGER
                },
            );
            c.label(
                285,
                y,
                213,
                &r.status,
                f.body,
                if r.retry || r.confirm_change {
                    TEXT_DANGER
                } else {
                    TEXT_SECONDARY
                },
            );
            if r.cancel.is_some() {
                c.button(503, y, 71, "取消", Action::Cancel(Some(i)), false)
            } else if r.retry {
                c.button(503, y, 71, "重试", Action::Run(Some(i)), false)
            }
        }
        c.button(22, 468, 118, "全部取消", Action::Cancel(None), false);
        c.button(
            352,
            468,
            222,
            &format!("发送 {} 项到 {count} 个 IP", self.batch.selection().0),
            Action::Run(None),
            true,
        );
    }
}
impl Window {
    fn paint(&mut self, dc: HDC) {
        let f = &self.fonts;
        let mut c = Canvas {
            dc,
            dpi: self.dpi,
            fonts: f,
            hits: vec![],
        };
        unsafe {
            SetBkMode(dc, TRANSPARENT as i32);
        }
        fill_rect(dc, c.rect(0, 0, W, H), BORDER_STRONG);
        fill_rect(dc, c.rect(1, 1, W - 2, H - 2), BG_SURFACE);
        let title = if self.receive {
            "局域网接收"
        } else {
            "局域网发送"
        };
        c.label(22, 10, 120, title, f.title, TEXT_PRIMARY);
        let ok = self.ready && self.error.is_empty();
        let status = if !self.ready {
            "服务未就绪"
        } else if !ok {
            "组播不可用"
        } else if !self.receive {
            "正在发现设备"
        } else if self.cfg.auto {
            "可被扫描 · 自动接收"
        } else {
            "接收服务已开启 · 可被扫描"
        };
        draw_circle(
            dc,
            scale(151, self.dpi),
            scale(25, self.dpi),
            scale(4, self.dpi),
            if ok { STATUS_ON } else { STATUS_OFF },
        );
        c.label(164, 10, 260, status, f.caption, TEXT_SECONDARY);
        c.label(
            433,
            10,
            60,
            if self.cfg.https { "HTTPS" } else { "HTTP" },
            f.caption,
            if self.cfg.https {
                TEXT_SECONDARY
            } else {
                TEXT_DANGER
            },
        );
        c.pin(self.pinned);
        c.button(540, 9, 34, "×", Action::Close, false);
        fill_round_rect(
            dc,
            c.rect(21, 50, 554, 46),
            scale(8, self.dpi),
            rgb(237, 245, 255),
            None,
        );
        c.label(33, 58, 65, "本机 IP", f.body_bold, BLUE);
        c.label(102, 58, 275, &self.endpoint(), f.title, BLUE);
        c.hits.push((c.rect(22, 50, 355, 46), Action::CopyIp));
        if self.ips.len() > 1 {
            c.button(
                380,
                57,
                104,
                &format!("网卡 {}/{} ›", self.index + 1, self.ips.len()),
                Action::NextIp,
                false,
            )
        }
        c.button(494, 57, 70, "复制", Action::CopyIp, false);
        let start = self.page * self.target_capacity();
        if self.receive {
            c.label(
                22,
                109,
                442,
                &format!("保存到  {}", self.cfg.dir.display()),
                f.body,
                TEXT_SECONDARY,
            );
            c.button(470, 108, 104, "打开目录", Action::Folder, false);
            if let Some(o) = &self.offer {
                c.label(
                    22,
                    151,
                    550,
                    &format!(
                        "来自 {}   ·   {}   ·   {}",
                        o.ip,
                        if o.text.is_some() {
                            "文本".into()
                        } else {
                            format!("{} 个文件", o.files.len())
                        },
                        files::size(o.total)
                    ),
                    f.title,
                    TEXT_PRIMARY,
                );
                if let Some(text) = &o.text {
                    draw_text(
                        dc,
                        text,
                        c.rect(25, 195, 545, 176),
                        f.body,
                        TEXT_PRIMARY,
                        DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS,
                    );
                } else {
                    for (i, name) in o.files.iter().skip(start).take(PAGE).enumerate() {
                        c.label(28, 187 + i as i32 * 39, 535, name, f.body, TEXT_PRIMARY)
                    }
                }
                c.button(
                    22,
                    384,
                    84,
                    "接收",
                    Action::Answer(o.id.clone(), true, false),
                    true,
                );
                c.button(
                    116,
                    384,
                    84,
                    "拒绝",
                    Action::Answer(o.id.clone(), false, false),
                    false,
                );
                if o.text.is_some() {
                    c.button(
                        210,
                        384,
                        115,
                        "接收并复制",
                        Action::Answer(o.id.clone(), true, true),
                        false,
                    )
                }
            } else {
                c.label(
                    22,
                    151,
                    360,
                    &format!("本次接收  ·  {} 项", self.history.len()),
                    f.body_bold,
                    TEXT_PRIMARY,
                );
                if self.history.is_empty() {
                    c.label(
                        22,
                        225,
                        545,
                        "等待对方发送，可将上方 IP 和端口提供给对方。",
                        f.body,
                        TEXT_SECONDARY,
                    )
                }
                for (i, r) in self.history.iter().enumerate().rev().skip(start).take(PAGE) {
                    let y = 186 + ((self.history.len() - 1 - i) - start) as i32 * 39;
                    c.label(22, y, 135, &r.ip.to_string(), f.body_bold, TEXT_PRIMARY);
                    let saved = matches!(r.content, Content::Text(_, Some(_)));
                    c.label(
                        159,
                        y,
                        if saved { 226 } else { 322 },
                        &r.label,
                        f.body,
                        TEXT_SECONDARY,
                    );
                    if saved {
                        c.button(393, y, 86, "定位文件", Action::LocateMessage(i), false);
                    }
                    match r.content {
                        Content::File(_) => {
                            c.button(488, y, 86, "定位文件", Action::Record(i), false)
                        }
                        Content::Text(..) => {
                            c.button(488, y, 86, "复制文本", Action::Record(i), false)
                        }
                        _ => {}
                    }
                }
            }
            if self.ready {
                c.button(22, 468, 184, "隐藏到后台继续接收", Action::Hide, false)
            }
            c.button(439, 468, 135, "停止接收", Action::Close, true);
        } else {
            self.paint_files(&mut c);
            if self.expanded {
                c.button(398, 468, 176, "返回选择 IP", Action::Expand, true);
            } else {
                self.paint_devices(&mut c);
            }
        }
        if self.receive && self.last() > 0 {
            c.pager(439, 385, self.page, self.last(), false);
        }
        let note = if self.note.is_empty() || !self.ready {
            &self.error
        } else {
            &self.note
        };
        c.label(
            22,
            if self.receive { 426 } else { 438 },
            552,
            note,
            f.caption,
            if self.error.is_empty() {
                TEXT_SECONDARY
            } else {
                TEXT_DANGER
            },
        );
        self.hits = c.hits;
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

#[test]
fn manual_addresses_validate_the_whole_batch() {
    let result = addresses("192.168.1.1, 10.0.0.2:12;\r\n192.168.1.1 172.20.1.9", 53317).unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].port(), 53317);
    assert_eq!(result[1].port(), 12);
    for input in [
        "",
        "10.1.1.1;example.org",
        "10.1.1.1:0",
        "10.1.1.1:65536",
        "0.0.0.0",
        "224.0.0.167",
    ] {
        assert!(addresses(input, 53317).is_err());
    }
}

#[test]
fn conflicting_port_is_reported_and_stopping_releases_the_listener() {
    let blocker = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = blocker.local_addr().unwrap().port();
    let cfg = Settings {
        port,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let recv = Worker::start(cfg.clone(), true, vec![]).unwrap();
    let wait = std::time::Duration::from_secs(3);
    assert!(
        matches!(recv.events.recv_timeout(wait).unwrap(),Event::Failed(s) if s.contains("占用"))
    );
    drop(recv);
    drop(blocker);
    let recv = Worker::start(cfg, true, vec![]).unwrap();
    assert!(matches!(recv.events.recv_timeout(wait).unwrap(),Event::Ready(p) if p==port));
    drop(recv);
    std::net::TcpListener::bind(("0.0.0.0", port)).unwrap();
}

#[test]
fn pins_and_repeated_launches_preserve_each_window() {
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let recv = create(cfg.clone(), None, vec![]).unwrap();
    let sender = create(cfg.clone(), Some(Input::Empty), vec![]).unwrap();
    let style = |hwnd| unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
    let dismiss = |hwnd| unsafe { SendMessageW(hwnd, DISMISS, 0, 0) };
    let mut batch = Batch::default();
    batch.append(Input::Text("保留此项".into())).unwrap();
    with(sender, |w| {
        w.batch = Arc::new(batch);
        w.action(Action::ToggleItem(0)).unwrap();
    });

    invoke(sender, Action::Pin);
    super::capture_selection().unwrap();
    dismiss(sender);
    assert_eq!(find(false), sender);
    assert!(super::PENDING.with_borrow(Option::is_none));
    assert_ne!(unsafe { IsWindowVisible(sender) }, 0);
    with(sender, |w| {
        assert!(w.pinned && !w.adding);
        assert_eq!(w.batch.items.len(), 1);
        assert_eq!(w.batch.selection().0, 0);
    });
    with(recv, |w| assert!(!w.pinned));
    open(cfg.clone(), None).unwrap();
    invoke(recv, Action::Pin);
    dismiss(recv);
    for hwnd in [sender, recv] {
        assert_ne!(unsafe { IsWindowVisible(hwnd) }, 0);
        assert_ne!(style(hwnd) & WS_EX_TOPMOST, 0);
        assert_ne!(style(hwnd) & WS_EX_TOOLWINDOW, 0);
    }
    let port = WINDOWS.with_borrow(|v| v.iter().find(|w| w.receive).unwrap().port);
    invoke(recv, Action::Hide);
    assert_eq!(unsafe { IsWindowVisible(recv) }, 0);
    open(cfg, None).unwrap();
    assert_eq!(find(true), recv);
    assert_ne!(unsafe { IsWindowVisible(recv) }, 0);
    with(recv, |w| {
        assert_eq!(w.port, port);
        assert!(w.pinned);
    });

    invoke(recv, Action::Pin);
    assert_eq!(style(recv) & WS_EX_TOPMOST, 0);
    dismiss(recv);
    assert_eq!(unsafe { IsWindowVisible(recv) }, 0);
    assert!(receiving());
    invoke(sender, Action::Pin);
    dismiss(sender);
    assert!(find(false).is_null());
    stop_receiving();
    assert!(!receiving());
}

#[test]
fn native_windows_render_at_multiple_dpis_and_honor_dismissal() {
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let recv = create(cfg.clone(), None, vec![]).unwrap();
    let sender = create(cfg, Some(Input::Empty), vec![]).unwrap();
    assert!(receiving());
    let (answer, mut decision) = tokio::sync::oneshot::channel();
    with(recv, |w| {
        w.offer = Some(Offer {
            id: "1".into(),
            ip: Ipv4Addr::LOCALHOST.into(),
            files: vec![],
            total: 3,
            text: Some("abc".into()),
            answer,
        });
    });
    with(sender, |w| {
        ui::set_window_text(w.edit, "192.168.1.1:53317; 10.0.0.2:53317");
        w.action(Action::Add).unwrap();
        assert_eq!(w.rows.len(), 2);
        let mut batch = Batch::default();
        batch
            .append(Input::Files(vec![PathBuf::from("Cargo.toml")]))
            .unwrap();
        batch
            .append(Input::Image(crate::screenshot::recognition::Image {
                width: 2,
                height: 2,
                pixels: vec![255; 16],
            }))
            .unwrap();
        batch
            .append(Input::Text("请核对一下这些资料，明天一起处理。".into()))
            .unwrap();
        batch.append(Input::Text("第四项".into())).unwrap();
        assert_eq!(category(&batch.items[0]).0, "文件");
        assert_eq!(category(&batch.items[1]).0, "图片");
        assert_eq!(category(&batch.items[2]).0, "文字");
        w.batch = Arc::new(batch);
        w.batch_changed();
        w.rows[1].checked = false;
        w.insert(
            Target {
                addr: "192.168.1.2:53317".parse().unwrap(),
                https: true,
                pin: None,
            },
            false,
        );
    });
    for hwnd in [sender, recv] {
        with(hwnd, |w| {
            for dpi in [96, 120, 144, 192] {
                w.resize(dpi, None);
                let screen = unsafe { GetDC(hwnd) };
                let canvas = DoubleBuffer::new(screen, scale(W, dpi), scale(H, dpi)).unwrap();
                unsafe {
                    ReleaseDC(hwnd, screen);
                }
                w.paint(canvas.hdc);
                let pin = w
                    .hits
                    .iter()
                    .find(|(_, a)| matches!(a, Action::Pin))
                    .unwrap()
                    .0;
                let close = w
                    .hits
                    .iter()
                    .find(|(_, a)| matches!(a, Action::Close))
                    .unwrap()
                    .0;
                assert!(
                    pin.right < close.left && pin.top == close.top && pin.bottom == close.bottom
                );
                assert!(w.hits.iter().any(|(_, a)| matches!(a, Action::CopyIp)));
                assert!(w.hits.iter().any(|(_, a)| if w.receive {
                    matches!(a, Action::Answer(_, true, true))
                } else {
                    matches!(a, Action::ToggleItem(0))
                }));
                for (r, _) in &w.hits {
                    assert!(
                        r.left >= 0
                            && r.top >= 0
                            && r.right <= scale(W, dpi)
                            && r.bottom <= scale(H, dpi)
                    );
                }
            }
        });
        if hwnd == sender {
            with(sender, |w| {
                assert_eq!(w.target_capacity(), 2);
                w.action(Action::Next).unwrap();
                w.action(Action::FilePage(true)).unwrap();
                w.action(Action::ToggleItem(1)).unwrap();
                assert_eq!((w.page, w.file_page), (1, 1));
                w.action(Action::Expand).unwrap();
                assert!(w.expanded);
                assert_eq!(w.batch.selection().0, 3);
                assert_eq!(w.batch.selected_batch().unwrap().items.len(), 3);
                assert!(w.rows[0].checked && !w.rows[1].checked);
                w.action(Action::Remove(None)).unwrap();
                assert!(!w.expanded);
                assert_eq!(w.page, 0);
                assert_eq!(w.batch.items[0].meta.file_name, "剪贴板.png");
                assert!(w.batch.selected_batch().is_none());
                w.action(Action::ToggleAllItems).unwrap();
                assert_eq!(w.batch.selection().0, 1);
                w.rows[0].cancel = Some(CancellationToken::new());
                assert!(w.action(Action::Remove(Some(0))).is_err());
                assert!(w.action(Action::ToggleItem(0)).is_err());
                assert_eq!(w.batch.selection().0, 1);
            });
        }
        unsafe {
            SendMessageW(hwnd, DISMISS, 0, 0);
        }
        assert_ne!(unsafe { IsWindow(hwnd) }, 0);
    }
    invoke(recv, Action::Answer("1".into(), true, true));
    assert!(matches!(decision.try_recv(), Ok(Decision::Copy)));
    with(sender, |w| {
        w.rows[0].cancel = None;
        w.action(Action::Remove(Some(0))).unwrap();
        assert_eq!(w.batch.selection(), (0, 0));
        assert!(w.batch.items.is_empty());
    });
    unsafe {
        SendMessageW(sender, DISMISS, 0, 0);
    }
    assert_eq!(unsafe { IsWindow(sender) }, 0);
    stop_receiving();
    assert!(!receiving());
}

#[test]
fn fit_scaled_window_with_negative_monitor_origin() {
    let work = RECT {
        left: -1920,
        right: 0,
        top: 0,
        bottom: 1030,
    };
    let suggested = RECT {
        left: -810,
        right: 233,
        top: 210,
        bottom: 1120,
    };
    for request in [96, 144, 168, 192, 240] {
        let (dpi, x, y) = fit_window(request, suggested, work);
        assert!(dpi <= request && x >= work.left && y >= work.top);
        assert!(x + scale(W, dpi) <= work.right && y + scale(H, dpi) <= work.bottom);
    }
}

#[test]
fn blank_enter_does_not_send_and_new_certificate_needs_confirmation() {
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let hwnd = create(cfg, Some(Input::Empty), vec![]).unwrap();
    let mut key: MSG = unsafe { std::mem::zeroed() };
    key.message = WM_KEYDOWN;
    key.wParam = VK_RETURN as usize;
    let addr = "127.0.0.1:53317".parse().unwrap();
    let peer = |id: &str| Target {
        addr,
        https: true,
        pin: Some(id.repeat(64)),
    };
    with(hwnd, |w| {
        Arc::make_mut(&mut w.batch)
            .append(Input::Text("test".into()))
            .unwrap();
        w.insert(peer("A"), false);
        w.action(Action::Select(true)).unwrap();
        key.hwnd = w.edit;
        ui::set_window_text(w.edit, "  ");
    });
    handle_key(&key);
    key.hwnd = hwnd;
    key.lParam = 1 << 30;
    handle_key(&key);
    with(hwnd, |w| {
        assert!(!w.busy());
        w.rows[0].retry = true;
        w.insert(peer("a"), false);
        assert!(w.rows[0].checked && w.rows[0].retry);
        w.insert(peer("B"), false);
        assert!(!w.rows[0].checked && !w.rows[0].retry);
        assert!(w.run(Some(0)).is_err());
        w.batch_changed();
        assert!(w.rows[0].status.contains("指纹已变"));
        w.action(Action::Scan).unwrap();
        w.action(Action::Select(true)).unwrap();
        assert!(!w.rows[0].checked);
        w.action(Action::Check(0)).unwrap();
        assert!(w.rows[0].checked);
        assert_eq!(w.rows[0].peer.pin, peer("B").pin);
        w.insert(
            Target {
                addr,
                https: false,
                pin: None,
            },
            false,
        );
        assert!(w.rows[0].peer.https);
        w.insert(
            Target {
                addr,
                https: true,
                pin: None,
            },
            true,
        );
        assert!(w.rows[0].checked && w.rows[0].peer.pin.is_none());
    });
    close(hwnd);
}

#[test]
fn closing_does_not_join_a_blocked_import_on_the_ui_thread() {
    use std::{sync::mpsc, time::Duration};
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let hwnd = create(cfg, Some(Input::Empty), vec![]).unwrap();
    let (start, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    with(hwnd, |w| {
        w.add_with(move || {
            start.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(3));
            Ok(Input::Empty)
        })
    });
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    close(hwnd);
    assert!(release.send(()).is_ok());
    net::finish_shutdown();
}
