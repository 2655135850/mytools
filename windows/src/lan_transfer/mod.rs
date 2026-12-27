//! 局域网发送与按需接收。全局热键的前台快照在显示浮窗前读取。
mod files;
mod input;
mod net;
mod receive;
mod send;
mod storage;
mod tls;
mod window;

use crate::app::{
    self,
    config::{ToolConfig, known_folder},
    module::*,
};
pub(crate) use files::Input;
use std::{cell::RefCell, path::PathBuf, sync::mpsc, time::Instant};
pub(crate) use window::{handle_key, receiving, stop_receiving};
use windows_sys::Win32::{
    Foundation::HWND,
    System::DataExchange::GetClipboardSequenceNumber,
    UI::{Shell::FOLDERID_Downloads, WindowsAndMessaging::*},
};

pub struct LanTransfer;
impl ToolModule for LanTransfer {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "lan_transfer",
            name: "局域网传输",
            description: "按 IP 批量发送，启动接收服务后可被发现",
            keywords: &[
                "局域网接收",
                "局域网发送",
                "LocalSend",
                "传文件",
                "juyuwang",
                "lan",
            ],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "",
        }
    }
    fn setting_specs(&self) -> Vec<SettingSpec> {
        vec![
            SettingSpec {
                key: "send_hotkey",
                label: "选中快速发送",
                description: "优先读取选区，其次为剪贴板，留空不绑定",
                kind: SettingKind::Hotkey { allow_mouse: true },
                default: SettingValue::Hotkey(String::new()),
            },
            SettingSpec {
                key: "port",
                label: "发现与接收端口",
                description: "与对方保持一致，修改后重新打开传输窗口生效",
                kind: SettingKind::Text {
                    placeholder: "53317",
                },
                default: SettingValue::Text("53317".into()),
            },
            SettingSpec {
                key: "save_dir",
                label: "保存目录",
                description: "留空使用系统下载目录",
                kind: SettingKind::Text {
                    placeholder: "本机绝对路径",
                },
                default: SettingValue::Text(String::new()),
            },
            SettingSpec {
                key: "auto_accept",
                label: "自动接收",
                description: "跳过确认并保存文件，请仅在可信网络开启",
                kind: SettingKind::Toggle,
                default: SettingValue::Bool(false),
            },
            SettingSpec {
                key: "use_https",
                label: "使用 HTTPS",
                description: "关闭后使用明文 HTTP，手动添加的 IP 也使用此设置",
                kind: SettingKind::Toggle,
                default: SettingValue::Bool(true),
            },
        ]
    }
    fn prepare_save(&self, next: &mut ToolConfig, _: &ToolConfig) -> Result<(), String> {
        Settings::read(next).map(|_| ())
    }
    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String> {
        window::open(Settings::read(ctx.tool_config)?, None)
    }
}

#[derive(Clone, PartialEq)]
struct Settings {
    port: u16,
    dir: PathBuf,
    auto: bool,
    https: bool,
}
impl Settings {
    fn read(c: &ToolConfig) -> Result<Self, String> {
        let text = |k: &str| c.settings.get(k).and_then(|v| v.as_str()).map(str::trim);
        let port = text("port")
            .unwrap_or("53317")
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or("端口应为 1 至 65535")?;
        let dir = match text("save_dir").unwrap_or_default() {
            "" => known_folder(&FOLDERID_Downloads, "系统下载目录")?,
            s => {
                let path = PathBuf::from(s);
                if !path.is_absolute()
                    || !matches!(s.as_bytes().get(1), Some(b':'))
                    || path.is_file()
                {
                    return Err("请填写本机目录的绝对路径".into());
                }
                path
            }
        };
        let flag = |k: &str, default| {
            c.settings
                .get(k)
                .and_then(|v| v.as_bool())
                .unwrap_or(default)
        };
        Ok(Self {
            port,
            dir,
            auto: flag("auto_accept", false),
            https: flag("use_https", true),
        })
    }
}
pub(crate) fn send(input: Input) -> Result<(), String> {
    let cfg = app::tool_config("lan_transfer")
        .filter(|c| c.enabled)
        .ok_or("局域网传输已停用")?;
    window::open(Settings::read(&cfg)?, Some(input))
}

const TIMER: usize = 9201;
struct Capture {
    origin: HWND,
    started: Instant,
    rx: mpsc::Receiver<Input>,
}
thread_local! {
    static PENDING: RefCell<Option<Capture>> = const { RefCell::new(None) };
}

pub(crate) fn capture_selection() -> Result<(), String> {
    // 已有发送清单时，快捷键只唤回窗口，避免重复导入同一选区或剪贴板。
    if window::recall_sender() || PENDING.with_borrow(Option::is_some) {
        return Ok(());
    }
    let origin = unsafe { GetForegroundWindow() };
    let seq = unsafe { GetClipboardSequenceNumber() };
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("lan-selection".into())
        .spawn(move || {
            let _ = tx.send(input::selected(seq));
        })
        .map_err(|_| "无法读取选区")?;
    if unsafe { SetTimer(app::host_window(), TIMER, 60, None) } == 0 {
        return Err("无法启动选区计时器".into());
    }
    PENDING.replace(Some(Capture {
        origin,
        started: Instant::now(),
        rx,
    }));
    Ok(())
}

pub(crate) fn timer(id: usize) -> bool {
    if id != TIMER {
        return false;
    }
    if let Some(cap) = PENDING.take() {
        let input = match cap.rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) if cap.started.elapsed().as_secs() < 3 => {
                PENDING.replace(Some(cap));
                return true;
            }
            _ => Input::Empty,
        };
        unsafe { KillTimer(app::host_window(), TIMER) };
        if unsafe { GetForegroundWindow() } == cap.origin
            && !window::recall_sender()
            && let Err(e) = send(input)
        {
            app::ui::show_info_message(std::ptr::null_mut(), "局域网发送", &e);
        }
    }
    true
}

pub(crate) fn settings_changed() {
    if !app::tool_enabled("lan_transfer") {
        close_windows()
    } else if let Some(c) = app::tool_config("lan_transfer")
        && let Ok(settings) = Settings::read(&c)
    {
        window::update_settings(settings);
    }
}
fn close_windows() {
    if PENDING.take().is_some() {
        unsafe { KillTimer(app::host_window(), TIMER) };
    }
    window::close_sender();
    stop_receiving();
}

pub(crate) fn shutdown() {
    close_windows();
    net::finish_shutdown();
}
