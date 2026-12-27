# PanTools

PanTools 是一套个人桌面效率工具。Windows 版以 Rust 和原生 Win32 API 实现，提供托盘、快捷启动和各项工具。Ubuntu 版使用 Rust 和 GTK 3，通过[桌面主程序](docs/02-app/01-design.md#ubuntu-桌面)打开截图、剪贴板、文件搜索、内存清理、待办、局域网传输、鼠标快捷操作和 AI 助手。

## 目录结构

一个 Git 仓库内有两个独立项目。每端都有自己的源码、依赖清单、锁文件和测试，单独构建无需另一端的文件。局域网收发按 LocalSend v2 协议互通。

| 路径 | 用途 | 状态 |
| --- | --- | --- |
| `windows/` | Windows 原生工程，含 [Cargo.toml](windows/Cargo.toml)、`Cargo.lock` 和源码 | 已实现 |
| `linux/` | Ubuntu [原生程序](linux/src/main.rs)和[研发脚本](linux/dev.sh) | [主程序与八个工具](linux/src/app/mod.rs) |
| [windows/.cargo/config.toml](windows/.cargo/config.toml) | Windows 链接和输出设置 | 仓库根命令由 [.cargo/config.toml](.cargo/config.toml) 引用 |
| `windows/src/main.rs` | 极简程序根入口（仅挂接模块并启动 `app::run()`） | 已实现 |
| `windows/src/app/` | 主体程序模块（单实例、后台托盘、主设置窗、统一配置窗、无选中快捷启动浮窗、键盘与鼠标侧键全局触发及配置管理） | 已实现 |
| `windows/src/screenshot/` | 自动识框、可编辑矩形和涂鸦、PNG 保存、贴图、复制、离线文字识别和可调速长截图 | 已实现 |
| `windows/src/mouse_actions/` | 窗口置顶、剪贴板图片、选词翻译、图文建待办、文件选择和地址导航 | 已实现 |
| `windows/src/ai/` | DeepSeek / OpenAI 截图识字、图文翻译和待办整理 | 需自行填写密钥 |
| `windows/src/clipboard_history/` | 文字、图片和文件的内存历史，点击重新复制 | 已实现 |
| `windows/src/file_search/` | 本机文件和目录的即时搜索、筛选与定位 | 已实现 |
| `windows/src/memory_cleaner/` | 物理内存用量、手动整理进程工作集与系统缓存 | 已实现 |
| `windows/src/todo/` | 待办管理、图文导入、搜索筛选、重复任务和到期提醒 | 已实现 |
| `windows/src/lan_transfer/` | [局域网传输](docs/10-lan-transfer/01-transfer.md)、按 IP 批量发送与按需接收 | 已实现 |
| `target/` | 唯一构建目录，包含研发入口 `PanTools.exe`、Cargo 缓存 `build/`、测试临时文件和按需生成的 `package/` | 本地生成，Git 忽略 |
| `docs/` | 项目文档目录（PanKit 两级索引） | 已维护 |
| `AGENTS.md` | PanKit 开发规范与项目硬性约束 | 已维护 |

## Ubuntu 远程研发

Ubuntu 研发使用 SSH 连接 `pan@192.168.106.128`（端口 `22`，主机名 `pan-virtual-machine`），不使用 WSL。

**远端只允许在 `/home/pan/Pan_Work/PanTools` 及其子目录内传输和写入项目文件**，包括临时文件、缓存和构建产物。每次操作前核对主机和实际路径。连接失败时停止操作，提醒用户核对或更换 IP。详见[远程研发与测试红线](AGENTS.md#ubuntu-远程研发与测试红线)。

本机已配置 SSH 用户。可在 PowerShell 中执行以下只读检查，依次核对用户、主机名和物理路径。手动登录时按 SSH 提示输入密码。

```powershell
ssh -T -o StrictHostKeyChecking=yes pan@192.168.106.128 'cd -P /home/pan/Pan_Work/PanTools && id -un && hostname && pwd -P'
```

在 Ubuntu 桌面终端进入项目目录，构建后打开窗口。

```bash
cd -P /home/pan/Pan_Work/PanTools
bash linux/dev.sh build
bash linux/dev.sh run
```

桌面终端还可用 `bash linux/dev.sh run quick`、`bash linux/dev.sh run settings` 和 `bash linux/dev.sh run todo` 唤起快捷启动、设置和待办。Ubuntu 的快捷启动默认键为 `Ctrl+Alt+Space`。X11 支持全局键和鼠标侧键。Wayland 下录制的按键和[鼠标侧键](docs/04-mouse-actions/01-actions.md#ubuntu-快捷菜单)在应用内生效，跨应用唤起请按[系统快捷键说明](docs/02-app/01-design.md#ubuntu-快捷键)设置。[截图工具](docs/03-screenshot/01-capture.md#ubuntu-截图)可在授权后截取单个屏幕或窗口。

只有 SSH 终端时可用 `bash linux/dev.sh run receive` 接收，使用 `bash linux/dev.sh run --help` 查看发送命令。详见[环境与测试](docs/01-development/01-build.md#ubuntu-研发主机)和[Ubuntu 收发](docs/10-lan-transfer/01-transfer.md#ubuntu-收发)。下文的托盘、快捷键和 EXE 操作适用于 Windows。

## Windows 技术栈与环境要求

- **目标平台**：Windows 10 / 11（后台托盘常驻）
- **工具链**：Rust 2024 edition（本机已核实 `rustc 1.100.1`、`stable-x86_64-pc-windows-gnu`）
- **图标编译**使用 GNU `windres`，运行程序时无需该工具或外置图标文件。
- 局域网传输使用 Tokio、Hyper 和 rustls。构建 `ring` 需要 MinGW GCC 和 `ar`，运行时无需安装 LocalSend。
- **直接依赖**包括提供原生 Win32 API 的 `windows-sys` 0.59，以及读写配置与待办数据的 `serde` 和 `serde_json`。
- **界面**：Win32 双缓冲自绘与 ClearType 原生中文渲染

## 启动与打包位置

日常调试双击 **`target\PanTools.exe`**。仅在明确要求[单文件打包](docs/01-development/01-build.md#单文件打包)时生成 **`target\package\PanTools.exe`**，保留研发入口。两个 EXE 都免安装，同一 Windows 用户共用设置和待办。切换入口前先从托盘退出正在运行的实例。

设置和待办都保存在当前用户的 `%USERPROFILE%\.PanTools\`，移动 EXE 不会改变路径。在「App 本体设置」点击以下任一入口，资源管理器会打开该目录并选中对应文件。文件尚未创建时只打开目录。程序保留旧目录中的个人文件。

| 设置项 | 默认位置 | 内容 |
| --- | --- | --- |
| 配置文件路径 | `%USERPROFILE%\.PanTools\config.json` | 快捷键和工具偏好 |
| 数据文件路径 | `%USERPROFILE%\.PanTools\tasks.json` | 本机待办和提醒状态 |

## 编译与运行

在仓库根目录打开 PowerShell。以下命令通过 `--manifest-path windows/Cargo.toml` 选择 Windows 工程。Rust 包 `pantools` 的唯一二进制目标为 `PanTools`。先核对 Cargo 输出目录和正在运行的程序路径。

```powershell
cargo metadata --manifest-path windows/Cargo.toml --no-deps --format-version 1 | ConvertFrom-Json | Select-Object target_directory,build_directory
Get-Process -Name PanTools -ErrorAction SilentlyContinue | Select-Object Id,Path
```

确认两个 Cargo 目录均指向项目内的 `target\build\`。若研发入口正在运行，先右键托盘图标选择「退出 PanTools」。检查、测试和构建均成功后再更新研发入口。

```powershell
cargo check --manifest-path windows/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw '类型检查失败' }
cargo test --manifest-path windows/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw '测试失败' }
cargo build --manifest-path windows/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw '构建失败，保留原入口' }
Move-Item -LiteralPath .\target\build\debug\PanTools.exe -Destination .\target\PanTools.exe -Force -ErrorAction Stop
```

验证与清理步骤见[构建与验证](docs/01-development/01-build.md)。需要运行时手动启动 `.\target\PanTools.exe`。

- PanTools **必须以管理员身份运行**。双击 EXE 后，请确认 Windows 管理员授权。取消授权或当前账户无法提权时，程序退出，不会驻留托盘。
- **双击托盘图标**打开主设置界面，**右键托盘**可打开菜单或彻底退出。已有实例时，重复双击 EXE 不会再次申请授权。
- 默认按 **`Alt + Space`** 呼出无选中内部模块快捷启动菜单（可在「App 本体设置」中修改）。

在「App 本体设置」中可录制快捷键、调整重复启动行为。「开机自启动」默认关闭。手动打开并保存后，登录时仍需确认 Windows 管理员授权。关闭并保存可移除该项。详见[登录启动与权限](docs/02-app/01-design.md#登录启动与权限)。

「快捷启动入口触发」可录制为鼠标侧键。双击工具列表中的「截图工具」可设置截图触发键、长截图自动滚动速度和保存文件夹。保存文件夹留空时，图片导出到系统「图片」目录下的 `PanTools` 子目录。锁定选区后按 `Enter` 复制，按 `Ctrl+S` 保存 PNG，或双击选区贴图。在贴图上按住 `Ctrl` 滚动滚轮可缩放并查看当前百分比。详见[截图工具操作说明](docs/03-screenshot/01-capture.md)。

在桌面或资源管理器选中文件，或在任意应用复制一个本地路径或网页链接，默认按**鼠标侧键 2**呼出快捷操作。选择「前往文件夹」「定位文件」或「打开链接」执行导航。双击工具列表中的「鼠标快捷操作」可修改触发键、选择要显示的操作。

将指针放到程序窗口上，按**鼠标侧键 2**或已设置的触发键，核对图钉旁的标题后选择「置顶窗口」。在同一窗口再次呼出菜单可「取消置顶」。详见[窗口置顶](docs/04-mouse-actions/01-actions.md#窗口置顶)。

点击窗口外部或切换到其他应用会收起设置、快捷启动、鼠标菜单、剪贴板、文件搜索、内存清理、待办列表及 AI 结果窗，释放本次窗口资源。修改设置请先点「保存」。托盘、全局触发器和已启用的剪贴板监听继续工作。贴图保留置顶，双击可关闭。详见[窗口关闭与资源释放](docs/02-app/01-design.md#窗口关闭与资源释放)。

## 文件搜索

选中一个文件夹或复制它的路径，按**鼠标侧键 2**，选择「在文件夹内搜索」或「在已复制的文件夹内搜索」。输入关键词即可搜索该目录及子目录，点击顶栏路径旁的「×」返回普通搜索。

按 `Alt+Space`，输入「文件搜索」并回车。打开时后台建立索引，可边扫描边搜索。关闭后释放索引和目录监听，重开时保留普通搜索条件并重新扫描。试试 `*.pdf`、`报告 ext:docx;xlsx` 或 `folder:项目`。双击或按 `Enter` 打开，`Ctrl+Enter` 在资源管理器定位，`Ctrl+C` 复制路径。可在主设置窗双击「文件搜索」指定目录和触发键。详见[文件搜索](docs/07-file-search/01-search.md)。

## 内存清理

按 `Alt+Space`，输入「内存清理」或 `ncql`，回车查看内存占用。点「立即清理」或再按一次回车，任务启动后浮窗自动关闭。清理在后台继续，重新打开可查看结果。托盘驻留期间，反复清理无需再次授权。点「设置」可以更改[清理项目](docs/08-memory-cleaner/01-clean.md)或绑定专用触发键。

## 局域网传输

按 `Alt+Space` 选择「局域网接收」，即可查看本机 IP 和端口。默认需手动确认，文件保存到系统下载目录。发送时选中内容后按鼠标侧键 2，点击「局域网发送」，或在主设置的「局域网传输」中录制「选中快速发送」。详见[局域网传输](docs/10-lan-transfer/01-transfer.md)。

## 待办管理

右键托盘选择「待办管理」，或在快捷启动中搜索 `todo`。在列表或编辑窗按 `Ctrl+V` 可连续粘贴文字、截图和多张本机图片。在设置中录制「划选建待办」触发键后，也可直接导入选中文字或选中的多张图片。切换应用后，回到列表点「继续编辑」即可恢复未保存的草稿。

核对缩略图并补充文字后，可以直接填写标题，按 `Ctrl+Enter` 保存。图片不随待办保存。只有点「AI 整理」或「AI 整理图文」才发送内容。图文整理会把当前图片和文字交给支持图片输入的模型，请先检查图中的敏感信息。详见[图文导入与发送范围](docs/09-todo/01-tasks.md#从消息或截图建待办)。

托盘运行时，Windows 通知会提醒到期事项，点击通知可打开列表。在[待办管理](docs/09-todo/01-tasks.md)设置中可关闭提醒或隐藏通知中的标题。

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
- [文件搜索](docs/07-file-search/01-search.md)
- [内存清理](docs/08-memory-cleaner/01-clean.md)
- [待办管理](docs/09-todo/01-tasks.md)
- [局域网传输](docs/10-lan-transfer/01-transfer.md)
