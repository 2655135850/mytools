//! 索引线程持有目录表，初次扫描时并行枚举子目录。界面只复制当前可见的行，查询和排序都不持有窗口锁。
use super::{
    query::{Column, Input, Query, mask},
    watch::{self, Watch},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, mem,
    os::windows::{fs::MetadataExt, io::OwnedHandle},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::HWND,
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub(super) const READY: u32 = WM_APP + 91;
pub(super) struct Entry {
    // 名称集中存放在所属目录的字符串中，避免每个文件再分配两块堆内存。
    offset: u32,
    len: u16,
    folded: u16,
    pub folder: bool,
    pub size: u64,
    pub time: u64,
    bits: u64,
    descend: bool,
}
struct Folder {
    retired: AtomicBool,
    path: PathBuf,
    names: Box<str>,
    items: Box<[Entry]>,
}
impl Folder {
    fn name(&self, item: &Entry) -> &str {
        let start = item.offset as usize;
        &self.names[start..start + item.len as usize]
    }
    fn folded(&self, item: &Entry) -> &str {
        if item.folded == 0 {
            return self.name(item);
        }
        let start = item.offset as usize + item.len as usize;
        &self.names[start..start + item.folded as usize]
    }
}

#[derive(Clone)]
pub(super) struct Hit {
    parent: Arc<Folder>,
    at: usize,
}
impl Hit {
    pub fn item(&self) -> &Entry {
        &self.parent.items[self.at]
    }
    pub fn parent(&self) -> &Path {
        &self.parent.path
    }
    pub fn name(&self) -> &str {
        self.parent.name(self.item())
    }
    fn folded(&self) -> &str {
        self.parent.folded(self.item())
    }
    pub fn path(&self) -> PathBuf {
        self.parent.path.join(self.name())
    }
}

fn read(path: &Path, version: &AtomicU64) -> std::io::Result<Arc<Folder>> {
    if version.load(Ordering::Relaxed) == 0 {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    let mut items = Vec::new();
    let mut names = String::new();
    for file in fs::read_dir(path)?.flatten() {
        if version.load(Ordering::Relaxed) == 0 {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        let Ok(meta) = file.metadata() else { continue };
        let Ok(name) = file.file_name().into_string() else {
            continue;
        };
        let folder = meta.is_dir();
        let key = name.to_lowercase();
        let bits = mask(&key);
        let offset =
            u32::try_from(names.len()).map_err(|_| std::io::Error::other("单个目录文件名过多"))?;
        names.push_str(&name);
        let folded = if key != name {
            names.push_str(&key);
            key.len()
        } else {
            0
        };
        items.push(Entry {
            offset,
            len: name.len() as u16,
            folded: folded as u16,
            bits,
            folder,
            descend: folder && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            size: meta.file_size(),
            time: meta.last_write_time(),
        });
    }
    Ok(Arc::new(Folder {
        retired: AtomicBool::new(false),
        path: path.into(),
        names: names.into_boxed_str(),
        items: items.into_boxed_slice(),
    }))
}

fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

// 仅目录枚举并行执行，最多预取 32 个目录，完成后立即释放读取线程。
type Batch = (PathBuf, std::io::Result<Arc<Folder>>);
struct Readers {
    version: Arc<AtomicU64>,
    send: mpsc::Sender<PathBuf>,
    done: mpsc::Receiver<Batch>,
    pending: usize,
}
impl Readers {
    fn new(version: &Arc<AtomicU64>) -> Self {
        let (send, inbox) = mpsc::channel::<PathBuf>();
        let inbox = Arc::new(Mutex::new(inbox));
        let (out, done) = mpsc::channel();
        let count = thread::available_parallelism()
            .map_or(2, usize::from)
            .min(4);
        for _ in 0..count {
            let inbox = Arc::clone(&inbox);
            let out = out.clone();
            let version = Arc::clone(version);
            let _ = thread::Builder::new()
                .name("file-directory".into())
                .spawn(move || {
                    loop {
                        let task = inbox.lock().unwrap().recv();
                        let Ok(path) = task else { break };
                        // 即使取消也要应答，索引线程可能正在等待这批结果。
                        let result = read(&path, &version);
                        if out.send((path, result)).is_err() {
                            break;
                        }
                    }
                });
        }
        Self {
            version: Arc::clone(version),
            send,
            done,
            pending: 0,
        }
    }
    fn next(&mut self, stack: &mut Vec<PathBuf>) -> Option<Batch> {
        while self.pending < 32
            && let Some(path) = stack.pop()
        {
            if let Err(e) = self.send.send(path) {
                let result = read(&e.0, &self.version);
                return Some((e.0, result));
            }
            self.pending += 1;
        }
        if self.pending == 0 {
            return None;
        }
        self.pending -= 1;
        self.done.recv().ok()
    }
}

#[derive(Default)]
struct Catalog {
    folders: BTreeMap<String, Arc<Folder>>,
    stack: Vec<PathBuf>,
    total: usize,
    skipped: usize,
}

impl Catalog {
    fn remove(&mut self, path: &Path) {
        let name = key(path);
        let prefix = format!("{name}\\");
        let keys: Vec<_> = self
            .folders
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys.into_iter().chain([name]) {
            if let Some(dir) = self.folders.remove(&k) {
                dir.retired.store(true, Ordering::Relaxed);
                self.total -= dir.items.len()
            }
        }
    }

    fn rescan(&mut self, path: PathBuf, version: &AtomicU64) -> Option<Arc<Folder>> {
        if !super::local_folder(&path) {
            self.remove(&path);
            return None;
        }
        let result = read(&path, version);
        if version.load(Ordering::Relaxed) == 0 {
            return None;
        }
        self.insert(path, result, false)
    }

    fn insert(
        &mut self,
        path: PathBuf,
        result: std::io::Result<Arc<Folder>>,
        initial: bool,
    ) -> Option<Arc<Folder>> {
        let id = key(&path);
        if initial && self.folders.contains_key(&id) {
            return None;
        }
        let dir = match result {
            Ok(dir) => dir,
            Err(_) => {
                self.skipped += 1;
                if !initial {
                    self.remove(&path)
                }
                return None;
            }
        };
        let mut previous = BTreeSet::new();
        if let Some(old) = self.folders.insert(id, Arc::clone(&dir)) {
            old.retired.store(true, Ordering::Relaxed);
            self.total -= old.items.len();
            for item in &old.items {
                if item.descend {
                    previous.insert(old.name(item).to_owned());
                }
            }
        }
        self.total += dir.items.len();
        let start = self.stack.len();
        for item in dir.items.iter().rev() {
            if item.descend && !previous.remove(dir.name(item)) {
                self.stack.push(path.join(dir.name(item)));
            }
        }
        // 优先让用户目录和桌面可搜，再继续扫描其余目录。
        if path.parent().is_none()
            || path.ends_with("Users")
            || path.ends_with("用户")
            || path.parent().is_some_and(|p| p.ends_with("Users"))
        {
            self.stack[start..].sort_by_key(|p| match p.file_name().and_then(|n| n.to_str()) {
                Some("Users" | "Desktop") => 4,
                Some("Documents" | "Downloads" | "Pictures") => 3,
                Some("Windows" | "AppData" | "Program Files" | "Program Files (x86)") => 0,
                _ => 1,
            });
        }
        for name in previous {
            self.remove(&path.join(name));
        }
        Some(dir)
    }
}

fn matches(
    dir: &Arc<Folder>,
    path: &str,
    q: &Query,
    rows: &mut Vec<Hit>,
    stale: impl Fn() -> bool,
) {
    let mut scratch = String::new();
    for (at, item) in dir.items.iter().enumerate() {
        if at % 1024 == 0 && stale() {
            break;
        }
        if q.matches(path, dir.folded(item), item.folder, item.bits, &mut scratch) {
            rows.push(Hit {
                parent: Arc::clone(dir),
                at,
            });
        }
    }
}

fn compare(a: &Hit, b: &Hit, (column, desc): (Column, bool)) -> std::cmp::Ordering {
    let (l, r) = (a.item(), b.item());
    let by = match column {
        Column::Name => a.folded().cmp(b.folded()),
        Column::Path => a.parent().as_os_str().cmp(b.parent().as_os_str()),
        Column::Size => l.size.cmp(&r.size),
        Column::Modified => l.time.cmp(&r.time),
    }
    .then_with(|| a.folded().cmp(b.folded()))
    .then_with(|| a.parent().as_os_str().cmp(b.parent().as_os_str()));
    if desc { by.reverse() } else { by }
}

// 按中位数原地分区，避免复制整份结果，并允许关闭或改词后中断大范围排序。
fn sort(rows: &mut [Hit], by: (Column, bool), stale: &impl Fn() -> bool) -> bool {
    if stale() {
        return false;
    }
    let cmp = |a: &Hit, b: &Hit| compare(a, b, by);
    if rows.len() <= 65_536 {
        rows.sort_unstable_by(cmp);
        return true;
    }
    let (left, _, right) = rows.select_nth_unstable_by(rows.len() / 2, cmp);
    sort(left, by, stale) && sort(right, by, stale)
}

// 只对变更目录的新结果排序，再与原有的有序行合并。避免临时文件变化触发全盘重排。
fn merge(mut old: Vec<Hit>, mut fresh: Vec<Hit>, order: Option<(Column, bool)>) -> Vec<Hit> {
    old.retain(|row| !row.parent.retired.load(Ordering::Relaxed));
    let Some(by) = order else {
        old.append(&mut fresh);
        return old;
    };
    if fresh.is_empty() {
        return old;
    }
    let mut result = Vec::with_capacity(old.len() + fresh.len());
    let mut added = fresh.into_iter().peekable();
    for row in old {
        while let Some(next) = added.next_if(|a| compare(a, &row, by).is_lt()) {
            result.push(next)
        }
        result.push(row);
    }
    result.extend(added);
    result
}

#[derive(Default)]
pub(super) struct View {
    pub rows: Vec<Hit>,
    pub total: usize,
    pub building: bool,
    pub skipped: usize,
    pub partial: bool,
    pub version: u64,
}
#[derive(Default)]
struct Control {
    input: Option<Input>,
    reset: bool,
}
struct Shared {
    wake: OwnedHandle,
    // 0 表示已关闭。读取线程只持有这个取消信号，不延长结果集的生命周期。
    version: Arc<AtomicU64>,
    control: Mutex<Control>,
    view: Mutex<View>,
}
pub(super) struct Engine(Arc<Shared>);

impl Engine {
    pub fn new(hwnd: HWND, roots: Vec<PathBuf>) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            wake: watch::event(false).map_err(|_| "无法创建查询事件")?,
            version: Arc::new(AtomicU64::new(1)),
            control: Mutex::default(),
            view: Mutex::default(),
        });
        let task = Arc::clone(&shared);
        let dest = hwnd as isize;
        thread::Builder::new()
            .name("file-index".into())
            .spawn(move || run(&task, dest, &roots))
            .map_err(|_| "无法启动索引线程")?;
        Ok(Self(shared))
    }
    pub fn request(&self, input: Option<Input>, reset: bool) -> u64 {
        let mut c = self.0.control.lock().unwrap();
        c.input = input;
        c.reset |= reset;
        let version = self.0.version.fetch_add(1, Ordering::Relaxed) + 1;
        watch::wake(&self.0.wake);
        version
    }
    pub fn view(&self) -> std::sync::MutexGuard<'_, View> {
        self.0.view.lock().unwrap()
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.0.version.store(0, Ordering::Relaxed);
        watch::wake(&self.0.wake);
    }
}

fn run(shared: &Shared, dest: isize, roots: &[PathBuf]) {
    let mut catalog = Catalog::default();
    let mut readers: Option<Readers> = None;
    let mut watches = Vec::new();
    let mut changed = BTreeSet::new();
    let mut version = 0;
    let mut query = None;
    let mut order = None;
    let mut rebuild = true;
    let mut replace = true;
    let mut last_update = Instant::now();
    let current = || shared.version.load(Ordering::Relaxed);
    loop {
        let next = current();
        if next == 0 {
            return;
        }
        if next != version {
            let mut c = shared.control.lock().unwrap();
            version = next;
            rebuild |= mem::take(&mut c.reset);
            query = c.input.as_ref().map(Input::parse);
            order = c.input.as_ref().and_then(|v| v.order);
            replace = true;
        }
        let stale = || current() != version;
        if rebuild {
            readers = None;
            watches = roots
                .iter()
                .take_while(|_| current() != 0)
                .filter_map(|r| Watch::new(r).ok())
                .collect();
            catalog = Catalog {
                stack: roots.to_vec(),
                ..Default::default()
            };
            changed.clear();
            rebuild = false;
            replace = true;
        }
        watches.retain_mut(|w| match w.collect(&mut changed) {
            Ok(complete) => {
                rebuild |= !complete;
                true
            }
            Err(_) => false,
        });
        if rebuild {
            continue;
        }
        let mut rows = Vec::new();
        let mut delta = false;
        // 首扫期间先累计通知，结束后按父目录合并，避免读到一半重复加入条目。
        if readers.is_none()
            && catalog.stack.is_empty()
            && !changed.is_empty()
            && last_update.elapsed() >= Duration::from_millis(450)
        {
            for path in mem::take(&mut changed) {
                if current() == 0 {
                    return;
                }
                if stale() {
                    changed.insert(path);
                    continue;
                }
                if catalog.folders.contains_key(&key(&path)) {
                    let folder = catalog.rescan(path, &shared.version);
                    if !replace && let Some(q) = &query {
                        delta = true;
                        if let Some(dir) = folder {
                            matches(&dir, &key(&dir.path), q, &mut rows, stale);
                        }
                    }
                }
            }
            last_update = Instant::now();
        }
        if replace && let Some(q) = &query {
            for (id, dir) in &catalog.folders {
                if stale() {
                    break;
                }
                matches(dir, id, q, &mut rows, stale);
            }
        }
        let deadline = Instant::now() + Duration::from_millis(110);
        if readers.is_none() && !catalog.stack.is_empty() && !stale() {
            readers = Some(Readers::new(&shared.version));
        }
        let was_building = readers.is_some();
        while !stale()
            && Instant::now() < deadline
            && let Some(pool) = &mut readers
        {
            let Some((path, result)) = pool.next(&mut catalog.stack) else {
                readers = None;
                break;
            };
            if let Some(dir) = catalog.insert(path, result, true)
                && let Some(q) = &query
            {
                matches(&dir, &key(&dir.path), q, &mut rows, stale);
            }
        }
        if stale() {
            continue;
        }
        let building = readers.is_some();
        if !building && order.is_some() && was_building && !replace && !delta {
            replace = true;
            continue;
        }
        if !building
            && let Some(by) = order
            && !sort(&mut rows, by, &stale)
        {
            continue;
        }
        if delta && !stale() {
            let old = {
                let mut view = shared.view.lock().unwrap();
                // 合并在锁外完成，窗口在此期间继续显示上一页快照。
                view.version = 0;
                mem::take(&mut view.rows)
            };
            rows = merge(old, rows, order);
            replace = true;
        }
        if stale() {
            continue;
        }
        {
            let mut view = shared.view.lock().unwrap();
            if replace {
                mem::swap(&mut view.rows, &mut rows)
            } else {
                view.rows.append(&mut rows)
            }
            view.version = version;
            view.total = catalog.total;
            view.skipped = catalog.skipped;
            view.partial = watches.len() < roots.len();
            view.building = building;
        }
        drop(rows);
        replace = false;
        if dest != 0 && query.is_some() && !stale() {
            unsafe {
                PostMessageW(dest as HWND, READY, 0, 0);
            }
        }
        if !building {
            watch::wait(
                &shared.wake,
                &watches,
                if changed.is_empty() { u32::MAX } else { 450 },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Engine {
        pub(in crate::file_search) fn release_check(&self) -> impl FnOnce() + use<> {
            let engine = Arc::downgrade(&self.0);
            let readers = Arc::downgrade(&self.0.version);
            let folder = self
                .view()
                .rows
                .first()
                .map(|row| Arc::downgrade(&row.parent));
            move || {
                wait_until(|| {
                    engine.strong_count() == 0
                        && readers.strong_count() == 0
                        && folder.as_ref().is_none_or(|v| v.strong_count() == 0)
                })
            }
        }
    }

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !ready() {
            assert!(Instant::now() < deadline, "索引或通知超时");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn large_sort_orders_all_rows_and_checks_for_cancellation_between_runs() {
        let root = std::env::current_dir().unwrap().join("src/file_search");
        let dir = read(&root, &AtomicU64::new(1)).unwrap();
        let mut rows = (0..65_537)
            .map(|i| Hit {
                parent: Arc::clone(&dir),
                at: i % dir.items.len(),
            })
            .collect::<Vec<_>>();
        let order = (Column::Name, true);
        let calls = std::cell::Cell::new(0);
        assert!(!sort(&mut rows, order, &|| {
            calls.set(calls.get() + 1);
            calls.get() == 3
        }));
        assert!(sort(&mut rows, order, &|| false));
        assert!(
            rows.windows(2)
                .all(|p| compare(&p[0], &p[1], order).is_le())
        );
    }

    #[test]
    fn live_updates_rename_subtrees_refresh_and_discard_old_queries() {
        let root = std::env::current_dir()
            .unwrap()
            .join(".dev")
            .join(format!("search-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _clean = Clean(root.clone());
        let engine = Engine::new(std::ptr::null_mut(), vec![root.clone()]).unwrap();
        let v = engine.request(Some(Input::default()), false);
        wait_until(|| {
            let view = engine.view();
            view.version == v && !view.building && !view.partial
        });
        let sub = root.join("资料");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("一号.TXT"), b"one").unwrap();
        fs::write(root.join("two.md"), b"hello").unwrap();
        wait_until(|| engine.view().rows.len() == 3);
        let renamed = root.join("更名");
        fs::rename(&sub, &renamed).unwrap();
        let target = renamed.join("一号.TXT");
        wait_until(|| {
            let view = engine.view();
            view.total == 3 && view.rows.len() == 3 && view.rows.iter().any(|r| r.path() == target)
        });
        for text in ["abc", "folder:", "*.md"] {
            engine.request(
                Some(Input {
                    text: text.into(),
                    ..Default::default()
                }),
                false,
            );
        }
        let v = engine.request(
            Some(Input {
                text: r"更名\ ext:txt".into(),
                ..Default::default()
            }),
            false,
        );
        wait_until(|| {
            let view = engine.view();
            view.version == v && view.rows.len() == 1 && view.rows[0].path() == target
        });
        fs::remove_file(target).unwrap();
        fs::remove_dir(renamed).unwrap();
        wait_until(|| {
            let view = engine.view();
            view.rows.is_empty() && view.total == 1
        });
        fs::write(root.join("新文件.txt"), b"!").unwrap();
        let v = engine.request(
            Some(Input {
                order: Some((Column::Size, true)),
                ..Default::default()
            }),
            true,
        );
        wait_until(|| {
            let view = engine.view();
            view.version == v && !view.building && view.rows.len() == 2
        });
        assert_eq!(engine.view().rows[0].name(), "two.md");
        let child = root.join("items");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("six.dat"), b"123456").unwrap();
        wait_until(|| {
            let v = engine.view();
            v.rows.len() == 4 && v.rows[0].name() == "six.dat"
        });
        fs::remove_file(child.join("six.dat")).unwrap();
        wait_until(|| {
            let v = engine.view();
            v.rows.len() == 3 && v.rows[0].name() == "two.md"
        });
        let released = engine.release_check();
        drop(engine);
        released();
    }
}
