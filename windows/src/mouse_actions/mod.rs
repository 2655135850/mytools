//! 在指针下的窗口、选中项及剪贴板内容之间按需提供操作，在线操作需手动触发。
mod actions;
mod popup;
mod selection;
mod target;
mod window_pin;
pub(crate) use actions::reveal;
pub(crate) use selection::Source as SelectionSource;

use crate::app::module::{LaunchContext, SettingSpec, ToolMeta, ToolModule};
use crate::app::{clipboard, config::ToolConfig};

pub struct MouseActions;

impl ToolModule for MouseActions {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "mouse_actions",
            name: "鼠标快捷操作",
            description: "窗口置顶、选词翻译、剪贴板图片与文件导航",
            keywords: &[
                "鼠标",
                "侧键",
                "置顶",
                "图钉",
                "窗口",
                "topmost",
                "选词",
                "翻译",
                "图片",
                "贴图",
                "右键",
                "上下文",
                "路径",
                "导航",
                "文件夹内搜索",
                "剪贴板",
                "链接",
                "网址",
                "url",
                "mouse",
                "file",
            ],
            supports_quick_launch: false,
            default_quick_launch: false,
            default_hotkey: "MouseX2",
        }
    }

    fn mouse_scope(&self, config: &ToolConfig) -> Option<fn() -> bool> {
        fn shell_or_menu() -> bool {
            popup::is_foreground() || selection::Source::foreground().is_some_and(|s| s.is_shell())
        }
        // 置顶不依赖剪贴板或选区。窗口识别和 UIA 查询都放在钩子返回之后。
        let actions = actions::enabled(config);
        if actions
            .iter()
            .any(|a| matches!(a.group, actions::Group::Text | actions::Group::Window | actions::Group::Lan))
        {
            return None;
        }
        match (
            actions.iter().any(|a| a.reads_text()),
            actions.iter().any(|a| a.uses_image()),
        ) {
            (true, true) => {
                Some(|| shell_or_menu() || clipboard::has_text() || clipboard::may_have_image())
            }
            (true, false) if actions.iter().any(|a| a.searches_clipboard_folder()) => {
                Some(|| shell_or_menu() || clipboard::has_text() || clipboard::has_files())
            }
            (true, false) => Some(|| shell_or_menu() || clipboard::has_text()),
            (false, true) => Some(|| shell_or_menu() || clipboard::may_have_image()),
            _ => Some(shell_or_menu),
        }
    }

    fn setting_specs(&self) -> Vec<SettingSpec> {
        actions::settings()
    }

    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String> {
        let mut actions = actions::enabled(ctx.tool_config);
        if !crate::ai::enabled() {
            actions.retain(|a| !a.online());
        }
        if !crate::app::tool_enabled("lan_transfer") {
            actions.retain(|a| a.group != actions::Group::Lan);
        }
        if !crate::app::tool_enabled("todo") {
            actions.retain(|a| !matches!(a.icon, actions::Icon::Todo));
        }
        if !crate::app::tool_enabled("file_search") {
            actions.retain(|a| !a.searches_folder() && !a.searches_clipboard_folder());
        }
        popup::toggle(actions, ctx.trigger_point)
    }
}

pub fn close_if_active() {
    popup::destroy();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{config::*, module::*};

    #[test]
    fn pin_window_works_without_shell_selection_or_clipboard() {
        let mut config = ToolConfig::default();
        for spec in MouseActions.setting_specs() {
            config
                .settings
                .insert(spec.key.into(), (spec.key == "pin_window").into());
        }
        assert!(MouseActions.mouse_scope(&config).is_none());
        let actions = actions::enabled(&config);
        assert_eq!(actions.len(), 1);
        assert!(!(actions[0].available)(&actions::Context::default()));
        let ctx = actions::Context {
            window: Some(window_pin::WindowPin::sample(false)),
            ..Default::default()
        };
        assert!((actions[0].available)(&ctx));
        config.settings.insert("pin_window".into(), false.into());
        assert!(actions::enabled(&config).is_empty());
        assert!(MouseActions.mouse_scope(&config).is_some());
    }

    #[test]
    fn mouse_actions_have_a_binding_but_no_quick_launch_entry() {
        let mut registry = ModuleRegistry::new();
        registry.register(MouseActions);
        let mut cfg = AppConfig::default();
        cfg.ensure_tool_defaults(&registry);
        let tool = &cfg.tools["mouse_actions"];
        assert_eq!(tool.hotkey, "MouseX2");
        assert!(registry.quick_launch_items(&cfg, "").is_empty());
        let specs = tool_setting_specs(&MouseActions.meta(), MouseActions.setting_specs());
        assert_eq!(specs[1].default, SettingValue::Hotkey(tool.hotkey.clone()));
        assert_eq!(tool.settings.len(), actions::enabled(tool).len());
    }
}
