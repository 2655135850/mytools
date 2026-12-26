use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::hotkey::parse_trigger;
use crate::app::module::{ModuleRegistry, SettingKind, SettingSpec, SettingValue};
use crate::app::startup::Registration;

pub const CONFIG_VERSION: u32 = 1;
pub const CONFIG_FILE_NAME: &str = "config.json";
pub const SECRET_MASK: &str = "••••••••";

/// 同一 Windows 用户共用一份配置。登录启动状态以系统实际登记为准。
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
    /// 呼出主设置界面的触发方式（支持键盘组合键或鼠标侧键/中键/长按右键）。
    pub main_window_hotkey: String,
    /// 无选中时呼出内部模块快捷启动菜单的触发方式（支持组合键或鼠标按钮/侧键）。
    pub quick_launch_hotkey: String,
    /// 手动重复启动程序时是否自动唤醒主设置界面。
    pub show_settings_on_relaunch: bool,
}

impl Default for CoreSettings {
    fn default() -> Self {
        Self {
            main_window_hotkey: String::new(),
            quick_launch_hotkey: "Alt+Space".to_string(),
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
                hotkey: meta.default_hotkey.into(),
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

pub(super) fn resolve_user_dirs() -> Result<(PathBuf, PathBuf), String> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData};
    Ok((
        app_folder(&FOLDERID_RoamingAppData, "漫游配置")?,
        app_folder(&FOLDERID_LocalAppData, "本地数据")?,
    ))
}

/// 由 Windows 解析当前用户的已知文件夹，支持文件夹重定向。仅在写入或浏览时建目录。
pub(crate) fn app_folder(folder: &windows_sys::core::GUID, label: &str) -> Result<PathBuf, String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::{ptr, slice};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};

    let mut raw = ptr::null_mut();
    // SAFETY: 成功时返回 NUL 结尾的宽字符串。复制后释放系统分配的缓冲区。
    let path = unsafe {
        let hr = SHGetKnownFolderPath(
            folder,
            KF_FLAG_DONT_VERIFY as u32,
            ptr::null_mut(),
            &mut raw,
        );
        if hr < 0 || raw.is_null() {
            CoTaskMemFree(raw.cast());
            return Err(format!("读取系统{label}目录失败（0x{hr:08X}）"));
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = PathBuf::from(OsString::from_wide(slice::from_raw_parts(raw, len)));
        CoTaskMemFree(raw.cast());
        path
    };
    if !path.is_absolute() {
        return Err(format!("系统{label}目录未返回完整路径"));
    }
    Ok(path.join("mytools"))
}

/// 读取配置；若不存在则自动创建默认配置并落盘，确保目录与配置文件命名唯一且规范。
pub fn load_or_init(path: &Path, registry: &ModuleRegistry) -> (AppConfig, Option<String>) {
    let mut warning = None;
    let mut missing = false;
    let mut config = match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str::<AppConfig>(&raw).unwrap_or_else(|err| {
            warning = Some(format!("配置文件 {} 无法解析：{err}", path.display()));
            AppConfig::default()
        }),
        Err(err) => {
            missing = err.kind() == io::ErrorKind::NotFound;
            if !missing {
                warning = Some(format!("无法读取 {}：{err}", path.display()));
            }
            AppConfig::default()
        }
    };
    config.ensure_tool_defaults(registry);
    if missing && let Err(err) = save_atomic(path, &config) {
        warning = Some(err);
    }
    (config, warning)
}

/// 在同一目录独占新建临时文件，保存失败时只清理本次创建的文件。
pub fn save_atomic(path: &Path, config: &AppConfig) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("无效的配置文件路径：{}", path.display()))?;
    fs::create_dir_all(parent).map_err(|err| save_error(path, "创建目录", err))?;
    let mut content =
        serde_json::to_vec_pretty(config).map_err(|err| format!("序列化配置失败：{err}"))?;
    content.push(b'\n');
    let (tmp_path, mut file) =
        create_temp(parent).map_err(|err| save_error(path, "创建临时文件", err))?;
    let written = file.write_all(&content).and_then(|_| file.sync_all());
    drop(file);
    let result = written
        .map_err(|err| save_error(path, "写入临时文件", err))
        .and_then(|_| {
            replace_file(&tmp_path, path).map_err(|err| save_error(path, "替换文件", err))
        });
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

fn create_temp(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    let pid = std::process::id();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    for attempt in 0..8 {
        let path = dir.join(format!("config-{pid}-{nonce}-{attempt}.tmp"));
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "临时文件重名"))
}

fn save_error(path: &Path, step: &str, err: io::Error) -> String {
    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

    let advice = if fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().readonly()) {
        "请取消配置文件的只读属性后重试。"
    } else if matches!(
        err.raw_os_error().map(|code| code as u32),
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    ) {
        "请关闭占用配置文件的程序后重试。"
    } else if matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    ) {
        "请检查配置目录写入权限和文件占用情况。"
    } else {
        ""
    };
    // 统一设置窗只显示一行，先给出失败步骤和处理建议。
    format!("{step}失败。{advice}{err}。配置文件 {}", path.display())
}

#[cfg(windows)]
fn replace_file(src: &Path, dst: &Path) -> io::Result<()> {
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
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(src: &Path, dst: &Path) -> io::Result<()> {
    fs::rename(src, dst)
}

pub(super) fn app_setting_specs(
    config_path: &Path,
    data_path: &Path,
    startup: Option<Registration>,
) -> Vec<SettingSpec> {
    let default = CoreSettings::default();
    let login = match startup {
        Some(state) => SettingSpec {
            key: "auto_start",
            label: "开机自启动",
            description: if state == Registration::Other {
                "已有其他路径的启动项，开启后改用当前程序"
            } else {
                "当前用户登录后自动在托盘运行"
            },
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(false),
        },
        None => SettingSpec {
            key: "auto_start",
            label: "开机自启动",
            description: "无法读取启动项，其他设置仍可修改",
            kind: SettingKind::Unavailable,
            default: SettingValue::Text("暂不可用".into()),
        },
    };
    vec![
        login,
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
            key: "show_settings_on_relaunch",
            label: "重复启动时打开设置",
            description: "程序已在后台运行时再次打开 exe 自动唤醒主设置窗口",
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(default.show_settings_on_relaunch),
        },
        SettingSpec {
            key: "config_path",
            label: "配置文件路径",
            description: "快捷键和工具设置所在目录",
            kind: SettingKind::ReadOnlyPath,
            default: SettingValue::ReadOnlyPath(config_path.display().to_string()),
        },
        SettingSpec {
            key: "data_path",
            label: "数据文件路径",
            description: "本地待办和提醒数据所在目录",
            kind: SettingKind::ReadOnlyPath,
            default: SettingValue::ReadOnlyPath(data_path.display().to_string()),
        },
    ]
}

pub(super) fn extract_app_setting_values(
    settings: &CoreSettings,
    config_path: &Path,
    data_path: &Path,
    startup: Option<Registration>,
) -> BTreeMap<String, SettingValue> {
    let mut map = BTreeMap::new();
    if let Some(state) = startup {
        map.insert(
            "auto_start".into(),
            SettingValue::Bool(state == Registration::Current),
        );
    }
    map.insert(
        "main_window_hotkey".to_string(),
        SettingValue::Hotkey(settings.main_window_hotkey.clone()),
    );
    map.insert(
        "quick_launch_hotkey".to_string(),
        SettingValue::Hotkey(settings.quick_launch_hotkey.clone()),
    );
    map.insert(
        "show_settings_on_relaunch".to_string(),
        SettingValue::Bool(settings.show_settings_on_relaunch),
    );
    map.insert(
        "config_path".to_string(),
        SettingValue::ReadOnlyPath(config_path.display().to_string()),
    );
    map.insert(
        "data_path".to_string(),
        SettingValue::ReadOnlyPath(data_path.display().to_string()),
    );
    map
}

/// 启动项单独生效，读取失败或只改快捷键时不再访问注册表。
pub(super) fn sync_startup_change(
    state: &mut Option<Registration>,
    values: &BTreeMap<String, SettingValue>,
    sync: impl FnOnce(Registration, bool) -> Result<(), String>,
) -> Result<(), String> {
    if let (Some(previous), Some(&SettingValue::Bool(enabled))) = (*state, values.get("auto_start"))
        && enabled != (previous == Registration::Current)
    {
        sync(previous, enabled)?;
        *state = Some(if enabled {
            Registration::Current
        } else {
            Registration::Off
        });
    }
    Ok(())
}

/// 将统一配置窗口编辑后的键值写回 App 本体配置。
pub(super) fn apply_app_setting_values(
    settings: &mut CoreSettings,
    values: &BTreeMap<String, SettingValue>,
) {
    if let Some(SettingValue::Hotkey(v)) = values.get("main_window_hotkey") {
        settings.main_window_hotkey = normalize_trigger_string(v);
    }
    if let Some(SettingValue::Hotkey(v)) = values.get("quick_launch_hotkey") {
        settings.quick_launch_hotkey = normalize_trigger_string(v);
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
        description: if meta.supports_quick_launch {
            "关闭后不再响应启动快捷键，也不出现在快捷启动菜单中"
        } else {
            "关闭后不再响应该工具的键盘或鼠标触发键"
        },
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
        label: "启动触发键",
        description: "按组合键或鼠标侧键启动该工具",
        kind: SettingKind::Hotkey { allow_mouse: true },
        default: SettingValue::Hotkey(meta.default_hotkey.into()),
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
            other if matches!(spec.kind, SettingKind::Secret) => {
                let saved = cfg
                    .settings
                    .get(other)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                SettingValue::Text(if saved {
                    SECRET_MASK.into()
                } else {
                    String::new()
                })
            }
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
                    cfg.hotkey = normalize_trigger_string(v);
                }
            }
            custom => {
                cfg.settings
                    .insert(custom.to_string(), setting_value_to_json(value));
            }
        }
    }
}

fn normalize_trigger_string(raw: &str) -> String {
    match parse_trigger(raw) {
        Ok(Some(t)) => t.format_canonical(),
        Ok(None) => String::new(),
        Err(_) => raw.trim().to_string(),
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
                default_hotkey: "",
            }
        }

        fn launch(&self, _ctx: &LaunchContext<'_>) -> Result<(), String> {
            Ok(())
        }
    }

    fn test_directory(case: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join(format!(
                "mytools-config-{case}-{}-{nonce}",
                std::process::id()
            ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_and_tasks_use_their_windows_known_folders() {
        use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData};
        let (config, data) = resolve_user_dirs().unwrap();
        assert!(config.is_absolute() && data.is_absolute());
        assert_eq!(
            config,
            app_folder(&FOLDERID_RoamingAppData, "配置").unwrap()
        );
        assert_eq!(data, app_folder(&FOLDERID_LocalAppData, "数据").unwrap());
        assert!(
            config
                .join(CONFIG_FILE_NAME)
                .ends_with("mytools/config.json")
        );
        assert!(crate::todo::data_path(&data).ends_with("mytools/tasks.json"));
    }

    #[test]
    fn hotkey_changes_do_not_touch_login_settings() {
        use Registration::{Current, Off, Other};
        for mut state in [None, Some(Off), Some(Current), Some(Other)] {
            let mut core = CoreSettings::default();
            let mut values = extract_app_setting_values(
                &core,
                Path::new("config.json"),
                Path::new("tasks.json"),
                state,
            );
            assert_eq!(
                values.get("auto_start").cloned(),
                state.map(|s| SettingValue::Bool(s == Current))
            );
            values.insert(
                "quick_launch_hotkey".into(),
                SettingValue::Hotkey("MouseX1".into()),
            );
            apply_app_setting_values(&mut core, &values);
            sync_startup_change(&mut state, &values, |_, _| unreachable!()).unwrap();
            assert_eq!(core.quick_launch_hotkey, "MouseX1");
            assert!(
                serde_json::to_value(core)
                    .unwrap()
                    .get("auto_start")
                    .is_none()
            );
        }
    }

    #[test]
    fn login_changes_are_explicit_and_can_be_retried() {
        use Registration::{Current, Off};
        let mut state = Some(Off);
        let mut values = BTreeMap::from([("auto_start".to_owned(), SettingValue::Bool(true))]);
        sync_startup_change(&mut state, &values, |_, _| Err("写入失败".into())).unwrap_err();
        assert_eq!(state, Some(Off));
        sync_startup_change(&mut state, &values, |from, on| {
            assert_eq!((from, on), (Off, true));
            Ok(())
        })
        .unwrap();
        assert_eq!(state, Some(Current));
        sync_startup_change(&mut state, &values, |_, _| unreachable!()).unwrap();
        values.insert("auto_start".into(), SettingValue::Bool(false));
        sync_startup_change(&mut state, &values, |from, on| {
            assert_eq!((from, on), (Current, false));
            Ok(())
        })
        .unwrap();
        assert_eq!(state, Some(Off));
    }

    #[test]
    fn hotkeys_survive_repeated_saves_in_the_same_user_folder() {
        let mut reg = ModuleRegistry::new();
        reg.register(SampleTool);
        let root = test_directory("roundtrip");
        let dir = root.join("漫游 配置");
        let cfg_path = dir.join(CONFIG_FILE_NAME);

        let (mut cfg, warn) = load_or_init(&cfg_path, &reg);
        assert!(warn.is_none());
        assert!(cfg_path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(cfg.app.quick_launch_hotkey, "Alt+Space");
        assert!(cfg.tools.get("screenshot").unwrap().quick_launch);

        let stale = dir.join("config.json.tmp");
        fs::write(&stale, b"old").unwrap();
        let permissions = fs::metadata(&stale).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&stale, readonly).unwrap();
        for (quick_launch, screenshot) in [("Ctrl+Alt+Space", "Ctrl+Shift+A"), ("MouseX2", "F9")] {
            cfg.app.quick_launch_hotkey = quick_launch.into();
            cfg.tools.get_mut("screenshot").unwrap().hotkey = screenshot.into();
            save_atomic(&cfg_path, &cfg).unwrap();
            let (reloaded, warn) = load_or_init(&cfg_path, &reg);
            assert!(warn.is_none());
            assert_eq!(reloaded, cfg);
        }
        assert_eq!(fs::read(&stale).unwrap(), b"old");
        assert!(fs::metadata(&stale).unwrap().permissions().readonly());
        fs::set_permissions(&stale, permissions).unwrap();
        fs::remove_file(stale).unwrap();

        fs::remove_file(cfg_path).unwrap();
        fs::remove_dir(dir).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn readonly_and_locked_config_preserve_original_and_explain_recovery() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let dir = test_directory("保存 失败");
        let path = dir.join(CONFIG_FILE_NAME);
        fs::write(&path, b"{}").unwrap();
        let permissions = fs::metadata(&path).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        let result = save_atomic(&path, &AppConfig::default());
        fs::set_permissions(&path, permissions).unwrap();
        let err = result.unwrap_err();
        let (reason, _) = err.split_once(&path.display().to_string()).unwrap();
        assert!(reason.contains("只读"));
        assert_eq!(fs::read(&path).unwrap(), b"{}");

        let lock = fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        let err = save_atomic(&path, &AppConfig::default()).unwrap_err();
        drop(lock);
        let (reason, _) = err.split_once(&path.display().to_string()).unwrap();
        assert!(reason.contains("占用"));
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        save_atomic(&path, &AppConfig::default()).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_replace_identifies_config_and_removes_temp_file() {
        let dir = test_directory("failed-replace");
        let path = dir.join(CONFIG_FILE_NAME);
        fs::create_dir_all(&path).unwrap();
        let err = save_atomic(&path, &AppConfig::default()).unwrap_err();
        assert!(err.contains(&path.display().to_string()));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir(&path).unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn unified_setting_values_roundtrip_for_app_and_tools() {
        let mut core = CoreSettings::default();
        let cfg_path = Path::new(r"D:\漫游\mytools\config.json");
        let data_path = Path::new(r"D:\本地\mytools\tasks.json");
        let mut app_vals =
            extract_app_setting_values(&core, cfg_path, data_path, Some(Registration::Off));
        app_vals.insert(
            "main_window_hotkey".to_string(),
            SettingValue::Hotkey("MouseX2".to_string()),
        );
        app_vals.insert(
            "quick_launch_hotkey".to_string(),
            SettingValue::Hotkey("Ctrl+Space".to_string()),
        );
        apply_app_setting_values(&mut core, &app_vals);
        assert_eq!(core.main_window_hotkey, "MouseX2");
        assert_eq!(core.quick_launch_hotkey, "Ctrl+Space");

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
        tool_vals.insert("__hotkey".into(), SettingValue::Hotkey("mouse4".into()));
        apply_tool_setting_values(&mut tool_cfg, &tool_vals, true);
        assert_eq!(tool_cfg.hotkey, "MouseX1");
        assert_eq!(
            tool_cfg.settings.get("save_dir").and_then(|v| v.as_str()),
            Some(r"D:\Captures")
        );
    }
}
