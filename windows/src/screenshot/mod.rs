mod annotation;
mod arrow;
mod detect;
mod geometry;
mod input;
mod ocr_image;
mod output;
mod palette;
mod overlay;
mod pin;
pub(crate) mod recognition;
mod scroll;
mod scroll_view;
mod toolbar;
mod visual;

use crate::app::module::{
    LaunchContext, SelectOption, SettingKind, SettingSpec, SettingValue, ToolMeta, ToolModule,
};
use std::path::PathBuf;
use std::time::Duration;

const SCROLL_KEY: &str = "auto_scroll_interval_ms";
const SCROLL_OPTIONS: [SelectOption; 5] = [
    SelectOption {
        value: "2000",
        label: "很慢 · 2 秒",
    },
    SelectOption {
        value: "1500",
        label: "较慢 · 1.5 秒",
    },
    SelectOption {
        value: "1050",
        label: "标准 · 1.05 秒",
    },
    SelectOption {
        value: "800",
        label: "较快 · 0.8 秒",
    },
    SelectOption {
        value: "650",
        label: "快速 · 0.65 秒",
    },
];
const DEFAULT_INTERVAL: &str = SCROLL_OPTIONS[2].value;

fn scroll_interval(value: Option<&str>) -> Duration {
    let ms = value
        .filter(|s| SCROLL_OPTIONS.iter().any(|option| option.value == *s))
        .unwrap_or(DEFAULT_INTERVAL);
    Duration::from_millis(ms.parse().expect("滚动速度选项使用毫秒数"))
}

pub struct ScreenshotTool;

impl ToolModule for ScreenshotTool {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "screenshot",
            name: "截图工具",
            description: "截图、贴图、箭头标注、长截图与文字提取",
            keywords: &["screenshot", "jietu", "jt", "capture", "截图", "涂鸦", "画笔", "矩形"],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "",
        }
    }

    fn setting_specs(&self) -> Vec<SettingSpec> {
        vec![
            SettingSpec {
                key: SCROLL_KEY,
                label: "长截图自动滚动速度",
                description: "每次向下滚动一格的间隔",
                kind: SettingKind::Select {
                    options: &SCROLL_OPTIONS,
                },
                default: SettingValue::Select(DEFAULT_INTERVAL.into()),
            },
            SettingSpec {
                key: "save_folder",
                label: "截图保存目录",
                description: "填写文件夹完整路径。留空时保存到系统图片目录的 PanTools 子目录。",
                kind: SettingKind::Text {
                    placeholder: "默认使用图片目录",
                },
                default: SettingValue::Text(String::new()),
            },
        ]
    }

    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String> {
        let folder = save_folder(ctx.tool_config);
        let interval = scroll_interval(
            ctx.tool_config
                .settings
                .get(SCROLL_KEY)
                .and_then(|v| v.as_str()),
        );
        overlay::start_capture(folder, interval)
    }
}

fn save_folder(cfg: &crate::app::config::ToolConfig) -> Option<PathBuf> {
    cfg.settings
        .get("save_folder")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn pin_clipboard(image: output::Image) -> Result<(), String> {
    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point);
    }
    let folder = crate::app::tool_config("screenshot")
        .as_ref()
        .and_then(save_folder);
    pin::show(image, point.x, point.y, folder, toolbar::Ink::default())
}

pub(crate) fn save_clipboard(image: &output::Image) -> Result<(), String> {
    let folder = crate::app::tool_config("screenshot")
        .as_ref()
        .and_then(save_folder);
    output::save_to_folder(image, folder.as_deref()).map(|_| ())
}

/// 供主体程序在退出时安全关闭可能处于打开状态的截图覆盖层。
pub fn close_if_active() {
    overlay::close_capture();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::config::{
        ToolConfig, apply_tool_setting_values, extract_tool_setting_values, tool_setting_specs,
    };

    #[test]
    fn scroll_speed_round_trips_without_changing_existing_settings() {
        let tool = ScreenshotTool;
        let specs = tool_setting_specs(&tool.meta(), tool.setting_specs());
        let mut cfg = ToolConfig {
            hotkey: "Ctrl+1".into(),
            ..ToolConfig::default()
        };
        cfg.settings
            .insert("save_folder".into(), r"C:\Pictures".into());
        let mut values = extract_tool_setting_values(&cfg, &specs);
        assert_eq!(values[SCROLL_KEY], SettingValue::Select("1050".into()));
        for option in SCROLL_OPTIONS {
            values.insert(SCROLL_KEY.into(), SettingValue::Select(option.value.into()));
            apply_tool_setting_values(&mut cfg, &values, true);
            let json = serde_json::to_string(&cfg).unwrap();
            let loaded: ToolConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(loaded.hotkey, "Ctrl+1");
            assert_eq!(loaded.settings["save_folder"], r"C:\Pictures");
            assert_eq!(
                scroll_interval(loaded.settings[SCROLL_KEY].as_str())
                    .as_millis()
                    .to_string(),
                option.value
            );
        }
        assert_eq!(scroll_interval(None), Duration::from_millis(1050));
        assert_eq!(scroll_interval(Some("0")), scroll_interval(None));
    }
}
