mod detect;
mod overlay;

use crate::app::module::{LaunchContext, ToolMeta, ToolModule};

/// 截图工具模块：
/// 当前仅提供启用开关、快捷启动入口、组合键启动快捷键，以及自动识框 + 手动拖拽框选动作（Esc 退出任意模式）。
pub struct ScreenshotTool;

impl ToolModule for ScreenshotTool {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "screenshot",
            name: "截图工具",
            description: "自动识别窗口/界面矩形框或手动拖拽选区（Esc 随时退出）",
            keywords: &["screenshot", "jietu", "jt", "capture", "截图"],
            supports_quick_launch: true,
            default_quick_launch: true,
        }
    }

    fn launch(&self, _ctx: &LaunchContext<'_>) -> Result<(), String> {
        overlay::start_capture()
    }
}

/// 供主体程序在退出时安全关闭可能处于打开状态的截图覆盖层。
pub fn close_if_active() {
    overlay::close_capture();
}
