//! 按需读取文件、选中文字和剪贴板，菜单中的在线操作需手动触发。
mod actions;
mod popup;
mod selection;
mod target;
pub(crate) use actions::reveal;

use crate::app::module::{LaunchContext, SettingSpec, ToolMeta, ToolModule};
use crate::app::{clipboard, config::ToolConfig};

pub struct MouseActions;

impl ToolModule for MouseActions {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "mouse_actions",
            name: "鼠标快捷操作",
            description: "选词翻译、剪贴板图片、文件与链接操作",
            keywords: &[
                "鼠标",
                "侧键",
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
        // 选区查询涉及跨进程 UIA 调用，只能在钩子返回后交给工作线程。
        let actions = actions::enabled(config);
        if actions.iter().any(|a| a.group == actions::Group::Text) {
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
        if !crate::app::tool_enabled("file_search") {
            actions.retain(|a| !a.searches_folder() && !a.searches_clipboard_folder());
        }
        popup::toggle(actions)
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
