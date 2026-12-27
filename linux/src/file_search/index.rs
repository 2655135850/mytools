//! 单个后台线程持有索引，GTK 每次只接收当前页。重新选择目录、刷新和关闭都会取消旧枚举。
use super::query::{Column, Input, mask};
use std::{
    ffi::CString,
    fs::{self, File},
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

pub(crate) fn validate_root(root: &Path) -> Result<(), String> {
    if !root.is_absolute()
        || root.components().any(|c| c == Component::ParentDir)
        || root
            .ancestors()
            .any(|path| !path.symlink_metadata().is_ok_and(|m| m.is_dir()))
    {
        return Err("请指定本机绝对目录，不支持链接或上级目录符号".into());
    }
    Ok(())
}

pub(super) const PAGE_SIZE: usize = 150;

#[derive(Clone)]
pub(super) struct Request {
    pub root: PathBuf,
    pub input: Input,
    pub page: usize,
    pub revision: u64,
    pub refresh: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Row {
    pub path: PathBuf,
    pub folder: bool,
    pub size: u64,
    pub modified: i64,
}

struct Item {
    row: Row,
    parent: Arc<str>,
    name: String,
    bits: u64,
}

pub(super) struct Page {
    pub revision: u64,
    pub rows: Vec<Row>,
    pub page: usize,
    pub matched: usize,
    pub status: String,
}

struct Index {
    items: Vec<Item>,
    errors: usize,
    watch: Option<File>,
    incomplete: bool,
}

impl Index {
    fn new() -> Self {
        // inotify 只监听目录项变化，不监视文件正文。关闭 File 即释放本轮全部监听。
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        Self {
            items: Vec::new(),
            errors: 0,
            watch: (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) }),
            incomplete: fd < 0,
        }
    }

    fn observe(&mut self, dir: &Path) {
        if let Some(watch) = &self.watch
            && let Ok(path) = CString::new(dir.as_os_str().as_bytes())
        {
            let flags = libc::IN_CREATE
                | libc::IN_DELETE
                | libc::IN_MOVED_FROM
                | libc::IN_MOVED_TO
                | libc::IN_DELETE_SELF
                | libc::IN_MOVE_SELF
                | libc::IN_ONLYDIR
                | libc::IN_DONT_FOLLOW;
            if unsafe { libc::inotify_add_watch(watch.as_raw_fd(), path.as_ptr(), flags) } < 0 {
                self.incomplete = true;
            }
        }
    }

    fn changed(&mut self) -> bool {
        self.watch
            .as_mut()
            .is_some_and(|f| f.read(&mut [0u8; 4096]).is_ok_and(|n| n > 0))
    }

    fn scan(&mut self, root: &Path, mut poll: impl FnMut(&Self) -> bool) -> Result<(), String> {
        validate_root(root)?;
        let device = root.metadata().map_err(|e| e.to_string())?.dev();
        let mut pending = vec![root.to_owned()];
        let mut check = Instant::now();
        while let Some(dir) = pending.pop() {
            if check.elapsed() >= Duration::from_millis(30) {
                if !poll(self) {
                    return Ok(());
                }
                check = Instant::now();
            }
            if !dir
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.dev() == device)
            {
                self.errors += 1;
                continue;
            }
            self.observe(&dir);
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(error) if dir == root => return Err(format!("无法读取目录：{error}")),
                Err(_) => {
                    self.errors += 1;
                    continue;
                }
            };
            let parent: Arc<str> = dir.to_string_lossy().to_lowercase().into();
            for entry in entries {
                if check.elapsed() >= Duration::from_millis(30) {
                    if !poll(self) {
                        return Ok(());
                    }
                    check = Instant::now();
                }
                let Ok(entry) = entry else {
                    self.errors += 1;
                    continue;
                };
                let Ok(meta) = entry.metadata() else {
                    self.errors += 1;
                    continue;
                };
                if !(meta.is_dir() || meta.is_file()) || meta.dev() != device {
                    continue;
                }
                let path = entry.path();
                if meta.is_dir() {
                    pending.push(path.clone())
                }
                let name = entry.file_name().to_string_lossy().to_lowercase();
                let row = Row {
                    path,
                    folder: meta.is_dir(),
                    size: if meta.is_file() { meta.len() } else { 0 },
                    modified: meta.mtime(),
                };
                self.items.push(Item {
                    row,
                    parent: parent.clone(),
                    bits: mask(&name),
                    name,
                });
            }
        }
        Ok(())
    }

    fn results(&self, req: &Request, scanning: bool) -> Page {
        let mut scratch = String::new();
        let query = req.input.parse();
        let mut matches = self
            .items
            .iter()
            .filter(|it| query.matches(&it.parent, &it.name, it.row.folder, it.bits, &mut scratch))
            .collect::<Vec<_>>();
        let count = matches.len();
        let page = req.page.min(count.saturating_sub(1) / PAGE_SIZE);
        let first = page * PAGE_SIZE;
        let n = PAGE_SIZE.min(count - first);
        if let Some((column, desc)) = req.input.order {
            let compare = |a: &&Item, b: &&Item| {
                let order = match column {
                    Column::Name => a.name.cmp(&b.name),
                    Column::Path => a.parent.cmp(&b.parent),
                    Column::Size => a.row.size.cmp(&b.row.size),
                    Column::Modified => a.row.modified.cmp(&b.row.modified),
                }
                .then_with(|| a.row.path.cmp(&b.row.path));
                if desc { order.reverse() } else { order }
            };
            // 只排序当前页，前后区间用线性时间划分。
            if first > 0 {
                matches.select_nth_unstable_by(first, compare);
            }
            if first + n < count {
                matches[first..].select_nth_unstable_by(n, compare);
            }
            matches[first..first + n].sort_unstable_by(compare);
        }
        let rows = matches[first..first + n]
            .iter()
            .map(|it| it.row.clone())
            .collect();
        let mut status = if scanning {
            format!("已扫描 {} 项…", self.items.len())
        } else {
            format!("已索引 {}", self.items.len())
        };
        if self.errors > 0 {
            status.push_str(&format!(" · 跳过 {} 项", self.errors))
        }
        if self.incomplete {
            status.push_str(" · 部分目录需手动刷新")
        }
        Page {
            revision: req.revision,
            rows,
            page,
            matched: count,
            status,
        }
    }
}

type Output = Arc<Mutex<Option<Page>>>;

pub(super) struct Worker {
    tx: mpsc::Sender<Request>,
    output: Output,
}

impl Worker {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let output = Output::default();
        let target = output.clone();
        std::thread::spawn(move || run(rx, target));
        Self { tx, output }
    }
    pub fn send(&self, req: Request) {
        let _ = self.tx.send(req);
    }
    pub fn take(&self) -> Option<Page> {
        self.output.lock().ok()?.take()
    }
}

fn run(rx: mpsc::Receiver<Request>, output: Output) {
    let Ok(mut req) = rx.recv() else { return };
    let publish = |page| {
        if let Ok(mut target) = output.lock() {
            *target = Some(page)
        }
    };
    'rebuild: loop {
        let mut index = Index::new();
        let root = req.root.clone();
        req.refresh = false;
        let mut restart = false;
        let mut last = Instant::now();
        let result = index.scan(&root, |partial| {
            let mut updated = false;
            loop {
                match rx.try_recv() {
                    Ok(next) => {
                        req = next;
                        updated = true;
                        restart |= req.refresh || req.root != root;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        restart = true;
                        return false;
                    }
                }
            }
            if restart {
                return false;
            }
            if updated || last.elapsed() >= Duration::from_millis(600) {
                publish(partial.results(&req, true));
                last = Instant::now();
            }
            true
        });
        if restart {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Disconnected) => return,
                Ok(next) => req = next,
                _ => {}
            }
            continue;
        }
        loop {
            let mut page = index.results(&req, false);
            if let Err(error) = &result {
                page.status = error.clone();
            }
            publish(page);
            loop {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(next) => {
                        req = next;
                        let mut refresh = req.refresh;
                        while let Ok(next) = rx.try_recv() {
                            refresh |= next.refresh;
                            req = next;
                        }
                        if refresh || req.root != root {
                            continue 'rebuild;
                        }
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if index.changed() {
                            continue 'rebuild;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn worker_switches_queries_and_releases_the_index_on_close() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/file_search");
        let worker = Worker::start();
        let monitor = Arc::downgrade(&worker.output);
        for (revision, text) in [(1, "nomatch"), (2, "file:index ext:rs")] {
            worker.send(Request {
                root: root.clone(),
                input: Input {
                    text: text.into(),
                    ..Input::default()
                },
                page: 0,
                revision,
                refresh: revision == 1,
            });
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(page) = worker.take().filter(|p| p.revision == 2) {
                assert_eq!(page.matched, 1);
                assert_eq!(page.rows[0].path, root.join("index.rs"));
                break;
            }
            assert!(Instant::now() < deadline, "后台检索超时");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(worker);
        while monitor.upgrade().is_some() {
            assert!(Instant::now() < deadline, "窗口关闭后后台线程未释放资源");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn linux_paths_and_paging_sort_all_results() {
        let mut index = Index::new();
        for size in 1..=202 {
            let name = format!("资料{size}.pdf");
            index.items.push(Item {
                row: Row {
                    path: Path::new("/home/user").join(&name),
                    size,
                    modified: 0,
                    folder: false,
                },
                parent: "/home/user".into(),
                bits: mask(&name),
                name,
            });
        }
        let req = Request {
            root: "/home/user".into(),
            input: Input {
                text: "/user/资料 ext:PDF".into(),
                order: Some((Column::Size, true)),
                ..Default::default()
            },
            page: 1,
            refresh: false,
            revision: 1,
        };
        let page = index.results(&req, false);
        assert_eq!(page.matched, 202);
        assert_eq!(page.rows[0].size, 52);
        assert_eq!(page.rows.last().unwrap().size, 1);
    }
    #[test]
    fn scanner_skips_links_and_detects_new_entries() {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("search-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("actual"), "content").unwrap();
        std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();
        let mut index = Index::new();
        index.scan(&root, |_| true).unwrap();
        assert_eq!(index.items.len(), 1);
        assert!(index.scan(&root.join("loop"), |_| true).is_err());
        fs::remove_file(root.join("actual")).unwrap();
        if !index.incomplete {
            assert!(index.changed());
        }
        fs::remove_file(root.join("loop")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
