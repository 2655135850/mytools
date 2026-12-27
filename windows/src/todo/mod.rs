//! 本地待办。列表、编辑与存储都归主线程，图片解码、划选读取和 AI 请求在后台进行。
mod chrome;
mod due;
mod editor;
mod intake;
mod store;
mod window;

use crate::app::{config::ToolConfig, module::*, tray, ui::show_info_message};
pub(crate) use chrome::icon as create_icon;
use intake::Input;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Instant,
};
use store::{Store, Task};
use windows_sys::Win32::{
    Foundation::HWND,
    System::DataExchange::GetClipboardSequenceNumber,
    UI::WindowsAndMessaging::{
        GetForegroundWindow, KillTimer, MSG, SetTimer, WM_KEYDOWN, WM_SYSKEYDOWN,
    },
};

const REMINDER_TIMER: usize = 9101;
const INTAKE_TIMER: usize = 9102;

pub(crate) struct Todo;

fn activate(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    unsafe {
        // 隐藏启动时，系统可能用启动参数覆盖进程第一次 ShowWindow 的显示方式。
        ShowWindow(hwnd, SW_SHOW);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}

impl ToolModule for Todo {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "todo",
            name: "待办管理",
            description: "搜索、记录和提醒待办，支持划选、截图与 AI 整理",
            keywords: &[
                "todo",
                "待办",
                "代办",
                "任务",
                "待回复",
                "提醒",
                "daiban",
                "dbgl",
            ],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "",
        }
    }

    fn setting_specs(&self) -> Vec<SettingSpec> {
        vec![
            SettingSpec {
                key: "selection_hotkey",
                label: "划选建待办",
                description: "将选中文字或多张本机图片带入草稿",
                kind: SettingKind::Hotkey { allow_mouse: true },
                default: SettingValue::Hotkey(String::new()),
            },
            SettingSpec {
                key: "reminders",
                label: "到期提醒",
                description: "通过 Windows 通知提醒，点击打开待办管理",
                kind: SettingKind::Toggle,
                default: SettingValue::Bool(true),
            },
            SettingSpec {
                key: "show_title",
                label: "提醒显示标题",
                description: "关闭后仅显示到期待办数量",
                kind: SettingKind::Toggle,
                default: SettingValue::Bool(true),
            },
        ]
    }

    fn launch(&self, _: &LaunchContext<'_>) -> Result<(), String> {
        with_store(|_| Ok(()))?;
        window::show().inspect_err(|_| release_idle_store())
    }
}

struct Pending {
    receiver: Receiver<Result<Input, String>>,
    started: Instant,
    origin: HWND,
    from_list: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Ready,
    Checking,
    ReadFailed,
    WriteFailed,
}

struct Runtime {
    host: HWND,
    path: PathBuf,
    store: Option<Store>,
    reminders: bool,
    show_title: bool,
    next_due: Option<String>,
    delivery: Delivery,
    pending: Option<Pending>,
}

thread_local! {
    static STATE: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

impl Runtime {
    fn arm(&self, delay: Option<u32>) {
        if self.delivery == Delivery::Checking {
            return;
        }
        let wait = match self.next_due.as_deref() {
            _ if !self.reminders => None,
            _ if self.delivery == Delivery::ReadFailed => Some(delay.unwrap_or(60_000)),
            Some(due) => Some(delay.unwrap_or_else(|| store::reminder_delay_ms(due))),
            None => None,
        };
        unsafe {
            if let Some(ms) = wait {
                SetTimer(self.host, REMINDER_TIMER, ms, None);
            } else {
                KillTimer(self.host, REMINDER_TIMER);
            }
        }
    }

    fn reschedule(&mut self, delay: Option<u32>) {
        self.next_due = self
            .store
            .as_ref()
            .filter(|_| self.reminders)
            .and_then(Store::next_reminder)
            .map(str::to_owned);
        self.arm(delay);
    }
}

// 窗口已关闭或列表最小化后只保留下次提醒时间。通知被系统接受前保留读取时的原数据。
fn release_idle_store() {
    if !window::needs_store() && !editor::active() {
        STATE.with_borrow_mut(|slot| {
            if let Some(rt) = slot
                && rt.delivery != Delivery::Checking
            {
                rt.store = None;
            }
        });
    }
}

fn with_store<T>(f: impl FnOnce(&mut Store) -> Result<T, String>) -> Result<T, String> {
    STATE.with_borrow_mut(|slot| {
        let rt = slot.as_mut().ok_or("待办管理已停用")?;
        if rt.store.is_none() {
            rt.store = Some(Store::open(rt.path.clone())?);
            if matches!(rt.delivery, Delivery::Ready | Delivery::ReadFailed) {
                rt.delivery = Delivery::Ready;
                rt.reschedule(None);
            }
        }
        f(rt.store.as_mut().unwrap())
    })
}

pub(crate) fn data_path(dir: &Path) -> PathBuf {
    dir.join("tasks.json")
}

pub(crate) fn configure(host: HWND, dir: &Path, config: &ToolConfig) {
    if !config.enabled {
        shutdown();
        return;
    }
    let flag = |key| {
        config
            .settings
            .get(key)
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    };
    let reminders = flag("reminders");
    STATE.with_borrow_mut(|slot| {
        let rt = slot.get_or_insert_with(|| Runtime {
            host,
            path: data_path(dir),
            store: None,
            reminders,
            show_title: true,
            next_due: None,
            delivery: Delivery::Ready,
            pending: None,
        });
        rt.reminders = reminders;
        rt.show_title = flag("show_title");
        if rt.delivery != Delivery::Checking {
            rt.delivery = Delivery::Ready;
        }
        if !reminders || rt.store.is_some() {
            rt.reschedule(None);
        }
    });
    if reminders && let Err(err) = with_store(|_| Ok(())) {
        STATE.with_borrow_mut(|slot| {
            if let Some(rt) = slot {
                rt.delivery = Delivery::ReadFailed;
                rt.arm(None);
            }
        });
        tray::notify(host, "无法加载待办提醒", &err);
    }
    release_idle_store();
}

fn schedule() {
    STATE.with_borrow_mut(|slot| {
        if let Some(rt) = slot {
            if rt.delivery != Delivery::Checking {
                rt.delivery = Delivery::Ready;
            }
            rt.reschedule(None);
        }
    });
    release_idle_store();
}

pub(crate) fn clock_changed() {
    // 系统调时和恢复广播可能重入，留到计时消息再读取任务和投递提醒。
    STATE.with(|slot| {
        if let Ok(rt) = slot.try_borrow()
            && let Some(rt) = rt.as_ref()
        {
            rt.arm(Some(100));
        }
    });
    window::clock_changed();
}

fn notice(tasks: &[&Task], show_title: bool) -> (String, String) {
    let title = format!("{} 项待办到期", tasks.len());
    let body = if show_title {
        tasks
            .iter()
            .take(3)
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>()
            .join(" · ")
    } else {
        "点击查看待办列表".into()
    };
    (title, body)
}

fn check_due(now: &str, send: impl Fn(HWND, &str, &str) -> bool) {
    let ready = STATE.with_borrow_mut(|slot| {
        let rt = slot.as_mut()?;
        if !rt.reminders || matches!(rt.delivery, Delivery::Checking | Delivery::WriteFailed) {
            return None;
        }
        let read_failed = rt.delivery == Delivery::ReadFailed;
        if !read_failed && rt.next_due.as_deref()? > now {
            // 整点校时、时钟回拨或过期的计时消息，不访问磁盘。
            rt.arm(None);
            return None;
        }
        rt.delivery = Delivery::Checking;
        unsafe { KillTimer(rt.host, REMINDER_TIMER) };
        Some((rt.host, rt.show_title, read_failed))
    });
    let Some((host, show_title, read_failed)) = ready else {
        return;
    };
    let message = with_store(|store| {
        let tasks = store.due(now);
        Ok((!tasks.is_empty()).then(|| notice(&tasks, show_title)))
    });
    // 系统通知可能重入宿主。投递失败不记已提醒，重试时重新读取任务和隐私设置。
    let mut write_error = None;
    let (delivery, retry) = match message {
        Err(err) => {
            if !read_failed {
                send(host, "无法加载待办提醒", &err);
            }
            (Delivery::ReadFailed, None)
        }
        Ok(Some((title, body))) if !send(host, &title, &body) => (Delivery::Ready, Some(15_000)),
        Ok(Some(_)) => {
            if let Err(err) = with_store(|store| store.mark_due(now)) {
                write_error = Some(err);
                (Delivery::WriteFailed, None)
            } else {
                (Delivery::Ready, None)
            }
        }
        Ok(None) => (Delivery::Ready, None),
    };
    STATE.with_borrow_mut(|slot| {
        let Some(rt) = slot.as_mut().filter(|rt| rt.delivery == Delivery::Checking) else {
            return;
        };
        rt.delivery = delivery;
        if delivery == Delivery::WriteFailed {
            // 已显示通知但回写失败，等用户再次保存或启用提醒，避免同一提示反复弹出。
            rt.next_due = None;
        } else {
            rt.reschedule(retry);
        }
    });
    release_idle_store();
    if let Some(err) = write_error {
        send(host, "待办提醒未能保存", &err);
    }
}

fn save(task: Task) -> Result<u64, String> {
    let new = task.id == 0;
    let id = with_store(|store| store.save(task))?;
    schedule();
    if new {
        window::show_all(Some(id));
    } else {
        window::refresh(Some(id));
    }
    Ok(id)
}

pub(crate) fn open_reminders() -> Result<(), String> {
    with_store(|_| Ok(()))?;
    window::show_all(None);
    window::show().inspect_err(|_| release_idle_store())
}

fn draft(input: Option<Input>) -> Result<(), String> {
    if let Some(item) = &input {
        intake::validate(item)?;
    }
    with_store(|_| Ok(()))?;
    editor::show(Task::default(), input).inspect_err(|_| release_idle_store())
}

pub(crate) fn from_text(text: String) -> Result<(), String> {
    draft(Some(Input::text(text)))
}

pub(crate) fn from_image(image: crate::screenshot::recognition::Image) -> Result<(), String> {
    draft(Some(Input::image(image)))
}

pub(crate) fn capture_selection() -> Result<(), String> {
    capture(None)
}

fn capture_clipboard() -> Result<(), String> {
    let sequence = unsafe { GetClipboardSequenceNumber() };
    if editor::active() {
        editor::resume_and_paste(sequence);
        return Ok(());
    }
    capture(Some(sequence))
}

fn cancel_clipboard() {
    STATE.with_borrow_mut(|slot| {
        if let Some(rt) = slot
            && rt.pending.as_ref().is_some_and(|p| p.from_list)
        {
            rt.pending = None;
            unsafe { KillTimer(rt.host, INTAKE_TIMER) };
        }
    });
}

fn capture(sequence: Option<u32>) -> Result<(), String> {
    let origin = unsafe { GetForegroundWindow() } as isize;
    if origin == 0 {
        return Err("请先选择要导入的内容".into());
    }
    STATE.with_borrow_mut(|slot| {
        let rt = slot.as_mut().ok_or("待办管理已停用")?;
        if rt.pending.is_some() {
            return Err("正在读取上一条内容".into());
        }
        let (tx, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("todo-import".into())
            .spawn(move || {
                let input = match sequence {
                    Some(seq) => intake::clipboard_at(seq),
                    None if unsafe { GetForegroundWindow() } as isize == origin => {
                        intake::selection()
                    }
                    None => Err("前台窗口已改变，请重新选择".into()),
                };
                let _ = tx.send(input);
            })
            .map_err(|_| "无法启动待办导入")?;
        if unsafe { SetTimer(rt.host, INTAKE_TIMER, 60, None) } == 0 {
            return Err("无法启动待办导入计时器".into());
        }
        rt.pending = Some(Pending {
            receiver,
            started: Instant::now(),
            origin: origin as HWND,
            from_list: sequence.is_some(),
        });
        Ok(())
    })
}

fn receive_input() {
    let ready = STATE.with_borrow_mut(|slot| {
        let rt = slot.as_mut()?;
        let pending = rt.pending.as_ref()?;
        let result = match pending.receiver.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) if pending.started.elapsed().as_secs() < 10 => return None,
            Err(_) => Err("未能读取内容，请稍后重试".into()),
        };
        let (origin, from_list) = (pending.origin, pending.from_list);
        rt.pending = None;
        unsafe { KillTimer(rt.host, INTAKE_TIMER) };
        Some((result, origin, from_list))
    });
    let Some((value, origin, from_list)) = ready else {
        return;
    };
    // 大图解码或读取选区期间切走，不再弹出编辑器抢焦点。
    if unsafe { GetForegroundWindow() } != origin || from_list && window::hwnd() != origin {
        return;
    }
    if let Err(err) = value.and_then(|v| draft(Some(v))) {
        if from_list {
            window::show_error(err);
        } else {
            show_info_message(std::ptr::null_mut(), "导入待办", &err);
        }
    }
}

pub(crate) fn timer(id: usize) -> bool {
    match id {
        REMINDER_TIMER => check_due(&store::now(), tray::notify),
        INTAKE_TIMER => receive_input(),
        _ => return false,
    }
    true
}

pub(crate) fn handle_key(msg: &MSG) -> bool {
    match msg.message {
        WM_KEYDOWN => editor::handle_key(msg) || window::handle_key(msg),
        WM_SYSKEYDOWN => window::handle_key(msg),
        _ => false,
    }
}

pub(crate) fn shutdown() {
    if let Some(rt) = STATE.take() {
        unsafe {
            KillTimer(rt.host, REMINDER_TIMER);
            KillTimer(rt.host, INTAKE_TIMER);
        }
        window::close();
        editor::close();
    }
}

#[test]
fn reminder_limits_visible_details_and_honors_privacy() {
    let items: Vec<_> = ["甲", "乙", "丙", "丁"]
        .into_iter()
        .map(|s| Task {
            title: s.into(),
            notes: "私有原文".into(),
            ..Default::default()
        })
        .collect();
    let items = items.iter().collect::<Vec<_>>();
    assert_eq!(
        notice(&items, true),
        ("4 项待办到期".into(), "甲 · 乙 · 丙".into())
    );
    assert_eq!(notice(&items, false).1, "点击查看待办列表");
}
