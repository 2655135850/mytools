# 主体程序设计与模块接入

`src/app/` 是 `mytools` 的主体程序目录，负责后台驻留、托盘入口、三套极简窗口、单一配置持久化、全局热键调度以及同级内部工具模块的统一注册与直调。

## 1. 内部文件分工

| 文件 | 职责 |
| --- | --- |
| `src/app/mod.rs` | 单实例命名互斥体、Per-Monitor V2 DPI 初始化、隐藏宿主窗口、动作队列与主消息循环 |
| `src/app/module.rs` | `ToolModule` 内部模块契约、`SettingSpec`/`SettingValue` 声明式配置元数据、`ModuleRegistry` 检索与快捷启动筛选 |
| `src/app/config.rs` | 解析配置目录、读写单一 `config.json`、原子替换保存及自启动设置失败回滚 |
| [`src/app/elevation.rs`](../../src/app/elevation.rs) | 核对当前身份、请求 Windows 授权并重启自身 |
| [`src/app/startup.rs`](../../src/app/startup.rs) | 管理登录启动方式，检查[安装目录权限](../../src/app/startup/location.rs)及[管理员登录任务](../../src/app/startup/task.rs) |
| `src/app/hotkey.rs` | 统一触发器（键盘组合键 + 鼠标中键/侧键/长按右键）解析、规范化显示与注册管理 |
| `src/app/mouse_trigger.rs` | 低级鼠标钩子 `WH_MOUSE_LL`（仅存在鼠标触发绑定时按需挂载，支持侧键/中键与右键长按判定） |
| `src/app/clipboard.rs` | 剪贴板文字、图片和文件快照读取，以及统一的剪贴板写入接口 |
| [`src/app/build.rs`](../../src/app/build.rs) | 构建时生成 16 至 256 像素的 10 档图标并链接到 EXE，供资源管理器、托盘及设置窗共用 |
| `src/app/theme.rs` | 极简配色规范、DPI 缩放、ClearType 字体、双缓冲绘制辅助及程序图标资源加载 |
| `src/app/tray.rs` | 系统托盘图标管理、资源管理器重启恢复（`TaskbarCreated`）、右键菜单与 Windows 待办通知 |
| `src/app/ui/main_window.rs` | 固定大小可滚动极简主设置窗（顶部定位搜索、中部工具列表双击进配置、底部 App 本体设置） |
| `src/app/ui/config_window.rs` | 统一极简配置窗口引擎（App 本体设置与所有内置工具配置共用） |
| [`src/app/ui/select.rs`](../../src/app/ui/select.rs) | 固定选项共用单列滚动下拉框，供配置窗和 AI 结果窗使用。弹出时保留原窗口焦点，随所属窗口关闭释放 |
| `src/app/ui/quick_launch.rs` | 无选中全局热键呼出的内部模块快捷启动浮窗 |
| [`src/app/ui/popup.rs`](../../src/app/ui/popup.rs) | 统一处理临时窗口的外部点击和失活，最后一个窗口关闭时卸载监听 |

## 2. 核心交互闭环

1. **后台常驻与托盘**。启动时建立托盘宿主和全局触发。双击托盘按需创建主设置窗，关闭窗口后托盘继续运行。启用「待办管理」时可从托盘右键菜单或点击到期通知打开列表。右键选择「退出 mytools」或成功启动管理员实例后，原实例会退出并释放全局触发器和托盘图标。
2. **主设置窗**：固定逻辑尺寸 `420 × 560`（自动按显示器 DPI 缩放）。顶部搜索栏仅用于定位筛选内部工具；中部列表支持滚轮滚动、上下键选择、双击或回车打开对应工具配置；底部入口打开 App 本体设置。
3. **统一配置窗**使用固定逻辑尺寸 `450 × 520`，内部可滚动。支持 `Toggle`、带下拉框的开关 `ToggleSelect`、`Hotkey`、`Select`、`Text`、可刷新且可手动输入的 [`EditableSelect`](../../src/app/ui/choices.rs)、密钥输入框 `Secret` 和可直接打开目录的 `ReadOnlyPath`。「呼出主界面触发」「快捷启动入口触发」及各工具启动键均可录制键盘组合键或鼠标侧键、中键和长按右键。录制期间暂停全局热键与鼠标钩子并拦截 `Alt+Space` 系统菜单。文件操作的触发键由「鼠标快捷操作」独立管理。保存时校验输入、原子写盘并重新注册触发器。本体设置将「开机自启动」开关放在首行，五项设置同屏显示。
4. **无选中快捷启动浮窗**：默认按 `Alt + Space`（可在 App 本体设置修改）在当前光标所在显示器居中偏上呼出，列出已启用且加入快捷启动的内部模块；点击或回车先关闭浮窗再单进程直调对应模块，按 `Esc`、失焦或点击外部收起。点击搜索框仍保留浮窗，点击外部时原点击继续传给目标窗口。

快捷键注册失败时，提示只显示在对应的设置窗口。例如，快捷启动入口的 `Alt+Space` 被占用时，App 本体设置显示冲突提示，截图工具仍可独立设置和保存触发键。

### 窗口关闭与资源释放

- 主设置、配置、快捷启动、鼠标快捷操作、剪贴板、文件搜索、内存清理和 AI 结果窗共用外部点击检测。点击外部或切换应用时异步关闭，不拦截目标应用的点击。编辑框、同线程原生菜单、下拉列表和所属提示框仍可正常操作。鼠标菜单从其他工具取选区时，会等到读取完成再切换窗口。
- 主设置窗和配置窗同时打开时，点回主设置窗只关闭配置，点两窗之外则一起关闭。关闭配置相当于取消，未保存的输入会被丢弃。快捷键录制会结束，恢复原触发器。窗口关闭时销毁控件、字体和画刷，下次打开重新创建。
- [文件搜索](../07-file-search/01-search.md)关闭时取消索引任务并释放结果。[AI 结果](../05-ai/01-assistant.md)关闭后丢弃迟到的响应。[剪贴板](../06-clipboard-history/01-history.md)保留启用的监听和已有历史。
- [内存清理](../08-memory-cleaner/01-clean.md)启动任务后自动关闭浮窗并停止刷新用量。清理在后台继续，托盘退出时等待工作线程结束。
- [待办管理](../09-todo/01-tasks.md)的编辑窗失去焦点时保留草稿，按 `Esc` 取消。关闭窗口后仍可提醒。启用到期提醒且有待提醒事项时，托盘宿主按需启动计时器。停用待办管理或退出程序会停止计时并释放待办窗口。
- [截图](../03-screenshot/01-capture.md)的全屏选区外仍可重画。点击长截图蓝框和预览窗以外的位置会取消本次长截图。置顶贴图允许跨窗口对照，双击或在右键菜单中关闭后释放。

### 开机自启动

「App 本体设置」首行的「开机自启动」开关默认关闭，打开设置时按当前账户和程序路径的实际注册状态回显。研发版只支持普通权限。正式版打开开关后，同一行会显示权限下拉框，默认选「普通权限」。关闭开关会收起下拉框，保存后移除当前程序的启动项。保存前重新打开开关会保留刚才的权限选择。「恢复默认」会关闭开关并清除本次权限选择。

`app.auto_start` 仅记录上次是否开启，权限选择不写入配置文件。复制配置、启动程序或保存工具设置都不会注册启动项。读取启动项失败时，首行保留并显示「暂不可用」，窗口底部提示原因。此时恢复默认或保存其他设置不会更改自启动状态。

**普通权限**使用当前用户 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下的 `mytools`，内容为带双引号的实际程序绝对路径和 `--autostart` 参数。完整命令匹配时才显示为已开启，匹配时忽略 ASCII 字母大小写。已有其他命令时，会提示切换至普通权限将替换该项。关闭时只移除匹配的值。命令受到 [Windows Run 项的 260 字符限制](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)。

**管理员权限**只适用于正式版和本机管理员账户。首次设置时按以下步骤操作。

1. 先关闭旧路径的自启动并退出旧托盘。将正式版放在 Windows 的 `%ProgramFiles%\mytools\mytools.exe`，保留正常的受保护目录权限。程序会检查路径、链接、所有者和写入权限，拒绝可由普通用户替换的文件。
2. 从该位置启动，在[内存清理](../08-memory-cleaner/01-clean.md#权限和清理项目)中点「以管理员身份重启」，在 Windows 提示中确认。也可直接右键该 EXE，以管理员身份运行。
3. 双击托盘，进入「App 本体设置」，打开「开机自启动」开关，在旁边选择「管理员权限」并保存。以后使用同一账户登录 Windows 时，任务计划程序会以该账户的最高可用权限启动托盘。退出后手动双击 EXE 仍按普通方式启动。
4. 要停止管理员登录启动，在管理员实例中关闭「开机自启动」开关，或改选「普通权限」，然后保存。移动程序前应关闭开关并保存。当前进程的权限保持不变，退出后再正常启动即可恢复普通权限。

管理员模式影响所有工具。直接从文件搜索等功能启动的程序也可能继承较高权限，只打开可信文件。手动重启通过 [Windows 的 runas 操作](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shellexecutew)请求授权，保留系统 UAC 策略。新实例确认权限后最多等待原托盘退出 10 秒，取得单实例互斥体后才注册快捷键。

[任务计划程序](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks)中的任务名为 `mytools-Login-<当前用户 SID>`，使用交互登录令牌，仅在该用户登录时启动，不保存密码、不允许按需启动。任务只执行上述固定路径的程序和 `--autostart` 参数，不自动清理。程序不会覆盖或删除定义不匹配的同名任务。切换方式时只保留一个入口，移除旧入口失败时尝试撤销新入口并回滚配置。登录启动遇到已有实例会静默退出。

## 3. 唯一配置文件格式

`resolve_config_dir` 只解析一个配置目录。项目内的调试版按可执行文件所在的 `target` 目录及上级的 `Cargo.toml`、`src/main.rs` 定位项目根目录，使用其下的 `.dev\config.json`。独立运行的调试版和非调试构建使用当前用户的 Windows 漫游已知文件夹，通常为 `%APPDATA%\mytools\config.json`，支持目录重定向。两处不会同时写入或自动互相迁移。

保存时先写同目录的临时文件，再原子替换 `config.json`。待办的启动键、「划选建待办」触发键及提醒偏好保存在 `tools.todo` 下。待办内容和提醒状态另由[待办存储模块](../../src/todo/store.rs)原子写入同目录的 `tasks.json`。以下为配置结构示例。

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
    "memory_cleaner": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": {
        "working_sets": true,
        "file_cache": true,
        "modified_pages": false,
        "standby": false,
        "low_standby": true,
        "flush_volumes": true,
        "registry": true,
        "combine": true
      }
    },
    "mouse_actions": {
      "enabled": true,
      "quick_launch": false,
      "hotkey": "MouseX2",
      "settings": {
        "translate": true,
        "copy_selected": true,
        "todo_selection": true,
        "translate_clipboard": true,
        "pin_image": true,
        "save_image": true,
        "ocr_image": true,
        "todo_image": true,
        "ai_extract_image": true,
        "ai_translate_image": true,
        "clipboard_path": true,
        "copy_name": true,
        "copy_path": true,
        "open_folder": true,
        "open_url": true,
        "reveal": true,
        "search_folder": true,
        "search_clipboard_folder": true,
        "pin_window": true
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
    },
    "todo": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": {
        "selection_hotkey": "",
        "reminders": true,
        "show_title": true
      }
    }
  }
}
```

鼠标侧键保存为 `"MouseX1"` 或 `"MouseX2"`，可叠加修饰键，如 `"Ctrl+MouseX1"`。截图保存目录与滚动间隔见[截图工具设置](../03-screenshot/01-capture.md)。窗口置顶等菜单开关见[鼠标快捷操作](../04-mouse-actions/01-actions.md)。

出现写入错误时，设置窗会显示失败路径。[AI 助手](../05-ai/01-assistant.md)使用 Windows 当前用户 DPAPI 保护密钥，JSON 只保存密文或空字符串。[剪贴板](../06-clipboard-history/01-history.md)与[文件搜索](../07-file-search/01-search.md)只保存工具设置，历史记录和索引仅在内存中使用。

## 4. 新增同级工具模块的接入方式

严格遵循“一模块一目录”原则，个人后续新增工具时仅需两步：

1. 在 `src/<模块名>/mod.rs` 实现 `crate::app::module::ToolModule`（声明 `ToolMeta`、可选专属 `setting_specs()` 以及 `launch()` 入口）。
2. 在 `src/main.rs` 声明 `mod <模块名>;`，并在 `src/app/mod.rs` 的 `build_registry()` 中增加一行 `registry.register(...)`。

接入后，该工具将自动获得主设置窗搜索/列表管理、统一风格配置界面、JSON 配置持久化、独立触发键绑定。`ToolMeta.default_hotkey` 用于首次初始化与恢复默认设置。只有 `supports_quick_launch` 为真的工具支持无选中快捷启动。注册时 `ToolModule::mouse_scope` 根据工具配置返回过滤函数。低级钩子只检查前台窗口与剪贴板格式标志，在工具线程读取选中项、剪贴板文字和图片。

侧键、中键和长按右键触发时，`LaunchContext.trigger_point` 随动作队列传递按下时的虚拟屏幕坐标，保留负坐标。键盘或快捷启动入口调用时该值为空。窗口命中检测在钩子返回后执行。

`ToolModule::config_specs` 默认组合公共项与工具项。AI 助手由截图、鼠标菜单和待办编辑窗调用，覆盖该方法隐藏无独立用途的触发键。`prepare_save` 在原子写入前校验待保存副本，负责密钥加密或容量检查，失败时不应用新配置。
