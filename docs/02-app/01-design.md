# 主体程序设计与模块接入

## Ubuntu 桌面

在[指定研发目录](../01-development/01-build.md#ubuntu-研发主机)的图形终端运行 `bash linux/dev.sh run`。主界面列出八个工具。输入名称、功能或拼音首字母筛选，方向键选择，回车打开。快捷启动失去焦点后关闭。普通工具窗可点「置顶」，点网格图标返回主界面。局域网传输在同一窗口切换发送与接收。

| 追加到 `bash linux/dev.sh run` 的参数 | 功能 |
| --- | --- |
| `home`、`quick`、`settings`、`quit` | 主界面、快捷启动、设置、退出驻留实例 |
| [`screenshot`](../03-screenshot/01-capture.md#ubuntu-截图)、[`clipboard_history`](../06-clipboard-history/01-history.md#ubuntu-操作) | 截图、剪贴板 |
| [`file_search`](../07-file-search/01-search.md)、[`memory_cleaner`](../08-memory-cleaner/01-clean.md#ubuntu-内存清理) | 文件搜索、内存清理 |
| [`todo`](../09-todo/01-tasks.md)、[`lan_transfer`](../10-lan-transfer/01-transfer.md#ubuntu-收发) | 待办管理、局域网传输 |
| [`mouse_actions`](../04-mouse-actions/01-actions.md#ubuntu-快捷菜单)、[`ai`](../05-ai/01-assistant.md) | 鼠标快捷操作、AI 助手 |

- 同一桌面 D-Bus 会话通过 `io.pantools.Desktop` 转发启动命令。再次打开相同工具会唤回现有窗口。快捷启动已聚焦时再触发可关闭。从剪贴板导入的编辑窗和贴图可分别打开。X11 下再次触发鼠标菜单会收起菜单，Wayland 下则唤回并刷新操作面板。无桌面会话时可用 `--help` 查看终端命令。
- 按 `Ctrl+,` 进入设置。常规页管理主界面与快捷启动组合键、鼠标侧键与托盘。组合键在输入框中录制，按退格清空。保存后生效。
- 「工具与快捷键」可分别启停工具、选择是否加入快捷启动、分配快捷键。「模块选项」提供剪贴板容量、搜索根目录、传输端口、HTTPS 和 AI 设置。保存后重新打开相应工具应用新的搜索与传输参数。
- 托盘依赖 Ayatana AppIndicator 和系统状态指示器服务。开启并可用时关闭主窗口仍保持监听和提醒，点「退出」或按 `Ctrl+Q` 结束进程。托盘不可用或关闭时，关闭全部窗口后结束，后台提醒也会停止。
- Ubuntu 研发数据放在项目的 `target/data/`，包括 `config.json`、`tasks.json`、不含密钥的 `ai.json` 和保存的截图。剪贴板历史和 AI 密钥只保留在进程内存中。

### Ubuntu 快捷键

Ubuntu 快捷启动默认 `Ctrl+Alt+Space`，保留用户已保存的组合键。`Ctrl+Q` 用于退出。GNOME 可能用 `Alt+Space` 打开窗口菜单，遇到冲突请换用空闲组合。

- **X11** 由 [hotkeys.rs](../../linux/src/app/hotkeys.rs) 注册全局按键和鼠标侧键，默认使用侧键 2。若按键已被占用，主界面底部会提示冲突。
- **Wayland** 在 PanTools 窗口内通过 GTK 动作响应组合键，主界面、快捷启动及常规工具窗口支持[鼠标侧键](../04-mouse-actions/01-actions.md#ubuntu-快捷菜单)。当前研发机的桌面没有提供 GlobalShortcuts 接口。要在其他程序中唤起工具，可按下列步骤设置 [GNOME 自定义快捷键](https://help.gnome.org/gnome-help/keyboard-shortcuts-set.html)。

1. 打开「本体设置 → 系统快捷键」，选中快捷启动、主界面、设置或某个已启用的工具，点击「复制启动命令」。
2. 打开 Ubuntu「设置 → 键盘 → 查看及自定义快捷键 → 自定义快捷键」，点击「＋」。填写名称并粘贴命令。快捷启动对应 `/bin/bash /home/pan/Pan_Work/PanTools/linux/dev.sh run quick`，命令使用绝对路径并保留研发隔离。
3. 选择空闲按键并保存。在其他窗口中按下即可启动或唤回该工具。GNOME 中绑定的按键需在系统设置里修改或移除，PanTools 的录制框只修改本程序配置。

## Windows 主体

`windows/src/app/` 是 `PanTools` 的主体程序目录，负责后台驻留、托盘入口、三套极简窗口、单一配置持久化、全局热键调度以及同级内部工具模块的统一注册与直调。

## 1. 内部文件分工

| 文件 | 职责 |
| --- | --- |
| `windows/src/app/mod.rs` | 单实例命名互斥体、Per-Monitor V2 DPI 初始化、隐藏宿主窗口、动作队列与主消息循环 |
| `windows/src/app/module.rs` | `ToolModule` 内部模块契约、`SettingSpec`/`SettingValue` 声明式配置元数据、`ModuleRegistry` 检索与快捷启动筛选 |
| `windows/src/app/config.rs` | 解析 Windows 用户目录、读取 `config.json` 和原子替换保存 |
| [`windows/src/app/startup.rs`](../../windows/src/app/startup.rs) | 核对当前用户的登录启动项，按用户保存的开关变更启用或关闭 |
| [`windows/src/app/elevation.rs`](../../windows/src/app/elevation.rs) | 核对当前进程权限，向 Windows 申请以管理员身份启动当前 EXE |
| `windows/src/app/hotkey.rs` | 统一触发器（键盘组合键 + 鼠标中键/侧键/长按右键）解析、规范化显示与注册管理 |
| `windows/src/app/mouse_trigger.rs` | 低级鼠标钩子 `WH_MOUSE_LL`（仅存在鼠标触发绑定时按需挂载，支持侧键/中键与右键长按判定） |
| `windows/src/app/clipboard.rs` | 剪贴板文字、图片和文件快照读取，以及统一的剪贴板写入接口 |
| [`windows/src/app/build.rs`](../../windows/src/app/build.rs) | 构建时生成 16 至 256 像素的 10 档图标并链接到 EXE，供资源管理器、托盘及设置窗共用 |
| `windows/src/app/theme.rs` | 极简配色规范、DPI 缩放、ClearType 字体、双缓冲绘制辅助及程序图标资源加载 |
| `windows/src/app/tray.rs` | 系统托盘图标管理、资源管理器重启恢复（`TaskbarCreated`）、右键菜单、待办提醒与局域网接收通知 |
| `windows/src/app/ui/main_window.rs` | 固定大小可滚动极简主设置窗（顶部定位搜索、中部工具列表双击进配置、底部 App 本体设置） |
| `windows/src/app/ui/config_window.rs` | 统一极简配置窗口引擎（App 本体设置与所有内置工具配置共用） |
| [`windows/src/app/ui/select.rs`](../../windows/src/app/ui/select.rs) | 固定选项共用单列滚动下拉框，供配置窗和 AI 结果窗使用。弹出时保留原窗口焦点，随所属窗口关闭释放 |
| [快捷启动](../../windows/src/app/ui/quick_launch.rs)、[工具图标](../../windows/src/app/ui/tool_icons.rs) | 快捷启动与主设置窗按模块 ID 共用同一套图标 |
| [`windows/src/app/ui/popup.rs`](../../windows/src/app/ui/popup.rs) | 统一处理临时窗口的外部点击和失活，最后一个窗口关闭时卸载监听 |

## 2. 核心交互闭环

1. **后台常驻与托盘**。确认管理员权限后建立托盘宿主和全局触发。双击托盘按需创建主设置窗，关闭窗口后托盘继续运行。启用「待办管理」时可从托盘右键菜单或点击到期通知打开列表。右键选择「退出 PanTools」会释放全局触发器和托盘图标。
2. **主设置窗**的逻辑尺寸为 `420 × 560`，按显示器 DPI 缩放。顶部搜索栏筛选内置工具。每行左侧的图标与快捷启动一致，图标右下角的绿点表示已启用，灰点表示已停用。用滚轮滚动、上下键选择，双击图标或文字、按回车均可打开对应配置。底部入口打开 App 本体设置。
3. **统一配置窗**的工具页使用逻辑尺寸 `450 × 520`。本体页按六行内容调整高度，小屏幕可滚动。支持 `Toggle`、`Hotkey`、`Select`、`Text`、可刷新且可手动输入的 [`EditableSelect`](../../windows/src/app/ui/choices.rs)、密钥输入框 `Secret` 和可定位文件的 `ReadOnlyPath`。「呼出主界面触发」「快捷启动入口触发」及各工具启动键均可录制键盘组合键或鼠标侧键、中键和长按右键。录制期间暂停全局热键与鼠标钩子并拦截 `Alt+Space` 系统菜单。「鼠标快捷操作」管理菜单触发键，「局域网传输」可单独绑定接收和选中快速发送。保存时校验输入、原子写盘并重新注册触发器。本体设置还提供「开机自启动」「重复启动时打开设置」和两个文件定位入口。
4. **快捷启动浮窗**默认按 `Alt + Space` 在光标所在屏幕呼出，可在本体设置修改触发键。每行左侧显示工具图标，右侧显示已绑定的快捷键。上下键选择后，鼠标在原行内微动会保留键盘选择，移入另一行时才切换。点击图标、文字或按回车，浮窗先关闭再启动工具。按 `Esc`、失焦或点击外部可收起，外部点击会继续传给目标窗口。

两个列表共用工具搜索。输入名称、拼音简称或英文关键词均可筛选，空格分隔的词需要全部匹配。模块注册时会把标识、名称、说明和关键词整理为小写文本。主设置窗筛选时只更新匹配的行号，清空搜索后会滚动到原先选中的工具。快捷启动只显示当前已启用且加入快捷启动的工具。

![内置工具示例，AI 助手已停用](assets/built-in-tools.png)
![快捷启动示例，截图工具已绑定 Ctrl+1](assets/quick-launch.png)

保存前检查本次新增或修改的快捷键。若与其他启用项冲突或无法登记，会保留原配置并显示冲突提示。启动时已存在的热键登记问题在对应设置窗口显示。

### 后台运行与恢复

- 双击程序时，已有实例会检查托盘图标并重新挂接鼠标快捷键。是否同时打开设置由「重复启动时打开设置」决定。重复启动不会改变已有进程的权限。若不同权限的实例之间无法唤醒，程序会提示从托盘操作。
- 仅在有鼠标绑定时启用独立的消息线程，监听侧键、中键和右键长按。线程空闲时阻塞等待输入，命中后异步通知主窗口。这样可以减少界面等待磁盘、剪贴板或系统接口时对[低级鼠标钩子](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelmouseproc)的影响。录制快捷键期间暂停监听。
- 鼠标监听初始化失败后最多重试三次。托盘图标注册失败后最多重试六次。成功后立即取消对应计时器。资源管理器重启或系统从睡眠恢复时，会再次检查托盘和鼠标绑定。
- 关闭设置窗只回收界面。退出托盘或关闭后台宿主时会结束消息循环、注销快捷键并释放单实例锁。

### 窗口关闭与资源释放

- [局域网传输](../10-lan-transfer/01-transfer.md)的发送窗和接收窗可分别固定，重复启动唤回对应窗口。未固定时，点击外部会关闭空闲发送窗或隐藏接收窗。托盘右键可恢复或停止接收。停用模块或退出时释放网络监听。
- 主设置、配置、快捷启动、鼠标快捷操作、剪贴板、文件搜索、内存清理、待办列表和 AI 结果窗共用外部点击检测。点击外部或切换应用时异步关闭，不拦截目标应用的点击。编辑框、同线程原生菜单、下拉列表和所属提示框仍可正常操作。鼠标菜单从其他工具取选区时等待时间有限，详见[鼠标快捷操作](../04-mouse-actions/01-actions.md)。
- 主设置窗和配置窗同时打开时，点回主设置窗只关闭配置，点两窗之外则一起关闭。关闭配置相当于取消，未保存的输入会被丢弃。快捷键录制会结束，恢复原触发器。窗口关闭时销毁控件、字体和画刷，下次打开重新创建。
- [文件搜索](../07-file-search/01-search.md)关闭时取消索引任务并释放结果。[AI 结果](../05-ai/01-assistant.md)关闭后丢弃迟到的响应。[剪贴板](../06-clipboard-history/01-history.md)保留启用的监听和已有历史。
- [内存清理](../08-memory-cleaner/01-clean.md)启动任务后自动关闭浮窗并停止刷新用量。清理在后台继续，托盘退出时等待工作线程结束。
- [待办管理](../09-todo/01-tasks.md)失去焦点时关闭列表，收起编辑窗并在内存中保留未保存的草稿和图片。回到列表点「继续编辑」可恢复。最小化不会丢弃草稿，主动关闭编辑窗或在编辑窗按 `Esc` 会取消编辑。
- 关闭待办窗口后仍可提醒。启用到期提醒且有待提醒事项时，托盘宿主按需启动计时器。停用待办管理或退出程序会停止计时并释放待办窗口和草稿。
- [截图](../03-screenshot/01-capture.md)的全屏选区外仍可重画。点击长截图蓝框和预览窗以外的位置会取消本次长截图。置顶贴图允许跨窗口对照，双击或在右键菜单中关闭后释放。

### 登录启动与权限

手动启动和登录启动都需要管理员权限。取得单实例互斥体后，已具备管理员权限的进程直接启动。普通进程先检查当前账户是否有可用的管理员令牌，再通过 Windows `runas` 申请授权。用户取消时直接退出，无法提权时提示原因并退出。普通进程不会加载个人配置、创建托盘或注册全局触发器。

授权成功后，父进程退出并释放互斥体。带 `--start-elevated` 参数的子进程会再次核对实际权限，确认具备管理员权限后才能接手。托盘已运行时再次双击 EXE 不重复申请授权，是否显示设置窗由「重复启动时打开设置」决定。管理员托盘仅为唤醒和任务栏重建这两条无参数注册消息放行跨权限通知。

「开机自启动」默认关闭。打开本体设置时检查当前账户的 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 中名为 `PanTools` 的值，不在 JSON 内另存开关。只有手动切换并保存时才更新该值。登录后系统以普通权限运行带 `--autostart` 参数的当前 EXE。若已有实例则静默退出，否则按上述流程请求管理员授权。关闭并保存可移除当前程序的启动项。

如果启动项来自其他路径的 PanTools，开关会显示关闭并提示开启后切换路径。保存前会重新核对原值，避免覆盖无关命令或外部修改。读取失败时该行显示「暂不可用」，其他设置仍可修改。自启动登记失败时，已成功保存的快捷键仍然有效。

程序无需安装，不创建计划任务。管理员权限仅在当前进程运行期间有效。


## 3. 唯一配置文件格式

`resolve_user_dir` 通过 Windows 已知文件夹 `FOLDERID_Profile` 获取当前用户主目录，在其中使用 `.PanTools` 子目录。两个入口共用以下文件，移动 EXE 或改变工作目录不会改变文件路径。

| 本体设置入口 | 默认文件位置 | 内容 |
| --- | --- | --- |
| 配置文件路径 | `%USERPROFILE%\.PanTools\config.json` | 快捷键、各工具设置、受当前用户 DPAPI 保护的 AI 密钥 |
| 数据文件路径 | `%USERPROFILE%\.PanTools\tasks.json` | 本机待办、原文与提醒状态 |

两行各有「打开目录」按钮，点击后在同一个文件夹中选中对应文件。文件尚未创建或无法选中时只打开目录，缺失的目录会先创建。程序不会自动删除旧数据。手动清理前请先退出托盘并备份文件。删除 `config.json` 会重置设置，删除 `tasks.json` 会清空待办。若还需取消开机自启动，先在本体设置关闭并保存。

保存时先写同目录的临时文件，再原子替换 `config.json`。待办的启动键、「划选建待办」触发键及提醒偏好保存在 `tools.todo` 下。待办内容和提醒状态另由[待办存储模块](../../windows/src/todo/store.rs)原子写入同一目录的 `tasks.json`。以下为配置结构示例。

```json
{
  "version": 1,
  "app": {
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
    "lan_transfer": {
      "enabled": true,
      "quick_launch": true,
      "hotkey": "",
      "settings": {
        "send_hotkey": "",
        "port": "53317",
        "save_dir": "",
        "auto_accept": false,
        "use_https": true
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
        "lan_send": true,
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

出现写入错误时，设置窗优先显示失败步骤和处理建议。文件路径过长时，可从「配置文件路径」打开所在目录检查只读属性或文件占用情况。[AI 助手](../05-ai/01-assistant.md)使用 Windows 当前用户 DPAPI 保护密钥，JSON 只保存密文或空字符串。[剪贴板](../06-clipboard-history/01-history.md)与[文件搜索](../07-file-search/01-search.md)只保存工具设置，历史记录和索引仅在内存中使用。

## 4. 新增同级工具模块的接入方式

严格遵循“一模块一目录”原则，个人后续新增工具时仅需两步：

1. 在 `windows/src/<模块名>/mod.rs` 实现 `crate::app::module::ToolModule`（声明 `ToolMeta`、可选专属 `setting_specs()` 以及 `launch()` 入口）。
2. 在 `windows/src/main.rs` 声明 `mod <模块名>;`，并在 `windows/src/app/mod.rs` 的 `build_registry()` 中增加一行 `registry.register(...)`。

接入后，该工具将自动获得主设置窗搜索/列表管理、统一风格配置界面、JSON 配置持久化、独立触发键绑定。`ToolMeta.default_hotkey` 用于首次初始化与恢复默认设置。只有 `supports_quick_launch` 为真的工具支持无选中快捷启动。注册时 `ToolModule::mouse_scope` 根据工具配置返回过滤函数。低级钩子只检查前台窗口与剪贴板格式标志，在工具线程读取选中项、剪贴板文字和图片。

侧键、中键和长按右键触发时，`LaunchContext.trigger_point` 随动作队列传递按下时的虚拟屏幕坐标，保留负坐标。键盘或快捷启动入口调用时该值为空。窗口命中检测在钩子返回后执行。

`ToolModule::config_specs` 默认组合公共项与工具项。AI 助手由截图、鼠标菜单和待办编辑窗调用，覆盖该方法隐藏无独立用途的触发键。`prepare_save` 在原子写入前校验待保存副本，负责密钥加密或容量检查，失败时不应用新配置。
