//! 主线程上的单主窗口调度。工具可用与本次是否接管桌面分开控制。
mod desktop;
mod frames;
mod glass;
mod layout;
mod panel;
mod session;
mod style;

use crate::app::{self, config::ToolConfig, module::*, ui::show_info_message};
use session::Session;
use std::{cell::RefCell, ptr};

pub struct WindowManager;

const FRAME_RATES: &[SelectOption] = &[
    SelectOption {
        value: "30",
        label: "30 FPS",
    },
    SelectOption {
        value: "60",
        label: "60 FPS",
    },
    SelectOption {
        value: "90",
        label: "90 FPS",
    },
    SelectOption {
        value: "120",
        label: "120 FPS",
    },
    SelectOption {
        value: "144",
        label: "144 FPS",
    },
    SelectOption {
        value: "165",
        label: "165 FPS",
    },
    SelectOption {
        value: "240",
        label: "240 FPS",
    },
];
const DEFAULT_FPS: &str = FRAME_RATES[1].value;
const DEFAULT_SWITCH_MS: i32 = 440;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Previous,
    Next,
    Sidebar,
}

pub const KEYS: [(&str, &str, Command); 3] = [
    ("previous_key", "上一个窗口", Command::Previous),
    ("next_key", "下一个窗口", Command::Next),
    ("sidebar_key", "显示或收起侧栏", Command::Sidebar),
];

impl ToolModule for WindowManager {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "window_manager",
            name: "窗口管理",
            description: "左侧预览其他窗口，一键切换或恢复布局",
            keywords: &[
                "ckgl",
                "chuangkouguanli",
                "窗口调度",
                "台前调度",
                "stage manager",
                "wm",
                "侧栏",
                "专注",
            ],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "Ctrl+Alt+W",
        }
    }
    fn setting_specs(&self) -> Vec<SettingSpec> {
        let toggle = |key, label, description, default| SettingSpec {
            key,
            label,
            description,
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(default),
        };
        let text = |key, label, description, placeholder, default: &str| SettingSpec {
            key,
            label,
            description,
            kind: SettingKind::Text { placeholder },
            default: SettingValue::Text(default.into()),
        };
        let mut specs = vec![
            toggle(
                "start",
                "启动时接管",
                "下次启动 PanTools 时自动开启窗口管理",
                false,
            ),
            toggle(
                "auto_hide",
                "自动隐藏侧栏",
                "移到主屏左边缘展开，移开后收成细条",
                false,
            ),
            toggle(
                "resize",
                "自动调整大小",
                "首次进入主区时铺满，保留手动调整",
                true,
            ),
            text("width", "侧栏宽度", "120–320，随系统缩放", "180", "180"),
            text("margin", "主区边距", "0–64，随系统缩放", "12", "12"),
            text("count", "每屏卡片数", "3–10，空间不足时自动减少", "6", "6"),
            toggle(
                "light",
                "浅色主题",
                "切换侧栏毛玻璃的浅色与深色，透明效果跟随系统",
                false,
            ),
            toggle(
                "motion",
                "切换动效",
                "收回原窗口并展开目标窗口，遵循系统动画设置",
                true,
            ),
            SettingSpec {
                key: "animation_fps",
                label: "动画帧率",
                description: "目标帧率，建议选择接近屏幕刷新率的档位",
                kind: SettingKind::Select {
                    options: FRAME_RATES,
                },
                default: SettingValue::Select(DEFAULT_FPS.into()),
            },
            text(
                "switch_ms",
                "窗口切换时长",
                "100–1500 毫秒，数值越大切换越慢",
                "毫秒",
                &DEFAULT_SWITCH_MS.to_string(),
            ),
            text(
                "exclude",
                "排除进程",
                "用分号分隔，进程名可省略 .exe",
                "例：WeChat.exe;GameBar",
                "",
            ),
            text(
                "include",
                "仅管理这些进程",
                "留空允许全部，排除名单优先",
                "例：Code;msedge",
                "",
            ),
            toggle(
                "elevated",
                "管理管理员窗口",
                "默认跳过以管理员权限启动的程序",
                false,
            ),
        ];
        for (key, label, _) in KEYS {
            specs.push(SettingSpec {
                key,
                label,
                description: "窗口管理开启时使用",
                kind: SettingKind::Hotkey { allow_mouse: false },
                default: SettingValue::Hotkey(String::new()),
            });
        }
        specs
    }
    fn prepare_save(&self, next: &mut ToolConfig, _: &ToolConfig) -> Result<(), String> {
        Options::read(next).map(|_| ())
    }
    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String> {
        if active() {
            shutdown();
            Ok(())
        } else {
            start(ctx.tool_config)
        }
    }
}

#[derive(Clone)]
struct Options {
    auto_hide: bool,
    resize: bool,
    light: bool,
    motion: bool,
    animation_fps: u32,
    switch_ms: i32,
    elevated: bool,
    width: i32,
    margin: i32,
    count: i32,
    exclude: Vec<String>,
    include: Vec<String>,
}
impl Options {
    fn read(cfg: &ToolConfig) -> Result<Self, String> {
        let flag = |k: &str, default| {
            cfg.settings
                .get(k)
                .and_then(|v| v.as_bool())
                .unwrap_or(default)
        };
        let string = |k: &str| {
            cfg.settings
                .get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
        };
        let number = |key: &str, label: &str, min: i32, max: i32, default| {
            if !cfg.settings.contains_key(key) {
                return Ok(default);
            }
            string(key)
                .parse::<i32>()
                .ok()
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| format!("{label}请输入 {min} 到 {max} 的整数"))
        };
        let list = |k| {
            string(k)
                .split([';', '；', ',', '，', '\n'])
                .map(process_name)
                .filter(|s| !s.is_empty())
                .collect()
        };
        let fps = string("animation_fps");
        let fps = FRAME_RATES
            .iter()
            .find(|item| item.value == fps)
            .map_or(DEFAULT_FPS, |item| item.value);
        Ok(Self {
            auto_hide: flag("auto_hide", false),
            resize: flag("resize", true),
            light: flag("light", false),
            motion: flag("motion", true),
            animation_fps: fps.parse().expect("帧率选项使用正整数"),
            switch_ms: number("switch_ms", "窗口切换时长", 100, 1500, DEFAULT_SWITCH_MS)?,
            elevated: flag("elevated", false),
            width: number("width", "侧栏宽度", 120, 320, 180)?,
            margin: number("margin", "主区边距", 0, 64, 12)?,
            count: number("count", "每屏卡片数", 3, 10, 6)?,
            exclude: list("exclude"),
            include: list("include"),
        })
    }
    fn accepts(&self, name: &str) -> bool {
        let name = process_name(name);
        !self.exclude.contains(&name) && (self.include.is_empty() || self.include.contains(&name))
    }
}
fn process_name(s: &str) -> String {
    s.trim().to_lowercase().trim_end_matches(".exe").to_owned()
}

thread_local! {
    static INSTANCE:RefCell<Option<Session>>=const{RefCell::new(None)};
}

pub fn active() -> bool {
    INSTANCE.with(|s| s.try_borrow().map_or(true, |slot| slot.is_some()))
}
pub fn hint() -> &'static str {
    if active() {
        "已开启 · 点击关闭并恢复窗口布局"
    } else {
        "已关闭 · 点击开启左侧预览和专注主区"
    }
}
fn start(cfg: &ToolConfig) -> Result<(), String> {
    let session = Session::new(Options::read(cfg)?)?;
    INSTANCE.with_borrow_mut(|slot| *slot = Some(session));
    with_session(|s| s.refresh(true));
    Ok(())
}
pub fn configure(startup: bool) {
    let Some(cfg) = app::tool_config("window_manager") else {
        return;
    };
    if startup {
        desktop::recover_all();
    }
    let resume = if startup {
        cfg.settings.get("start").and_then(|v| v.as_bool()) == Some(true)
    } else {
        active()
    };
    shutdown();
    if cfg.enabled
        && resume
        && let Err(e) = start(&cfg)
    {
        show_info_message(ptr::null_mut(), "窗口管理", &e);
    }
}
pub fn shutdown() {
    let old = INSTANCE.with_borrow_mut(Option::take);
    drop(old);
}
pub fn refresh_shell() {
    with_session(|s| s.reset_shell())
}
pub fn command(c: Command) {
    with_session(|s| s.command(c))
}

// SetWindowPos 等操作可同步回调窗口过程。嵌套消息交给下一轮事件处理。
fn with_session(f: impl FnOnce(&mut Session)) {
    INSTANCE.with(|v| {
        if let Ok(mut slot) = v.try_borrow_mut()
            && let Some(s) = slot.as_mut()
        {
            f(s)
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_releases_session_and_only_restores_touched_windows() {
        use desktop::{Id, rect, remember, restore};
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let cfg = ToolConfig::default();
        let ctx = LaunchContext {
            owner_hwnd: 0,
            trigger_point: None,
            tool_config: &cfg,
            config_dir: std::path::Path::new("."),
        };
        let a = panel::Panel::new(false).unwrap();
        let b = panel::Panel::new(false).unwrap();
        let before = rect(a.hwnd);
        // 用隐藏窗口验证真实的会话创建、退出及还原，不申请桌面区域。
        for _ in 0..2 {
            let mut session = Session::new(Options::read(&cfg).unwrap()).unwrap();
            let bar = session.panel.hwnd;
            assert!(session.layout.remember(Id::get(a.hwnd)));
            assert!(remember(b.hwnd, 0));
            for h in [a.hwnd, b.hwnd] {
                assert_ne!(
                    unsafe {
                        SetWindowPos(
                            h,
                            ptr::null_mut(),
                            120,
                            80,
                            320,
                            240,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        )
                    },
                    0
                );
            }
            INSTANCE.with_borrow_mut(|slot| *slot = Some(session));
            assert!(active());
            WindowManager.launch(&ctx).unwrap();
            assert!(!active());
            assert_eq!(unsafe { IsWindow(bar) }, 0);
            assert!(layout::same(rect(a.hwnd), before));
            assert_eq!(rect(b.hwnd).left, 120);
            restore(b.hwnd);
            assert_eq!(unsafe { IsWindowVisible(a.hwnd) }, 0);
        }
    }
    #[test]
    fn animation_settings_use_the_displayed_defaults_and_saved_values() {
        let mut cfg = ToolConfig::default();
        let defaults = Options::read(&cfg).unwrap();
        let specs = WindowManager.setting_specs();
        let spec = |key: &str| specs.iter().find(|s| s.key == key).unwrap();
        assert_eq!(
            spec("animation_fps").default,
            SettingValue::Select(defaults.animation_fps.to_string())
        );
        assert_eq!(
            spec("switch_ms").default,
            SettingValue::Text(defaults.switch_ms.to_string())
        );
        let mut values = app::config::extract_tool_setting_values(&cfg, &specs);
        values.insert("switch_ms".into(), SettingValue::Text("650".into()));
        for rate in FRAME_RATES {
            values.insert(
                "animation_fps".into(),
                SettingValue::Select(rate.value.into()),
            );
            app::config::apply_tool_setting_values(&mut cfg, &values, true);
            assert_eq!(
                app::config::extract_tool_setting_values(&cfg, &specs),
                values
            );
            let saved = Options::read(&cfg).unwrap();
            assert_eq!(saved.animation_fps.to_string(), rate.value);
            assert_eq!(saved.switch_ms, 650);
        }
        cfg.settings.insert("animation_fps".into(), "0".into());
        assert_eq!(
            Options::read(&cfg).unwrap().animation_fps,
            defaults.animation_fps
        );
        for ms in ["99", "1501", "abc"] {
            cfg.settings.insert("switch_ms".into(), ms.into());
            assert!(Options::read(&cfg).is_err());
        }
    }
    #[test]
    fn filters_and_setting_limits() {
        let mut cfg = ToolConfig::default();
        cfg.settings
            .insert("include".into(), "Code.EXE；微信, chrome".into());
        cfg.settings.insert("exclude".into(), " CHROME.exe ".into());
        let options = Options::read(&cfg).unwrap();
        assert!(options.accepts("code") && options.accepts("微信.exe"));
        assert!(!options.accepts("Chrome") && !options.accepts("msedge"));
        for (key, value) in [("count", "11"), ("width", "0"), ("margin", "-1")] {
            cfg.settings.insert(key.into(), value.into());
            assert!(Options::read(&cfg).is_err());
            cfg.settings.remove(key);
        }
    }
}
