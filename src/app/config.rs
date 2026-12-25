use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::hotkey::{parse_hotkey, parse_trigger};
use crate::app::module::{ModuleRegistry, SettingKind, SettingSpec, SettingValue};

pub const CONFIG_VERSION: u32 = 1;
pub const CONFIG_DIR_NAME: &str = "mytools";
pub const CONFIG_FILE_NAME: &str = "config.json";

/// 主配置文件根结构，存储于 `%APPDATA%\mytools\config.json`。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub app: CoreSettings,
    pub tools: BTreeMap<String, ToolConfig>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            app: CoreSettings::default(),
            tools: BTreeMap::new(),
        }
    }
}

/// App 本体基础设置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CoreSettings {
    /// 是否随 Windows 开机自启。
    pub auto_start: bool,
    /// 呼出主设置界面的触发方式（支持键盘组合键或鼠标侧键/中键/长按右键）。
    pub main_window_hotkey: String,
    /// 无选中时呼出内部模块快捷启动菜单的触发方式（支持组合键或鼠标按钮/侧键）。
    pub quick_launch_hotkey: String,
    /// 鼠标上下文拾取触发方式（支持自定义键盘组合键或鼠标侧键/中键/长按右键）。
    pub context_trigger: String,
    /// 重复启动程序时是否自动唤醒主设置界面。
    pub show_settings_on_relaunch: bool,
}

impl Default for CoreSettings {
    fn default() -> Self {
        Self {
            auto_start: false,
            main_window_hotkey: String::new(),
            quick_launch_hotkey: "Alt+Space".to_string(),
            context_trigger: "RightLongPress".to_string(),
            show_settings_on_relaunch: true,
        }
    }
}

/// 单个内置工具模块的持久化配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolConfig {
    pub enabled: bool,
    pub quick_launch: bool,
    pub hotkey: String,
    pub settings: BTreeMap<String, Value>,
}

impl Default for ToolConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            quick_launch: false,
            hotkey: String::new(),
            settings: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    /// 按已注册模块补齐缺失的默认工具配置，并规范化旧版触发字段值，保留已有用户配置项。
    pub fn ensure_tool_defaults(&mut self, registry: &ModuleRegistry) {
        self.version = CONFIG_VERSION;
        // 兼容旧版配置值（如 right_long_press / middle_click / disabled）
        if let Ok(parsed) = parse_trigger(&self.app.context_trigger) {
            self.app.context_trigger = parsed.map(|t| t.format_canonical()).unwrap_or_default();
        }
        if let Ok(parsed) = parse_trigger(&self.app.quick_launch_hotkey) {
            self.app.quick_launch_hotkey = parsed.map(|t| t.format_canonical()).unwrap_or_default();
        }
        if let Ok(parsed) = parse_trigger(&self.app.main_window_hotkey) {
            self.app.main_window_hotkey = parsed.map(|t| t.format_canonical()).unwrap_or_default();
        }

        for module in registry.all() {
            let meta = module.meta();
            let entry = self.tools.entry(meta.id.to_string()).or_insert_with(|| ToolConfig {
                enabled: true,
                quick_launch: meta.supports_quick_launch && meta.default_quick_launch,
                hotkey: String::new(),
                settings: BTreeMap::new(),
            });

            if !meta.supports_quick_launch {
                entry.quick_launch = false;
            }

            for spec in module.setting_specs() {
                entry
                    .settings
                    .entry(spec.key.to_string())
                    .or_insert_with(|| setting_value_to_json(&spec.default));
            }
        }
    }

    pub fn tool_config(&self, id: &str) -> ToolConfig {
        self.tools.get(id).cloned().unwrap_or_default()
    }
}

/// 计算用户区唯一配置目录：`%APPDATA%\mytools`。
pub fn resolve_config_dir() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA")
        && !appdata.is_empty()
    {
        return PathBuf::from(appdata).join(CONFIG_DIR_NAME);
    }

    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Roaming")
            .join(CONFIG_DIR_NAME);
    }

    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(CONFIG_DIR_NAME)
}

pub fn resolve_config_path() -> PathBuf {
    resolve_config_dir().join(CONFIG_FILE_NAME)
}

/// 读取配置；若不存在则自动创建默认配置并落盘，确保目录与配置文件命名唯一且规范。
pub fn load_or_init(path: &Path, registry: &ModuleRegistry) -> (AppConfig, Option<String>) {
    let mut warning = None;
    let mut config = if path.exists() {
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<AppConfig>(&raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    warning = Some(format!("配置文件解析失败，已回退默认配置：{err}"));
                    AppConfig::default()
                }
            },
            Err(err) => {
                warning = Some(format!("配置文件读取失败，已回退默认配置：{err}"));
                AppConfig::default()
            }
        }
    } else {
        AppConfig::default()
    };

    config.ensure_tool_defaults(registry);

    // 仅在文件尚未存在或解析正常时写回，避免解析失败时覆盖用户手改文件。
    if !path.exists() {
        if let Err(err) = save_atomic(path, &config) {
            warning = Some(format!("初始化配置文件失败：{err}"));
        }
    }

    (config, warning)
}

/// 原子写入配置文件：先写同目录临时文件再覆盖替换，避免写一半损坏且不遗留临时垃圾文件。
pub fn save_atomic(path: &Path, config: &AppConfig) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "无效的配置文件路径".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;

    let content =
        serde_json::to_string_pretty(config).map_err(|e| format!("序列化配置失败：{e}"))?;
    let tmp_path = parent.join(format!("{CONFIG_FILE_NAME}.tmp"));
    fs::write(&tmp_path, format!("{content}\n")).map_err(|e| format!("写入临时配置失败：{e}"))?;

    if let Err(err) = replace_file(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    Ok(())
}

#[cfg(windows)]
fn replace_file(src: &Path, dst: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();

    // SAFETY: 传入均是以 NUL 结尾的有效 UTF-16 路径指针。
    let ok = unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("替换配置文件失败：{err}"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(src: &Path, dst: &Path) -> Result<(), String> {
    fs::rename(src, dst).map_err(|e| format!("替换配置文件失败：{e}"))
}

/// 生成 App 本体设置的声明式配置项，与所有内置工具共用同一套统一配置窗口。
pub fn app_setting_specs(config_path: &Path) -> Vec<SettingSpec> {
    let default = CoreSettings::default();
    vec![
        SettingSpec {
            key: "auto_start",
            label: "开机自启动",
            description: "随 Windows 登录自动静默驻留后台托盘",
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(default.auto_start),
        },
        SettingSpec {
            key: "main_window_hotkey",
            label: "呼出主界面触发",
            description: "可自定义组合键或鼠标侧键/中键/长按右键呼出主设置窗",
            kind: SettingKind::Hotkey { allow_mouse: true },
            default: SettingValue::Hotkey(default.main_window_hotkey),
        },
        SettingSpec {
            key: "quick_launch_hotkey",
            label: "快捷启动入口触发",
            description: "无选中时呼出内部模块快捷启动菜单（支持组合键或鼠标侧键）",
            kind: SettingKind::Hotkey { allow_mouse: true },
            default: SettingValue::Hotkey(default.quick_launch_hotkey),
        },
        SettingSpec {
            key: "context_trigger",
            label: "鼠标上下文拾取触发",
            description: "支持自定义组合键、鼠标侧键、中键或长按右键（供拾取模块复用）",
            kind: SettingKind::Hotkey { allow_mouse: true },
            default: SettingValue::Hotkey(default.context_trigger),
        },
        SettingSpec {
            key: "show_settings_on_relaunch",
            label: "重复启动时打开设置",
            description: "程序已在后台运行时再次打开 exe 自动唤醒主设置窗口",
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(default.show_settings_on_relaunch),
        },
        SettingSpec {
            key: "config_path",
            label: "配置文件路径",
            description: "用户区唯一配置目录，便于备份与手动查看",
            kind: SettingKind::ReadOnlyPath,
            default: SettingValue::ReadOnlyPath(config_path.display().to_string()),
        },
    ]
}

/// 从 App 本体配置提取统一配置窗口所需键值表。
pub fn extract_app_setting_values(
    settings: &CoreSettings,
    config_path: &Path,
) -> BTreeMap<String, SettingValue> {
    let mut map = BTreeMap::new();
    map.insert("auto_start".to_string(), SettingValue::Bool(settings.auto_start));
    map.insert(
        "main_window_hotkey".to_string(),
        SettingValue::Hotkey(settings.main_window_hotkey.clone()),
    );
    map.insert(
        "quick_launch_hotkey".to_string(),
        SettingValue::Hotkey(settings.quick_launch_hotkey.clone()),
    );
    map.insert(
        "context_trigger".to_string(),
        SettingValue::Hotkey(settings.context_trigger.clone()),
    );
    map.insert(
        "show_settings_on_relaunch".to_string(),
        SettingValue::Bool(settings.show_settings_on_relaunch),
    );
    map.insert(
        "config_path".to_string(),
        SettingValue::ReadOnlyPath(config_path.display().to_string()),
    );
    map
}

/// 将统一配置窗口编辑后的键值写回 App 本体配置。
pub fn apply_app_setting_values(
    settings: &mut CoreSettings,
    values: &BTreeMap<String, SettingValue>,
) {
    if let Some(SettingValue::Bool(v)) = values.get("auto_start") {
        settings.auto_start = *v;
    }
    if let Some(SettingValue::Hotkey(v)) = values.get("main_window_hotkey") {
        settings.main_window_hotkey = normalize_trigger_string(v, true);
    }
    if let Some(SettingValue::Hotkey(v)) = values.get("quick_launch_hotkey") {
        settings.quick_launch_hotkey = normalize_trigger_string(v, true);
    }
    if let Some(SettingValue::Hotkey(v)) = values.get("context_trigger") {
        settings.context_trigger = normalize_trigger_string(v, true);
    }
    if let Some(SettingValue::Bool(v)) = values.get("show_settings_on_relaunch") {
        settings.show_settings_on_relaunch = *v;
    }
}

/// 生成单个内置工具模块的完整配置项（主体通用项 + 模块专属项）。
pub fn tool_setting_specs(
    meta: &crate::app::module::ToolMeta,
    extra_specs: Vec<SettingSpec>,
) -> Vec<SettingSpec> {
    let mut specs = Vec::with_capacity(3 + extra_specs.len());
    specs.push(SettingSpec {
        key: "__enabled",
        label: "启用该工具",
        description: "关闭后不再响应启动快捷键，也不出现在快捷启动菜单中",
        kind: SettingKind::Toggle,
        default: SettingValue::Bool(true),
    });

    if meta.supports_quick_launch {
        specs.push(SettingSpec {
            key: "__quick_launch",
            label: "加入快捷启动入口",
            description: "开启后可在无选中快捷启动菜单中快速启动此工具",
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(meta.default_quick_launch),
        });
    }

    specs.push(SettingSpec {
        key: "__hotkey",
        label: "启动快捷键",
        description: "组合键全局启动该工具（例如 Ctrl+Shift+A 或 Alt+Q）",
        kind: SettingKind::Hotkey { allow_mouse: false },
        default: SettingValue::Hotkey(String::new()),
    });

    specs.extend(extra_specs);
    specs
}

/// 提取单个工具模块当前配置到统一配置窗口键值表。
pub fn extract_tool_setting_values(
    cfg: &ToolConfig,
    specs: &[SettingSpec],
) -> BTreeMap<String, SettingValue> {
    let mut map = BTreeMap::new();
    for spec in specs {
        let value = match spec.key {
            "__enabled" => SettingValue::Bool(cfg.enabled),
            "__quick_launch" => SettingValue::Bool(cfg.quick_launch),
            "__hotkey" => SettingValue::Hotkey(cfg.hotkey.clone()),
            other => cfg
                .settings
                .get(other)
                .map(|raw| json_to_setting_value(raw, &spec.default))
                .unwrap_or_else(|| spec.default.clone()),
        };
        map.insert(spec.key.to_string(), value);
    }
    map
}

/// 将统一配置窗口编辑后的值回写到单个工具配置。
pub fn apply_tool_setting_values(
    cfg: &mut ToolConfig,
    values: &BTreeMap<String, SettingValue>,
    supports_quick_launch: bool,
) {
    for (key, value) in values {
        match key.as_str() {
            "__enabled" => {
                if let SettingValue::Bool(v) = value {
                    cfg.enabled = *v;
                }
            }
            "__quick_launch" => {
                if let SettingValue::Bool(v) = value {
                    cfg.quick_launch = supports_quick_launch && *v;
                }
            }
            "__hotkey" => {
                if let SettingValue::Hotkey(v) = value {
                    cfg.hotkey = normalize_trigger_string(v, false);
                }
            }
            custom => {
                cfg.settings
                    .insert(custom.to_string(), setting_value_to_json(value));
            }
        }
    }
}

fn normalize_trigger_string(raw: &str, allow_mouse: bool) -> String {
    if allow_mouse {
        match parse_trigger(raw) {
            Ok(Some(t)) => t.format_canonical(),
            Ok(None) => String::new(),
            Err(_) => raw.trim().to_string(),
        }
    } else {
        match parse_hotkey(raw) {
            Ok(Some(k)) => k.format_canonical(),
            Ok(None) => String::new(),
            Err(_) => raw.trim().to_string(),
        }
    }
}

fn setting_value_to_json(value: &SettingValue) -> Value {
    match value {
        SettingValue::Bool(v) => Value::Bool(*v),
        SettingValue::Text(s)
        | SettingValue::Hotkey(s)
        | SettingValue::Select(s)
        | SettingValue::ReadOnlyPath(s) => Value::String(s.clone()),
    }
}

fn json_to_setting_value(raw: &Value, default: &SettingValue) -> SettingValue {
    match default {
        SettingValue::Bool(fallback) => SettingValue::Bool(raw.as_bool().unwrap_or(*fallback)),
        SettingValue::Text(fallback) => {
            SettingValue::Text(raw.as_str().unwrap_or(fallback).to_string())
        }
        SettingValue::Hotkey(fallback) => {
            SettingValue::Hotkey(raw.as_str().unwrap_or(fallback).to_string())
        }
        SettingValue::Select(fallback) => {
            SettingValue::Select(raw.as_str().unwrap_or(fallback).to_string())
        }
        SettingValue::ReadOnlyPath(fallback) => {
            SettingValue::ReadOnlyPath(raw.as_str().unwrap_or(fallback).to_string())
        }
    }
}

/// 同步 Windows 当前用户的开机自启注册表项（`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`）。
#[cfg(windows)]
pub fn sync_auto_start(enabled: bool) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegSetValueExW,
    };

    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let value_name: Vec<u16> = "mytools\0".encode_utf16().collect();

    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: 打开当前用户自启注册表键，结束后通过 RegCloseKey 释放。
    let open_res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if open_res != ERROR_SUCCESS {
        return Err(format!("无法打开开机自启注册表项（错误码 {open_res}）"));
    }

    let result = if enabled {
        match std::env::current_exe() {
            Ok(exe_path) => {
                let mut cmd: Vec<u16> = Vec::new();
                cmd.push(b'"' as u16);
                cmd.extend(exe_path.as_os_str().encode_wide());
                cmd.push(b'"' as u16);
                cmd.push(0);

                // SAFETY: 写入以 NUL 结尾的 UTF-16 REG_SZ 字符串，字节长度为 len * 2。
                let set_res = unsafe {
                    RegSetValueExW(
                        hkey,
                        value_name.as_ptr(),
                        0,
                        REG_SZ,
                        cmd.as_ptr() as *const u8,
                        (cmd.len() * std::mem::size_of::<u16>()) as u32,
                    )
                };
                if set_res == ERROR_SUCCESS {
                    Ok(())
                } else {
                    Err(format!("写入开机自启项失败（错误码 {set_res}）"))
                }
            }
            Err(e) => Err(format!("获取当前程序路径失败：{e}")),
        }
    } else {
        // SAFETY: 删除当前用户的 mytools 自启值；键不存在视为已关闭成功。
        let del_res = unsafe { RegDeleteValueW(hkey, value_name.as_ptr()) };
        if del_res == ERROR_SUCCESS || del_res == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("移除开机自启项失败（错误码 {del_res}）"))
        }
    };

    // SAFETY: 配对关闭已成功打开的注册表句柄。
    unsafe {
        RegCloseKey(hkey);
    }

    result
}

#[cfg(not(windows))]
pub fn sync_auto_start(_enabled: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::module::{LaunchContext, ToolMeta, ToolModule};

    struct SampleTool;

    impl ToolModule for SampleTool {
        fn meta(&self) -> ToolMeta {
            ToolMeta {
                id: "screenshot",
                name: "截图工具",
                description: "测试",
                keywords: &["jt"],
                supports_quick_launch: true,
                default_quick_launch: true,
            }
        }

        fn launch(&self, _ctx: &LaunchContext<'_>) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn atomic_save_and_reload_roundtrip_leaves_no_temp_file() {
        let mut reg = ModuleRegistry::new();
        reg.register(SampleTool);

        let dir = std::env::temp_dir().join(format!(
            "mytools_cfg_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let cfg_path = dir.join(CONFIG_FILE_NAME);

        let (mut cfg, warn) = load_or_init(&cfg_path, &reg);
        assert!(warn.is_none());
        assert!(cfg_path.exists());
        assert!(!dir.join(format!("{CONFIG_FILE_NAME}.tmp")).exists());
        assert_eq!(cfg.app.quick_launch_hotkey, "Alt+Space");
        assert_eq!(cfg.app.context_trigger, "RightLongPress");
        assert!(cfg.tools.get("screenshot").unwrap().quick_launch);

        cfg.app.quick_launch_hotkey = "Ctrl+Alt+Space".to_string();
        cfg.tools.get_mut("screenshot").unwrap().hotkey = "Ctrl+Shift+A".to_string();
        save_atomic(&cfg_path, &cfg).expect("save config");
        assert!(!dir.join(format!("{CONFIG_FILE_NAME}.tmp")).exists());

        let (reloaded, warn2) = load_or_init(&cfg_path, &reg);
        assert!(warn2.is_none());
        assert_eq!(reloaded, cfg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_setting_values_roundtrip_for_app_and_tools() {
        let mut core = CoreSettings::default();
        let cfg_path = PathBuf::from(r"C:\Users\demo\AppData\Roaming\mytools\config.json");
        let mut app_vals = extract_app_setting_values(&core, &cfg_path);
        app_vals.insert("auto_start".to_string(), SettingValue::Bool(true));
        app_vals.insert(
            "main_window_hotkey".to_string(),
            SettingValue::Hotkey("MouseX2".to_string()),
        );
        app_vals.insert(
            "quick_launch_hotkey".to_string(),
            SettingValue::Hotkey("Ctrl+Space".to_string()),
        );
        app_vals.insert(
            "context_trigger".to_string(),
            SettingValue::Hotkey("MouseX1".to_string()),
        );
        apply_app_setting_values(&mut core, &app_vals);
        assert!(core.auto_start);
        assert_eq!(core.main_window_hotkey, "MouseX2");
        assert_eq!(core.quick_launch_hotkey, "Ctrl+Space");
        assert_eq!(core.context_trigger, "MouseX1");

        let tool = SampleTool;
        let extra = vec![SettingSpec {
            key: "save_dir",
            label: "保存目录",
            description: "测试文本配置项",
            kind: SettingKind::Text {
                placeholder: "请输入目录",
            },
            default: SettingValue::Text("Pictures".to_string()),
        }];
        let specs = tool_setting_specs(&tool.meta(), extra);
        let mut tool_cfg = ToolConfig::default();
        let mut tool_vals = extract_tool_setting_values(&tool_cfg, &specs);
        assert_eq!(
            tool_vals.get("save_dir"),
            Some(&SettingValue::Text("Pictures".to_string()))
        );
        tool_vals.insert("__quick_launch".to_string(), SettingValue::Bool(true));
        tool_vals.insert(
            "save_dir".to_string(),
            SettingValue::Text(r"D:\Captures".to_string()),
        );
        apply_tool_setting_values(&mut tool_cfg, &tool_vals, true);
        assert!(tool_cfg.quick_launch);
        assert_eq!(
            tool_cfg.settings.get("save_dir").and_then(|v| v.as_str()),
            Some(r"D:\Captures")
        );
    }
}
