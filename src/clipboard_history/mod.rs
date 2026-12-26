mod data;
mod popup;

use crate::app::{config::ToolConfig, module::*};
use data::Entry;
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
    thread,
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

const DEFAULT: usize = 20;
const BUDGET: usize = 96 * 1024 * 1024;
pub(crate) const REFRESH: u32 = WM_APP + 62;

pub struct ClipboardHistory;

impl ToolModule for ClipboardHistory {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "clipboard_history",
            name: "剪贴板",
            description: "最近复制和剪切的内容，点击重新复制",
            keywords: &["历史", "复制", "剪切", "粘贴", "clipboard"],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "",
        }
    }
    fn setting_specs(&self) -> Vec<SettingSpec> {
        vec![SettingSpec {
            key: "limit",
            label: "保留条数（0–100）",
            description: "仅保存在内存中。设为 0 停止记录并清空历史",
            kind: SettingKind::Text { placeholder: "20" },
            default: SettingValue::Text(DEFAULT.to_string()),
        }]
    }
    fn prepare_save(&self, next: &mut ToolConfig, _: &ToolConfig) -> Result<(), String> {
        let n = limit(next).ok_or("保留条数请输入 0 到 100 的整数")?;
        next.settings.insert("limit".into(), n.to_string().into());
        Ok(())
    }
    fn launch(&self, _: &LaunchContext<'_>) -> Result<(), String> {
        popup::toggle()
    }
}

fn limit(cfg: &ToolConfig) -> Option<usize> {
    let raw = cfg.settings.get("limit")?;
    let n = raw.as_str()?.trim().parse::<usize>().ok()?;
    (n <= 100).then_some(n)
}

struct History {
    limit: usize,
    epoch: u64,
    entries: VecDeque<Arc<Entry>>,
}

impl History {
    const fn new() -> Self {
        Self {
            limit: 0,
            epoch: 0,
            entries: VecDeque::new(),
        }
    }
    fn resize(&mut self, limit: usize) {
        self.epoch = self.epoch.wrapping_add(1);
        self.limit = limit;
        self.entries.truncate(limit);
    }
    fn push(&mut self, epoch: u64, entry: Arc<Entry>) {
        if self.limit == 0 || epoch != self.epoch {
            return;
        }
        self.entries
            .retain(|v| v.format != entry.format || v.bytes != entry.bytes);
        self.entries.push_front(entry);
        self.entries.truncate(self.limit);
        let mut total = 0;
        self.entries.retain(|e| {
            total += e.bytes.len();
            total <= BUDGET
        });
    }
}

static HISTORY: Mutex<History> = Mutex::new(History::new());
thread_local! {
    static WORKER: RefCell<Option<SyncSender<u64>>> = const { RefCell::new(None) };
}

fn history() -> std::sync::MutexGuard<'static, History> {
    HISTORY.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn changed() {
    // 队列只保留一次待处理通知，延迟呈现及临时占用不会卡住窗口或钩子。
    WORKER.with_borrow(|tx| {
        if let Some(tx) = tx {
            let _ = tx.try_send(history().epoch);
        }
    });
}

pub fn refresh() {
    popup::refresh()
}

pub fn configure(hwnd: HWND, cfg: &ToolConfig) {
    let n = if cfg.enabled {
        limit(cfg).unwrap_or(DEFAULT)
    } else {
        0
    };
    if n == 0 {
        shutdown(hwnd);
        return;
    }
    history().resize(n);
    popup::refresh();
    if WORKER.with_borrow(Option::is_some) {
        return;
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let dest = hwnd as isize;
    if unsafe { AddClipboardFormatListener(hwnd) } == 0 {
        return;
    }
    let worker = thread::Builder::new()
        .name("clipboard-history".into())
        .spawn(move || {
            while let Ok(epoch) = rx.recv() {
                if history().epoch != epoch {
                    continue;
                }
                if let Some(entry) = data::capture() {
                    history().push(epoch, Arc::new(entry));
                    unsafe {
                        PostMessageW(dest as HWND, REFRESH, 0, 0);
                    }
                }
            }
        });
    if worker.is_ok() {
        WORKER.replace(Some(tx));
    } else {
        unsafe {
            RemoveClipboardFormatListener(hwnd);
        }
    }
}

pub fn shutdown(hwnd: HWND) {
    if WORKER.take().is_some() {
        unsafe {
            RemoveClipboardFormatListener(hwnd);
        }
    }
    history().resize(0);
    popup::close();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_all_limits_and_rejects_invalid_input() {
        let mut cfg = ToolConfig::default();
        for n in 0..=100 {
            cfg.settings.insert("limit".into(), n.to_string().into());
            assert_eq!(limit(&cfg), Some(n));
        }
        for bad in ["", "-1", "1.2", "101"] {
            cfg.settings.insert("limit".into(), bad.into());
            assert!(
                ClipboardHistory
                    .prepare_save(&mut cfg, &ToolConfig::default())
                    .is_err()
            );
        }
    }
    #[test]
    fn deduplicates_promotes_and_clears_without_late_repopulation() {
        let mut store = History::new();
        store.resize(2);
        let epoch = store.epoch;
        for n in [1, 2, 1, 3] {
            store.push(
                epoch,
                Arc::new(Entry {
                    format: 13,
                    bytes: vec![n],
                    kind: "文字",
                    preview: n.to_string(),
                }),
            );
        }
        assert_eq!(
            store.entries.iter().map(|e| e.bytes[0]).collect::<Vec<_>>(),
            [3, 1]
        );
        store.resize(1);
        assert_eq!(store.entries.len(), 1);
        let stale = store.entries[0].clone();
        store.resize(0);
        store.resize(20);
        store.push(epoch, stale);
        assert!(store.entries.is_empty());
    }
}
