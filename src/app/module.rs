use std::path::Path;

use crate::app::config::{AppConfig, ToolConfig};

/// 统一配置项的值类型，同时用于 App 本体设置与各内部工具模块配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    Bool(bool),
    Text(String),
    Hotkey(String),
    Select(String),
    ReadOnlyPath(String),
}

/// 枚举下拉/切换控件的单个选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectOption {
    pub value: &'static str,
    pub label: &'static str,
}

/// 可编辑下拉框只接收其绑定字段的凭据，已保存的值为密文。
pub enum ChoiceKey {
    Saved(String),
    Entered(String),
}

/// 统一配置窗口支持的极简控件类型。
#[derive(Debug, Clone)]
pub enum SettingKind {
    /// 状态读取失败时只显示说明，不参与编辑、重置和保存。
    Unavailable,
    Toggle,
    /// 主键控制开关，打开后同一行显示独立的下拉选项。首项为默认值。
    ToggleSelect {
        select_key: &'static str,
        options: &'static [SelectOption],
    },
    #[allow(dead_code)]
    Text { placeholder: &'static str },
    Secret,
    EditableSelect {
        secret_key: &'static str,
        fetch: fn(ChoiceKey) -> Result<Vec<String>, String>,
    },
    /// 触发按键/热键录制器；`allow_mouse = true` 时同时支持鼠标侧键/中键/长按右键与键盘组合键。
    Hotkey { allow_mouse: bool },
    #[allow(dead_code)]
    Select { options: &'static [SelectOption] },
    ReadOnlyPath,
}

/// 单条配置项的声明式定义，驱动统一配置窗口渲染与读写。
#[derive(Debug, Clone)]
pub struct SettingSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: SettingKind,
    pub default: SettingValue,
}

/// 内置工具模块的静态元信息。
#[derive(Debug, Clone)]
pub struct ToolMeta {
    /// 稳定标识，与模块目录名一致，用作 config.json 中 `tools.<id>` 键名。
    pub id: &'static str,
    /// 展示名称。
    pub name: &'static str,
    /// 简短说明。
    pub description: &'static str,
    /// 用于主设置窗定位搜索与快捷启动筛选的关键字（可含拼音、简称、英文名）。
    pub keywords: &'static [&'static str],
    /// 是否支持添加到无选中快捷启动菜单。
    pub supports_quick_launch: bool,
    /// 首次初始化配置时是否默认加入快捷启动菜单。
    pub default_quick_launch: bool,
    /// 新建与恢复默认设置时使用的启动触发键。
    pub default_hotkey: &'static str,
}

/// 内部模块被触发启动时获得的只读上下文。
#[allow(dead_code)]
pub struct LaunchContext<'a> {
    pub owner_hwnd: isize,
    /// 鼠标触发时的屏幕坐标。键盘与菜单启动时为空。
    pub trigger_point: Option<(i32, i32)>,
    pub tool_config: &'a ToolConfig,
    pub config_dir: &'a Path,
}

/// 内部工具模块契约：单进程源码直调，不做外部插件加载。
pub trait ToolModule {
    fn meta(&self) -> ToolMeta;

    /// 注册时确定过滤条件。低级钩子只查窗口或格式标志，不读取实际内容。
    fn mouse_scope(&self, _config: &ToolConfig) -> Option<fn() -> bool> {
        None
    }

    /// 工具专属配置项（通用项：启用、加入快捷启动、全局快捷键由主体统一提供）。
    fn setting_specs(&self) -> Vec<SettingSpec> {
        Vec::new()
    }

    fn config_specs(&self) -> Vec<SettingSpec> {
        super::config::tool_setting_specs(&self.meta(), self.setting_specs())
    }

    /// 仅操作待保存的副本。校验或加密失败时保留原设置。
    fn prepare_save(&self, _next: &mut ToolConfig, _previous: &ToolConfig) -> Result<(), String> {
        Ok(())
    }

    /// 触发该内部模块（由快捷启动菜单或专属全局热键调用）。
    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String>;
}

/// 内置工具注册表。
pub struct ModuleRegistry {
    modules: Vec<Box<dyn ToolModule>>,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self {
            modules: Vec::new(),
        }
    }

    pub fn register<M: ToolModule + 'static>(&mut self, module: M) {
        let id = module.meta().id;
        debug_assert!(
            !self.modules.iter().any(|m| m.meta().id == id),
            "duplicate tool module id: {id}"
        );
        self.modules.push(Box::new(module));
    }

    pub fn all(&self) -> &[Box<dyn ToolModule>] {
        &self.modules
    }

    pub fn get(&self, index: usize) -> Option<&dyn ToolModule> {
        self.modules.get(index).map(|m| m.as_ref())
    }

    pub fn find_index_by_id(&self, id: &str) -> Option<usize> {
        self.modules.iter().position(|m| m.meta().id == id)
    }

    pub fn find_by_id(&self, id: &str) -> Option<&dyn ToolModule> {
        self.find_index_by_id(id).and_then(|idx| self.get(idx))
    }

    /// 按查询词定位匹配的工具索引；空查询返回全部工具。
    pub fn search(&self, query: &str) -> Vec<usize> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        self.modules
            .iter()
            .enumerate()
            .filter(|(_, module)| matches_tokens(&module.meta(), &tokens))
            .map(|(idx, _)| idx)
            .collect()
    }

    /// 筛选已启用且加入“无选中快捷启动菜单”的内部工具索引。
    pub fn quick_launch_items(&self, config: &AppConfig, query: &str) -> Vec<usize> {
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        self.modules
            .iter()
            .enumerate()
            .filter(|(_, module)| {
                let meta = module.meta();
                if !meta.supports_quick_launch {
                    return false;
                }
                let enabled_for_quick_launch = config
                    .tools
                    .get(meta.id)
                    .map(|cfg| cfg.enabled && cfg.quick_launch)
                    .unwrap_or(meta.default_quick_launch);
                enabled_for_quick_launch && matches_tokens(&meta, &tokens)
            })
            .map(|(idx, _)| idx)
            .collect()
    }
}

fn matches_tokens(meta: &ToolMeta, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }

    let id_lower = meta.id.to_lowercase();
    let name_lower = meta.name.to_lowercase();
    let desc_lower = meta.description.to_lowercase();

    tokens.iter().all(|token| {
        id_lower.contains(token)
            || name_lower.contains(token)
            || desc_lower.contains(token)
            || meta
                .keywords
                .iter()
                .any(|kw| kw.to_lowercase().contains(token))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::config::AppConfig;

    struct DummyTool {
        id: &'static str,
        name: &'static str,
        keywords: &'static [&'static str],
        supports_quick_launch: bool,
    }

    impl ToolModule for DummyTool {
        fn meta(&self) -> ToolMeta {
            ToolMeta {
                id: self.id,
                name: self.name,
                description: "测试工具描述",
                keywords: self.keywords,
                supports_quick_launch: self.supports_quick_launch,
                default_quick_launch: self.supports_quick_launch,
                default_hotkey: "",
            }
        }

        fn launch(&self, _ctx: &LaunchContext<'_>) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn search_matches_name_id_and_keywords() {
        let mut reg = ModuleRegistry::new();
        reg.register(DummyTool {
            id: "screenshot",
            name: "截图工具",
            keywords: &["jietu", "jt", "capture"],
            supports_quick_launch: true,
        });
        reg.register(DummyTool {
            id: "helper",
            name: "辅助模块",
            keywords: &["aux"],
            supports_quick_launch: false,
        });

        assert_eq!(reg.search(""), vec![0, 1]);
        assert_eq!(reg.search("jt"), vec![0]);
        assert_eq!(reg.search("截图"), vec![0]);
        assert_eq!(reg.search("AUX"), vec![1]);
        assert!(reg.search("不存在").is_empty());
    }

    #[test]
    fn quick_launch_respects_enabled_and_quick_launch_flags() {
        let mut reg = ModuleRegistry::new();
        reg.register(DummyTool {
            id: "screenshot",
            name: "截图工具",
            keywords: &["jt"],
            supports_quick_launch: true,
        });
        reg.register(DummyTool {
            id: "background",
            name: "纯后台模块",
            keywords: &[],
            supports_quick_launch: false,
        });

        let mut cfg = AppConfig::default();
        cfg.ensure_tool_defaults(&reg);
        assert_eq!(reg.quick_launch_items(&cfg, ""), vec![0]);

        cfg.tools.get_mut("screenshot").unwrap().quick_launch = false;
        assert!(reg.quick_launch_items(&cfg, "").is_empty());

        cfg.tools.get_mut("screenshot").unwrap().quick_launch = true;
        cfg.tools.get_mut("screenshot").unwrap().enabled = false;
        assert!(reg.quick_launch_items(&cfg, "").is_empty());
    }
}
