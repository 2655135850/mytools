# mytools

面向个人使用的 Windows 极简一体化后台效率工具箱。采用纯 Rust + Windows 原生 API（`windows-sys`）开发，无重型 GUI/WebView 依赖，目标编译为单个 `.exe` 可执行文件，由个人在源码中按模块直接维护，不做插件体系与多进程 IPC。

## 目录结构

项目根目录是 Git 仓库，也是 `mytools` 单 crate 的构建目录。

| 路径 | 用途 | 状态 |
| --- | --- | --- |
| `Cargo.toml`、`.cargo/config.toml` | Rust 工程配置与 `windows-gnu` 自包含链接配置 | 已就绪 |
| `src/main.rs` | 极简程序根入口（仅挂接模块并启动 `app::run()`） | 已实现 |
| `src/app/` | 主体程序模块（单实例、后台托盘、主设置窗、统一配置窗、无选中快捷启动浮窗、键盘与鼠标侧键全局触发及配置管理） | 已实现 |
| `src/screenshot/` | 自动识框、可编辑矩形和涂鸦、PNG 保存、贴图、复制、离线文字识别和可调速长截图 | 已实现 |
| `src/mouse_actions/` | 窗口置顶、剪贴板图片、选词翻译、文件选择和地址导航 | 已实现 |
| `src/ai/` | DeepSeek / OpenAI 截图识字、图片翻译和文字翻译 | 需自行填写密钥 |
| `src/clipboard_history/` | 文字、图片和文件的内存历史，点击重新复制 | 已实现 |
| `src/file_search/` | 本机文件和目录的即时搜索、筛选与定位 | 已实现 |
| `src/memory_cleaner/` | 物理内存用量、手动整理进程工作集与系统缓存 | 已实现 |
| `.dev/` | 当前研发配置 `config.json` 与 Cargo 构建目录 `build/` | 本地生成，Git 忽略 |
| `target/` | 本机启动目录，只保留 `mytools.exe` | 本地生成，Git 忽略 |
| `dist/` | 单文件发布版 `mytools.exe` | 按需打包，Git 忽略 |
| `docs/` | 项目文档目录（PanKit 两级索引） | 已维护 |
| `AGENTS.md` | PanKit 开发规范与项目硬性约束 | 已维护 |

## 技术栈与环境要求

- **目标平台**：Windows 10 / 11（后台托盘常驻）
- **工具链**：Rust 2024 edition（本机已核实 `rustc 1.100.1`、`stable-x86_64-pc-windows-gnu`）
- **图标编译**使用 GNU `windres`，运行程序时无需该工具或外置图标文件。
- **直接依赖**：`windows-sys` 0.59 提供原生 Win32 API，`serde` 和 `serde_json` 用于配置读写
- **界面**：Win32 双缓冲自绘与 ClearType 原生中文渲染
- **配置**使用单一 JSON 文件。研发阶段允许外置配置目录，当前使用项目内的 `.dev\config.json`。

## 启动与打包位置

双击项目内的 **`target\mytools.exe`** 即可启动研发版，无需安装。源码、程序和构建产物都保留在项目内。日常研发不打包，上线版本由用户单独维护。详见 [AGENTS.md](AGENTS.md) 的「单版本目录与打包规范」。

明确要求打包时，发布文件为 **`dist\mytools.exe`**，内含与托盘一致的多尺寸图标。详见[单文件打包](docs/01-development/01-build.md#单文件打包)。

## 编译与运行

在项目根目录的 PowerShell 中执行。项目已配置 Cargo 输出到 `.dev\build\`。如有正在运行的版本，更新前先右键托盘图标选择「退出 mytools」。

```powershell
cargo check
cargo test
cargo build
if ($LASTEXITCODE -eq 0) {
    New-Item -ItemType Directory -Path .\target -Force | Out-Null
    Move-Item -LiteralPath .\.dev\build\debug\mytools.exe -Destination .\target\mytools.exe -Force
}
```

验证与清理步骤见[构建与验证](docs/01-development/01-build.md)。需要运行时手动启动 `.\target\mytools.exe`。

- 启动后静默驻留系统托盘；**双击托盘图标**打开极简主设置界面，**右键托盘**可打开菜单或彻底退出。
- 默认按 **`Alt + Space`** 呼出无选中内部模块快捷启动菜单（可在「App 本体设置」中修改）。

「App 本体设置」首行是「开机自启动」开关，默认关闭。正式版打开开关后可在同一行选择「普通权限」或「管理员权限」，点「保存」生效。管理员登录启动要求正式版位于受保护的 `%ProgramFiles%\mytools\mytools.exe`。见[登录启动与管理员权限](docs/02-app/01-design.md#开机自启动)。

「快捷启动入口触发」可录制为鼠标侧键。双击工具列表中的「截图工具」可设置截图触发键、长截图自动滚动速度和保存文件夹。锁定选区后按 `Enter` 复制，按 `Ctrl+S` 保存 PNG，或双击选区贴图。在贴图上按住 `Ctrl` 滚动滚轮可缩放并查看当前百分比。详见[截图工具操作说明](docs/03-screenshot/01-capture.md)。

在桌面或资源管理器选中文件，或在任意应用复制一个本地路径或网页链接，默认按**鼠标侧键 2**呼出快捷操作。选择「前往文件夹」「定位文件」或「打开链接」执行导航。双击工具列表中的「鼠标快捷操作」可修改触发键、选择要显示的操作。

将指针放到程序窗口上，按**鼠标侧键 2**或已设置的触发键，核对图钉旁的标题后选择「置顶窗口」。在同一窗口再次呼出菜单可「取消置顶」。详见[窗口置顶](docs/04-mouse-actions/01-actions.md#窗口置顶)。

点击窗口外部或切换到其他应用会收起设置、快捷启动、鼠标菜单、剪贴板、文件搜索、内存清理及 AI 结果窗，释放本次窗口资源。修改设置请先点「保存」。托盘、全局触发器和已启用的剪贴板监听继续工作。贴图保留置顶，双击可关闭。详见[窗口关闭与资源释放](docs/02-app/01-design.md#窗口关闭与资源释放)。

## 文件搜索

选中一个文件夹或复制它的路径，按**鼠标侧键 2**，选择「在文件夹内搜索」或「在已复制的文件夹内搜索」。输入关键词即可搜索该目录及子目录，点击顶栏路径旁的「×」返回普通搜索。

按 `Alt+Space`，输入「文件搜索」并回车。打开时后台建立索引，可边扫描边搜索。关闭后释放索引和目录监听，重开时保留普通搜索条件并重新扫描。试试 `*.pdf`、`报告 ext:docx;xlsx` 或 `folder:项目`。双击或按 `Enter` 打开，`Ctrl+Enter` 在资源管理器定位，`Ctrl+C` 复制路径。可在主设置窗双击「文件搜索」指定目录和触发键。详见[文件搜索](docs/07-file-search/01-search.md)。

## 内存清理

按 `Alt+Space`，输入「内存清理」或 `ncql`，回车查看内存占用。点「立即清理」或再按一次回车，任务启动后浮窗自动关闭。清理在后台继续，重新打开可查看结果。普通权限仅整理本次登录中可访问的进程工作集。需要清理系统缓存时，点「以管理员身份重启」并确认 Windows 提示。此后只要工具箱驻留托盘，反复清理无需再次确认。点「设置」可以更改[清理项目](docs/08-memory-cleaner/01-clean.md)或绑定专用触发键。

## AI 与剪贴板

双击「AI 助手」，选择 DeepSeek 或 OpenAI，填写对应 API Key。展开模型列表会自动查询，也可点「刷新」重新获取或手动输入模型名，点「保存」生效。密钥按 Windows 当前用户加密后写入现有配置。截图锁定后可点「AI 提取」或「图片翻译」，原「提取文字」仍为本机识别。划选文字后按鼠标快捷操作触发键可直接翻译。在线操作只在你选择后发送。

复制图片或单个本地 PNG、JPEG、BMP 文件后，按**鼠标侧键 2**或自定义触发键，可贴图、保存、离线提字并复制，也能手动选择 AI 提取或翻译。图片操作与剪贴板历史开关独立。

文字和图片翻译自动检测原文语言。在「AI 助手」中设置[目标语言](docs/05-ai/01-assistant.md#自动检测与目标语言)，也可在结果窗右上角临时改选语言，用原文或原图重新翻译。

AI 结果窗支持原文或原图对照。原图可滚轮缩放、拖动平移、双击还原。`Ctrl+C` 复制选中文字或完整结果，`Enter` 复制结果并关闭，`Esc` 直接关闭。

在快捷启动中选择「剪贴板」，点击历史项或按 Enter 重新复制，再到目标应用按 `Ctrl+V`。默认保留 20 条，双击工具设置可调整为 0–100 条或录制独立触发键。设为 0 清空并停止记录，退出时历史清空。

## 文档入口

- [文档总索引](docs/README.md)
- [原始需求文档](docs/00-project/01-requirements.md)
- [构建与验证指南](docs/01-development/01-build.md)
- [主体程序模块设计](docs/02-app/01-design.md)
- [截图模块设计](docs/03-screenshot/01-capture.md)
- [鼠标快捷操作](docs/04-mouse-actions/01-actions.md)
- [AI 助手与密钥设置](docs/05-ai/01-assistant.md)
- [剪贴板历史](docs/06-clipboard-history/01-history.md)
- [内存清理](docs/08-memory-cleaner/01-clean.md)
