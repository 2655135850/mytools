# PanTools

PanTools 把截图贴图、选词翻译、剪贴板历史、文件搜索、待办提醒和局域网传输等八个工具放进一个 Windows 托盘程序。按 **Alt+Space** 找工具，选中文字或文件后按 **鼠标侧键 2** 就能直接处理选中内容。

## 下载便携版

**[下载 PanTools.exe · Windows 10 / 11 x64](https://github.com/2655135850/mytools/releases/latest/download/PanTools.exe)**　[查看发布说明](https://github.com/2655135850/mytools/releases/latest) · [SHA-256 校验文件](https://github.com/2655135850/mytools/releases/latest/download/PanTools.exe.sha256) · [历史版本](https://github.com/2655135850/mytools/releases)

单文件免安装。更新时先右键托盘图标，选择「退出 PanTools」，再替换旧程序。设置和待办保存在当前用户目录中。

## 快速上手

1. 双击 `PanTools.exe`，按 Windows 提示确认管理员授权。程序启动后驻留在系统托盘。已有实例运行时再次双击不会重复申请授权。
2. 按 **Alt+Space**，输入工具名、拼音首字母或英文关键词。例如输入 `jt` 打开截图工具，输入 `todo` 找到待办管理。用上下键选择，按回车运行。
3. 双击托盘图标打开工作台。点击工具卡片进入详情，或用卡片上的「打开」「设置」直接操作。详情中的「工具设置」可启用或停用工具、设置专属触发键。左下角的「App 本体设置」可修改快捷启动键和[登录启动选项](docs/02-app/01-design.md#登录启动与权限)。开机自启动默认关闭。
4. 关闭设置窗后程序继续运行。右键托盘图标可查看待办、打开局域网接收或退出程序。

| 工作台 · 管理八个工具 | 快捷启动 · 默认六个入口 |
| :---: | :---: |
| ![工作台概览，一组卡片列出八个工具](docs/02-app/assets/main-window.png) | ![快捷启动，输入关键词筛选工具](docs/02-app/assets/quick-launch.png) |

## 八个工具怎么用

[截图工具](#截图工具) · [鼠标快捷操作](#鼠标快捷操作) · [AI 助手](#ai-助手) · [剪贴板](#剪贴板) · [文件搜索](#文件搜索) · [内存清理](#内存清理) · [待办管理](#待办管理) · [局域网传输](#局域网传输)

以下界面使用示例数据。鼠标快捷操作通过触发键呼出，AI 助手从截图、鼠标菜单或待办编辑窗调用。

### 截图工具

框选区域后，按 `Enter` 复制，按 `Ctrl+S` 保存 PNG，双击选区可贴到桌面置顶。按住 `Ctrl` 滚动滚轮可缩放贴图。需要截取整页时，先点「长截图」，滚动后点「完成」再标注。

- **画箭头**　选择「箭头」，从箭尾拖到要指出的位置。拖动箭身可移动，拖动两端可调整方向和长度。颜色和粗细可单独设置。
- **只删其中一条**　点击「删除」再点笔迹、箭头、文字或矩形边框。也可选中标注后按 `Delete`。误删按 `Ctrl+Z` 恢复。
- **继续编辑贴图**　右键贴图选「编辑 · 箭头」或「删除标注」。从截图直接贴图可保留每条标注。保存成 PNG 后，标注会合并到图片中。

| 先框出第二个文件，再画箭头指向第一个文件 | 点一下矩形边框，保留后画的箭头 |
| :---: | :---: |
| ![删除前，两个文件分别带有箭头和矩形](docs/03-screenshot/assets/before-delete.png) | ![删除后，只有指向验收报告的箭头](docs/03-screenshot/assets/after-delete.png) |

[查看标注面板](docs/03-screenshot/assets/annotation-tools.png) · [学习贴图、长截图和离线识字](docs/03-screenshot/01-capture.md)

### 鼠标快捷操作

| 按鼠标侧键 2 打开菜单 | 菜单随选中内容变化 |
| :---: | --- |
| <img src="docs/04-mouse-actions/assets/quick-menu.png" alt="选中文字后可用的鼠标快捷菜单" width="244"> | **选中文字**可复制纯文本、翻译或创建待办。<br><br>**复制图片**可贴图、保存、离线提取文字、翻译或建待办。<br><br>**选中文件或文件夹**可复制路径、定位目录、在文件夹内搜索或发往局域网设备。<br><br>**指向窗口**可置顶或取消置顶，操作前可在菜单底部核对窗口标题。<br><br>没有侧键时，可在主设置窗为此菜单录制键盘组合键。[查看全部操作](docs/04-mouse-actions/01-actions.md) |

### AI 助手

在工作台进入「AI 助手」，点「工具设置」，选择服务商、模型和目标语言，填入自己的 API 密钥并保存。选中文字后从鼠标菜单点「翻译所选文字」，也可以在截图上点「AI 提取」或「图片翻译」。结果窗左侧显示原文或原图，右侧显示结果，按 `Enter` 复制并关闭。

![AI 助手将箭头操作说明翻译成英语，左右对照](docs/05-ai/assets/ai-result.png)

只需本机识字时选「提取文字」即可。主动发起在线识字、翻译或待办整理时，所选内容会发给配置的服务商，可能产生费用。[配置模型和了解发送范围](docs/05-ai/01-assistant.md)

### 剪贴板

从快捷启动打开「剪贴板」，用上下键选中之前复制的文字、图片或文件，按 `Enter` 重新复制，再到目标窗口按 `Ctrl+V`。默认保留 20 条，仅保存在内存中。设为 0 可停止记录。[查看容量与敏感内容处理](docs/06-clipboard-history/01-history.md)

![剪贴板历史展示文字、文件和图片缩略图](docs/06-clipboard-history/assets/clipboard-history.png)

### 文件搜索

输入 `报告 ext:docx;xlsx` 查找名称中含「报告」的 Word 和 Excel 文件。按 `Enter` 打开选中项，`Ctrl+Enter` 在资源管理器中定位，`Ctrl+C` 复制完整路径。只想查一个目录时，选中文件夹后从鼠标菜单点「在文件夹内搜索」。[查看筛选语法和索引范围](docs/07-file-search/01-search.md)

![文件搜索在指定目录按名称和扩展名筛选报告](docs/07-file-search/assets/file-search.png)

### 内存清理

在快捷启动输入 `ncql` 并回车，先查看内存占用和待清理项目。需要时点击「立即清理」或再次按回车，重新打开可查看执行结果。清理可能让应用下次读取数据时变慢，建议按需使用。[了解各项清理的作用](docs/08-memory-cleaner/01-clean.md)

![内存清理面板显示已用比例、可用容量和待清理项目](docs/08-memory-cleaner/assets/memory-cleaner.png)

### 待办管理

输入 `todo` 打开列表，按 `Ctrl+N` 新建，或按 `Ctrl+V` 导入消息和图片。设置到期时间和重复周期，在编辑窗按 `Ctrl+Enter` 保存。回到列表后，同一快捷键可切换完成状态。图片仅用于本次编辑和整理，提醒通过托盘通知。[查看图文导入、待回复与重复提醒](docs/09-todo/01-tasks.md)

| 按今天、逾期或待回复筛选 | 从图文草稿设置提醒 |
| :---: | :---: |
| ![待办列表与行内操作](docs/09-todo/assets/list.png) | ![编辑待办并设置来源和提醒时间](docs/09-todo/assets/editor.png) |

### 局域网传输

1. 接收方在快捷启动中打开「局域网接收」，等绿色状态点亮起。也可使用兼容 LocalSend v2 的设备。
2. 发送方选中文件、文件夹或文字，按侧键 2 选「局域网发送」。可以继续拖入文件或粘贴图片，勾选一个或多个目标 IP 后点发送。
3. 接收方核对来源和清单，再点「接收」。若未发现设备，可手动输入**接收窗**显示的 IP 和端口。[查看收发设置与排障](docs/10-lan-transfer/01-transfer.md)

| 发送方 · 勾选文件和目标设备 | 接收方 · 核对来源与文件清单 |
| :---: | :---: |
| ![向两台设备发送三份文件](docs/10-lan-transfer/assets/lan-send.png) | ![接收方确认三份文件](docs/10-lan-transfer/assets/lan-receive.png) |

## 目录结构

| 路径 | 用途 |
| --- | --- |
| [windows/Cargo.toml](windows/Cargo.toml)、[windows/Cargo.lock](windows/Cargo.lock) | 唯一的 Rust 工程及依赖锁定文件，包名为 `pantools`，二进制目标为 `PanTools`。 |
| [windows/src/main.rs](windows/src/main.rs)、[windows/src/app/mod.rs](windows/src/app/mod.rs) | 程序入口和托盘宿主。八个工具各自位于 `windows/src/` 下与 `app/` 同级的目录。 |
| [.cargo/config.toml](.cargo/config.toml) | 仓库根目录的 Cargo 输出设置，引用 [Windows 链接配置](windows/.cargo/config.toml)。 |
| [windows/src/app/build.rs](windows/src/app/build.rs) | 构建时生成程序图标和版本资源，版本号取自 `windows/Cargo.toml`。 |
| [.github/workflows/ci.yml](.github/workflows/ci.yml) | 在 Windows 上执行检查、Clippy 和测试，按[版本标签发布便携版](docs/01-development/01-build.md#持续集成与标签发布)。 |
| `target/` | 研发入口、构建缓存和按需生成的免安装程序。Git 忽略此目录。 |
| [docs/](docs/README.md)、[AGENTS.md](AGENTS.md) | 文档总索引和项目开发规则。 |

## 编译与运行

使用 Rust 2024 edition 和 `stable-x86_64-pc-windows-gnu` 工具链，准备 MinGW GCC、`ar` 和 GNU `windres`。完整说明见[构建与验证](docs/01-development/01-build.md)。

在**仓库根目录**打开 PowerShell，先检查构建目录和运行中的实例。

```powershell
cargo metadata --manifest-path windows/Cargo.toml --locked --no-deps --format-version 1 | ConvertFrom-Json | Select-Object target_directory,build_directory
Get-Process -Name PanTools -ErrorAction SilentlyContinue | Select-Object Id,Path
```

确认两个 Cargo 目录都指向仓库内的 `target\build\`。若研发入口正在运行，请先从托盘退出该实例。以下命令只在检查、测试和构建成功后更新研发入口。

```powershell
cargo check --manifest-path windows/Cargo.toml --locked
if ($LASTEXITCODE -ne 0) { throw '类型检查失败' }
cargo test --manifest-path windows/Cargo.toml --locked
if ($LASTEXITCODE -ne 0) { throw '测试失败' }
cargo build --manifest-path windows/Cargo.toml --locked
if ($LASTEXITCODE -ne 0) { throw '构建失败，保留原入口' }
Move-Item -LiteralPath .\target\build\debug\PanTools.exe -Destination .\target\PanTools.exe -Force -ErrorAction Stop
```

## 启动与打包位置

日常研发双击 **`target\PanTools.exe`** 启动，无需命令行参数。只有明确要求[单文件打包](docs/01-development/01-build.md#单文件打包)时才生成 `target\package\PanTools.exe`。两个入口共用同一用户的设置和待办。切换入口前先从托盘退出当前实例。

个人数据保存在 `%USERPROFILE%\.PanTools\`。在「App 本体设置」中点「配置文件路径」或「数据文件路径」可定位 `config.json` 或 `tasks.json`。这两个文件不随程序分发。

## 文档入口

从[文档总索引](docs/README.md)查找各工具的操作说明、配置和排障步骤。开发新工具请先阅读[模块接入方式](docs/02-app/01-design.md#4-新增同级工具模块的接入方式)。

## 开源许可与版权说明

本项目采用 [GPL-3.0](LICENSE) 开源协议。

感谢 LocalSend 项目。局域网传输功能参考其公开协议及上游实现，LocalSend v1.19.0 采用 Apache-2.0 许可证，原版权归 Tien Do Nam 等相关权利人所有。[查看来源与完整许可声明](docs/10-lan-transfer/01-transfer.md#localsend-来源与许可)。

如发现本项目存在版权、商标或其他侵权问题，请联系我核实处理。

**联系 QQ：2655135850**
