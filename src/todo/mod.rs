//! 本地待办。列表、编辑与存储都归主线程，截图识别、划选读取和 AI 请求在后台进行。
mod editor;
mod intake;
mod store;
mod window;

use crate::app::{config::ToolConfig, module::*, tray, ui::show_info_message};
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
    UI::WindowsAndMessaging::{KillTimer, MSG, SetTimer, WM_KEYDOWN},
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
                description: "将选中文字或单张图片带入草稿",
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
        window::show()
    }
}

struct Pending {
    receiver: Receiver<Result<Input, String>>,
    started: Instant,
}

struct Runtime {
    host: HWND,
    path: PathBuf,
    store: Option<Store>,
    reminders: bool,
    show_title: bool,
    last_check: String,
    pending: Option<Pending>,
}

thread_local! {
    static STATE: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

fn with_store<T>(f: impl FnOnce(&mut Store) -> Result<T, String>) -> Result<T, String> {
    STATE.with_borrow_mut(|slot| {
        let rt = slot.as_mut().ok_or("待办管理已停用")?;
        if rt.store.is_none() {
            rt.store = Some(Store::open(rt.path.clone())?);
        }
        f(rt.store.as_mut().unwrap())
    })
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
            path: dir.join("tasks.json"),
            store: None,
            reminders,
            show_title: true,
            last_check: String::new(),
            pending: None,
        });
        rt.reminders = reminders;
        rt.show_title = flag("show_title");
    });
    if reminders && let Err(err) = with_store(|_| Ok(())) {
        tray::notify(host, "无法加载待办提醒", &err);
        return;
    }
    schedule();
}

// 无待提醒事项时不保留宿主计时器。首次启动也检查停机期间错过的到期时间。
fn schedule() {
    STATE.with_borrow_mut(|slot| {
        let Some(rt) = slot else { return };
        rt.last_check.clear();
        unsafe {
            if rt.reminders && rt.store.as_ref().is_some_and(Store::has_pending) {
                SetTimer(rt.host, REMINDER_TIMER, 15_000, None);
            } else {
                KillTimer(rt.host, REMINDER_TIMER);
            }
        }
    });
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
    let message = STATE.with_borrow_mut(|slot| {
        let rt = slot.as_mut()?;
        if !rt.reminders || rt.last_check == now {
            return None;
        }
        rt.last_check = now.to_owned();
        let tasks = rt.store.as_ref()?.due(now);
        (!tasks.is_empty()).then(|| (rt.host, notice(&tasks, rt.show_title)))
    });
    let Some((host, (title, body))) = message else {
        return;
    };
    // 发送时不持有运行时借用。失败后重新读取当前任务与隐私设置，避免推送已删除的内容。
    if !send(host, &title, &body) {
        schedule();
        return;
    }
    if let Err(err) = with_store(|store| store.mark_due(now)) {
        // 不反复弹同一写入错误。再次保存或启用提醒时重新调度。
        unsafe { KillTimer(host, REMINDER_TIMER) };
        send(host, "待办提醒未能保存", &err);
        return;
    }
    schedule();
    window::refresh(None);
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
    window::show()
}

fn draft(input: Option<Input>) -> Result<(), String> {
    if let Some(item) = &input {
        intake::validate(item)?;
    }
    with_store(|_| Ok(()))?;
    editor::show(Task::default(), input)
}

pub(crate) fn from_text(text: String) -> Result<(), String> {
    draft(Some(Input::Text(text)))
}

pub(crate) fn from_image(image: crate::screenshot::recognition::Image) -> Result<(), String> {
    draft(Some(Input::Image(image)))
}

pub(crate) fn capture_selection() -> Result<(), String> {
    capture(intake::selection)
}

fn capture(read: fn() -> Result<Input, String>) -> Result<(), String> {
    if editor::active() {
        return Err("请先保存或取消正在编辑的待办".into());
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
                let _ = tx.send(read());
            })
            .map_err(|_| "无法启动待办导入")?;
        if unsafe { SetTimer(rt.host, INTAKE_TIMER, 60, None) } == 0 {
            return Err("无法启动待办导入计时器".into());
        }
        rt.pending = Some(Pending {
            receiver,
            started: Instant::now(),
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
        rt.pending = None;
        unsafe { KillTimer(rt.host, INTAKE_TIMER) };
        Some(result)
    });
    if let Some(value) = ready
        && let Err(err) = value.and_then(|v| draft(Some(v)))
    {
        show_info_message(std::ptr::null_mut(), "导入待办", &err);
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
    msg.message == WM_KEYDOWN && (editor::handle_key(msg) || window::handle_key(msg))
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
