# 主体程序设计与模块接入

`src/app/` 是 `mytools` 的主体程序目录，负责后台驻留、托盘入口、三套极简窗口、单一配置持久化、全局热键调度以及同级内部工具模块的统一注册与直调。

## 1. 内部文件分工

| 文件 | 职责 |
| --- | --- |
| `src/app/mod.rs` | 单实例命名互斥体、Per-Monitor V2 DPI 初始化、隐藏宿主窗口、动作队列与主消息循环 |
| `src/app/module.rs` | `ToolModule` 内部模块契约、`SettingSpec`/`SettingValue` 声明式配置元数据、`ModuleRegistry` 检索与快捷启动筛选 |
| `src/app/config.rs` | 唯一配置文件 `%APPDATA%\mytools\config.json` 读写、原子替换保存、开机自启注册表同步 |
| `src/app/hotkey.rs` | 统一触发器（键盘组合键 + 鼠标中键/侧键/长按右键）解析、规范化显示与注册管理 |
| `src/app/mouse_trigger.rs` | 低级鼠标钩子 `WH_MOUSE_LL`（仅存在鼠标触发绑定时按需挂载，支持侧键/中键与右键长按判定） |
| `src/app/theme.rs` | 极简配色规范、DPI 缩放、ClearType 字体、双缓冲绘制辅助与内存合成 32x32 程序图标 |
| `src/app/tray.rs` | 系统托盘图标管理、资源管理器重启恢复（`TaskbarCreated`）与极简右键菜单 |
| `src/app/ui/main_window.rs` | 固定大小可滚动极简主设置窗（顶部定位搜索、中部工具列表双击进配置、底部 App 本体设置） |
| `src/app/ui/config_window.rs` | 统一极简配置窗口引擎（App 本体设置与所有内置工具配置共用） |
| `src/app/ui/quick_launch.rs` | 无选中全局热键呼出的内部模块快捷启动浮窗 |

## 2. 核心交互闭环

1. **后台常驻与托盘**：启动后仅在 Windows 通知区域驻留托盘图标；双击托盘打开主设置窗，关闭设置窗仅隐藏回后台，仅右键菜单「退出 mytools」真正退出并释放热键与托盘图标。
2. **主设置窗**：固定逻辑尺寸 `420 × 560`（自动按显示器 DPI 缩放）。顶部搜索栏仅用于定位筛选内部工具；中部列表支持滚轮滚动、上下键选择、双击或回车打开对应工具配置；底部入口打开 App 本体设置。
3. **统一配置窗**：固定逻辑尺寸 `450 × 520`（内部可滚动），支持 `Toggle`、`Hotkey`（可配置是否允许录制鼠标侧键/中键/长按右键；录制期间自动暂停全局热键与鼠标钩子并拦截 `Alt+Space` 系统菜单）、`Select`、`Text`、`ReadOnlyPath`（附一键打开配置目录）五种极简控件。App 本体的「呼出主界面触发」「快捷启动入口触发」「鼠标上下文拾取触发」均支持自由录制键盘组合键或鼠标按键/侧键；工具「启动快捷键」支持录制键盘组合键。保存时自动校验合法性、原子写盘并热重载全部触发器与开机自启状态。
4. **无选中快捷启动浮窗**：默认按 `Alt + Space`（可在 App 本体设置修改）在当前光标所在显示器居中偏上呼出，列出已启用且加入快捷启动的内部模块；点击或回车先隐藏浮窗再单进程直调对应模块，按 `Esc` 或失焦立即收起。

## 3. 唯一配置文件格式

配置文件固定位于 `%APPDATA%\mytools\config.json`，写入时先落盘同目录 `.tmp` 再原子替换，确保不损坏且不遗留临时垃圾文件：

```json
{
  "version": 1,
  "app": {
    "auto_start": false,
    "main_window_hotkey": "",
    "quick_launch_hotkey": "Alt+Space",
    "context_trigger": "RightLongPress",
    "show_settings_on_relaunch": true
  },
  "tools": {
    "screenshot": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": {}
    }
  }
}
```

兼容说明：旧版配置中 `"right_long_press"` / `"middle_click"` / `"disabled"` 会自动规范化映射为 `"RightLongPress"` / `"MouseMiddle"` / `""`；鼠标侧键保存为 `"MouseX1"` / `"MouseX2"`（支持叠加修饰键如 `"Ctrl+MouseX1"`）。

## 4. 新增同级工具模块的接入方式

严格遵循“一模块一目录”原则，个人后续新增工具时仅需两步：

1. 在 `src/<模块名>/mod.rs` 实现 `crate::app::module::ToolModule`（声明 `ToolMeta`、可选专属 `setting_specs()` 以及 `launch()` 入口）。
2. 在 `src/main.rs` 声明 `mod <模块名>;`，并在 `src/app/mod.rs` 的 `build_registry()` 中增加一行 `registry.register(...)`。

接入后，该工具将自动获得主设置窗搜索/列表管理、统一风格配置界面、JSON 配置持久化、独立全局热键绑定以及无选中快捷启动菜单集成。
