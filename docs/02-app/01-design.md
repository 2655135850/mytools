# 主体程序设计与模块接入

`src/app/` 是 `mytools` 的主体程序目录，负责后台驻留、托盘入口、三套极简窗口、单一配置持久化、全局热键调度以及同级内部工具模块的统一注册与直调。

## 1. 内部文件分工

| 文件 | 职责 |
| --- | --- |
| `src/app/mod.rs` | 单实例命名互斥体、Per-Monitor V2 DPI 初始化、隐藏宿主窗口、动作队列与主消息循环 |
| `src/app/module.rs` | `ToolModule` 内部模块契约、`SettingSpec`/`SettingValue` 声明式配置元数据、`ModuleRegistry` 检索与快捷启动筛选 |
| `src/app/config.rs` | 解析配置目录、读写单一 `config.json`、原子替换保存及自启动设置失败回滚 |
| [`src/app/startup.rs`](../../src/app/startup.rs) | 检测和更新当前用户的登录启动项，识别登录启动参数 |
| `src/app/hotkey.rs` | 统一触发器（键盘组合键 + 鼠标中键/侧键/长按右键）解析、规范化显示与注册管理 |
| `src/app/mouse_trigger.rs` | 低级鼠标钩子 `WH_MOUSE_LL`（仅存在鼠标触发绑定时按需挂载，支持侧键/中键与右键长按判定） |
| `src/app/clipboard.rs` | 剪贴板文字、图片和文件快照读取，以及统一的剪贴板写入接口 |
| `src/app/theme.rs` | 极简配色规范、DPI 缩放、ClearType 字体、双缓冲绘制辅助与内存合成 32x32 程序图标 |
| `src/app/tray.rs` | 系统托盘图标管理、资源管理器重启恢复（`TaskbarCreated`）与极简右键菜单 |
| `src/app/ui/main_window.rs` | 固定大小可滚动极简主设置窗（顶部定位搜索、中部工具列表双击进配置、底部 App 本体设置） |
| `src/app/ui/config_window.rs` | 统一极简配置窗口引擎（App 本体设置与所有内置工具配置共用） |
| `src/app/ui/quick_launch.rs` | 无选中全局热键呼出的内部模块快捷启动浮窗 |
| `src/app/ui/popup.rs` | 快捷启动与鼠标操作菜单共用的外部点击检测，关闭后卸载监听 |

## 2. 核心交互闭环

1. **后台常驻与托盘**：启动时建立托盘宿主和全局触发，三个交互窗口在首次打开时创建；双击托盘打开主设置窗，关闭设置窗仅隐藏回后台，仅右键菜单「退出 mytools」真正退出并释放热键与托盘图标。
2. **主设置窗**：固定逻辑尺寸 `420 × 560`（自动按显示器 DPI 缩放）。顶部搜索栏仅用于定位筛选内部工具；中部列表支持滚轮滚动、上下键选择、双击或回车打开对应工具配置；底部入口打开 App 本体设置。
3. **统一配置窗**使用固定逻辑尺寸 `450 × 520`，内部可滚动。支持 `Toggle`、`Hotkey`、`Select`、`Text`、可刷新且可手动输入的 [`EditableSelect`](../../src/app/ui/choices.rs)、密钥输入框 `Secret` 和可直接打开目录的 `ReadOnlyPath`。「呼出主界面触发」「快捷启动入口触发」及各工具启动键均可录制键盘组合键或鼠标侧键、中键和长按右键。录制期间暂停全局热键与鼠标钩子并拦截 `Alt+Space` 系统菜单。文件操作的触发键由「鼠标快捷操作」独立管理。保存时校验输入、原子写盘并重新注册触发器。本体设置将开机自启动开关放在首行，五项设置同屏显示。
4. **无选中快捷启动浮窗**：默认按 `Alt + Space`（可在 App 本体设置修改）在当前光标所在显示器居中偏上呼出，列出已启用且加入快捷启动的内部模块；点击或回车先隐藏浮窗再单进程直调对应模块，按 `Esc`、失焦或点击外部收起。点击搜索框仍保留浮窗，点击外部时原点击继续传给目标窗口。

快捷键注册失败时，提示只显示在对应的设置窗口。例如，快捷启动入口的 `Alt+Space` 被占用时，App 本体设置显示冲突提示，截图工具仍可独立设置和保存触发键。

### 开机自启动

打开「App 本体设置」时，读取当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下的 `mytools`。只有完整启动命令与当前程序的自启动命令匹配时，开关才显示为开启。匹配时忽略 ASCII 字母的大小写。`app.auto_start` 记录上次保存的选择，单独复制配置、启动程序或保存工具设置均不会改动启动项。读取失败时显示原因并暂时隐藏开关，其他设置仍可保存。

用户切换开关并保存后，开启时写入带双引号的实际程序绝对路径和 `--autostart` 参数，关闭时只移除命令匹配的值。已有命令不匹配时，开关旁会提示开启后将替换该启动项。命令超过 [Windows Run 项的 260 字符限制](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)或注册表操作失败时提示原因并回滚配置。登录启动遇到已有实例会静默退出，手动重复启动仍按「重复启动时打开设置」处理。

## 3. 唯一配置文件格式

`resolve_config_dir` 只解析一个配置目录。项目内的调试版按可执行文件所在的 `target` 目录及上级的 `Cargo.toml`、`src/main.rs` 定位项目根目录，使用其下的 `.dev\config.json`。独立运行的调试版和非调试构建使用当前用户的 Windows 漫游已知文件夹，通常为 `%APPDATA%\mytools\config.json`，支持目录重定向。两处不会同时写入或自动互相迁移。

保存时先写同目录的临时文件，再原子替换 `config.json`。以下为配置结构示例。

```json
{
  "version": 1,
  "app": {
    "auto_start": false,
    "main_window_hotkey": "",
    "quick_launch_hotkey": "Alt+Space",
    "show_settings_on_relaunch": true
  },
  "tools": {
    "ai": {
      "enabled": true,
      "quick_launch": false,
      "hotkey": "",
      "settings": {
        "provider": "deepseek",
        "language": "auto",
        "deepseek_key": "",
        "openai_key": "",
        "deepseek_model": "deepseek-flash",
        "openai_model": "gpt-5-mini"
      }
    },
    "clipboard_history": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": { "limit": "20" }
    },
    "file_search": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": { "roots": "" }
    },
    "mouse_actions": {
      "enabled": true,
      "quick_launch": false,
      "hotkey": "MouseX2",
      "settings": {
        "translate": true,
        "copy_selected": true,
        "translate_clipboard": true,
        "pin_image": true,
        "save_image": true,
        "ocr_image": true,
        "ai_extract_image": true,
        "ai_translate_image": true,
        "clipboard_path": true,
        "copy_name": true,
        "copy_path": true,
        "open_folder": true,
        "open_url": true,
        "reveal": true,
        "search_folder": true,
        "search_clipboard_folder": true
      }
    },
    "screenshot": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": {
        "auto_scroll_interval_ms": "1050",
        "save_folder": ""
      }
    }
  }
}
```

鼠标侧键保存为 `"MouseX1"` 或 `"MouseX2"`，可叠加修饰键，如 `"Ctrl+MouseX1"`。截图保存目录与滚动间隔见[截图工具设置](../03-screenshot/01-capture.md)。文件菜单开关见[鼠标快捷操作](../04-mouse-actions/01-actions.md)。

出现写入错误时，设置窗会显示失败路径。[AI 助手](../05-ai/01-assistant.md)使用 Windows 当前用户 DPAPI 保护密钥，JSON 只保存密文或空字符串。[剪贴板](../06-clipboard-history/01-history.md)与[文件搜索](../07-file-search/01-search.md)只保存工具设置，历史记录和索引仅驻留内存。

## 4. 新增同级工具模块的接入方式

严格遵循“一模块一目录”原则，个人后续新增工具时仅需两步：

1. 在 `src/<模块名>/mod.rs` 实现 `crate::app::module::ToolModule`（声明 `ToolMeta`、可选专属 `setting_specs()` 以及 `launch()` 入口）。
2. 在 `src/main.rs` 声明 `mod <模块名>;`，并在 `src/app/mod.rs` 的 `build_registry()` 中增加一行 `registry.register(...)`。

接入后，该工具将自动获得主设置窗搜索/列表管理、统一风格配置界面、JSON 配置持久化、独立触发键绑定。`ToolMeta.default_hotkey` 用于首次初始化与恢复默认设置。只有 `supports_quick_launch` 为真的工具支持无选中快捷启动。注册时 `ToolModule::mouse_scope` 根据工具配置返回过滤函数。低级钩子只检查前台窗口与剪贴板格式标志，在工具线程读取选中项、剪贴板文字和图片。

`ToolModule::config_specs` 默认组合公共项与工具项。AI 助手只从截图和鼠标菜单调用，覆盖该方法隐藏无独立用途的触发键。`prepare_save` 在原子写入前校验待保存副本，负责密钥加密或容量检查，失败时不应用新配置。
