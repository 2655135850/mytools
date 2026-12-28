# PanTools

PanTools 是一款 Windows 10 / 11（x64）桌面效率工具。九个内置工具随同一个 `PanTools.exe` 运行，通过托盘、快捷启动和鼠标菜单调用。界面使用 Rust 和 Win32 原生 API 绘制。

## 下载便携版

**[⬇️ 直接下载 PanTools.exe（Windows 10 / 11 x64）](https://github.com/2655135850/mytools/releases/latest/download/PanTools.exe)**

单文件免安装，下载后即可运行。首次启动按提示确认管理员授权。
[查看最新版本与发布说明](https://github.com/2655135850/mytools/releases/latest) · [全部历史版本](https://github.com/2655135850/mytools/releases)

## 界面预览

| PanTools 主界面 | 鼠标快捷菜单 |
| :---: | :---: |
| ![PanTools 主界面](docs/02-app/assets/main-window.png) | ![鼠标快捷菜单](docs/04-mouse-actions/assets/quick-menu.png) |

## 快速上手

1. 双击 `PanTools.exe` 并确认管理员授权。程序启动后驻留在系统托盘。首次从源码运行请先完成[编译与运行](#编译与运行)。
2. 按 **Alt+Space** 打开快捷启动，输入工具名或拼音首字母，用上下键选择，按回车或单击运行。
3. 双击托盘图标打开主设置窗。双击工具或按回车进入配置，录制触发键或调整选项后点「保存」。关闭设置窗后程序继续驻留。
4. 右键托盘图标可退出程序。登录自启动默认关闭，详见[登录启动与权限](docs/02-app/01-design.md#登录启动与权限)。

| 工具 | 常用操作 |
| --- | --- |
| [截图工具](docs/03-screenshot/01-capture.md) | 框选后按 `Enter` 复制、`Ctrl+S` 保存 PNG，或双击选区贴图。支持标注、长截图和本机识字。 |
| [鼠标快捷操作](docs/04-mouse-actions/01-actions.md) | 选中文字、文件或复制图片后按鼠标侧键 2 打开菜单。将指针移到窗口上还可切换置顶。 |
| [AI 助手](docs/05-ai/01-assistant.md) | 在主设置窗配置服务商和密钥，从截图、鼠标菜单或待办编辑窗主动发起识字、翻译或整理。 |
| [剪贴板](docs/06-clipboard-history/01-history.md) | 点击历史项或按回车重新复制。默认保留 20 条，仅在内存中保存。 |
| [文件搜索](docs/07-file-search/01-search.md) | 输入 `报告 ext:docx;xlsx` 等条件，按 `Ctrl+Enter` 定位文件，`Ctrl+C` 复制路径。 |
| [内存清理](docs/08-memory-cleaner/01-clean.md) | 在快捷启动输入 `ncql` 并回车查看占用，再按回车开始清理。重新打开可查看结果。 |
| [待办管理](docs/09-todo/01-tasks.md) | 在快捷启动输入 `todo`，按 `Ctrl+V` 导入图文，按 `Ctrl+Enter` 保存。图片只用于编辑和整理。 |
| [局域网传输](docs/10-lan-transfer/01-transfer.md) | 快捷启动选「局域网接收」。发送时选中内容，按侧键 2 选「局域网发送」。收发窗口可分别固定，兼容 LocalSend v2。 |
| [窗口管理](docs/11-window-manager/01-management.md) | 按 `Ctrl+Alt+W` 或在快捷启动选「窗口管理」开启主屏侧栏。点击预览切换，再次触发关闭并恢复布局。 |

## 目录结构

| 路径 | 用途 |
| --- | --- |
| [windows/Cargo.toml](windows/Cargo.toml)、[windows/Cargo.lock](windows/Cargo.lock) | 唯一的 Rust 工程及依赖锁定文件，包名为 `pantools`，二进制目标为 `PanTools`。 |
| [windows/src/main.rs](windows/src/main.rs)、[windows/src/app/mod.rs](windows/src/app/mod.rs) | 程序入口和托盘宿主。九个工具各自位于 `windows/src/` 下与 `app/` 同级的目录。 |
| [.cargo/config.toml](.cargo/config.toml) | 仓库根目录的 Cargo 输出设置，引用 [Windows 链接配置](windows/.cargo/config.toml)。 |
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

日常研发运行 **`target\PanTools.exe`**。只有明确要求[单文件打包](docs/01-development/01-build.md#单文件打包)时才生成 `target\package\PanTools.exe`。两个入口共用同一用户的设置和待办。切换入口前先从托盘退出当前实例。

个人数据保存在 `%USERPROFILE%\.PanTools\`。在「App 本体设置」中点「配置文件路径」或「数据文件路径」可定位 `config.json` 或 `tasks.json`。这两个文件不随程序分发。

## 文档入口

从[文档总索引](docs/README.md)查找各工具的操作说明、配置和排障步骤。开发新工具请先阅读[模块接入方式](docs/02-app/01-design.md#4-新增同级工具模块的接入方式)。

## 开源许可与版权说明

本项目采用 [GPL-3.0](LICENSE) 开源协议。

感谢 LocalSend 项目。局域网传输功能参考其公开协议及上游实现，LocalSend v1.19.0 采用 Apache-2.0 许可证，原版权归 Tien Do Nam 等相关权利人所有。[查看来源与完整许可声明](docs/10-lan-transfer/01-transfer.md#localsend-来源与许可)。

如发现本项目存在版权、商标或其他侵权问题，请联系我核实处理。

**联系 QQ：2655135850**
