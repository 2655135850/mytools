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
| `src/mouse_actions/` | 文件选择、路径复制和剪贴板地址导航菜单 | 已实现 |
| `target/` | 本机启动目录，只保留 `mytools.lnk` 一个入口 | 本地生成，Git 忽略 |
| `docs/` | 项目文档目录（PanKit 两级索引） | 已维护 |
| `AGENTS.md` | PanKit 开发规范与项目硬性约束 | 已维护 |

## 技术栈与环境要求

- **目标平台**：Windows 10 / 11（后台托盘常驻）
- **工具链**：Rust 2024 edition（本机已核实 `rustc 1.100.1`、`stable-x86_64-pc-windows-gnu`）
- **直接依赖**：`windows-sys` 0.59 提供原生 Win32 API，`serde` 和 `serde_json` 用于配置读写
- **界面**：Win32 双缓冲自绘与 ClearType 原生中文渲染
- **配置目录**：用户区唯一规范配置文件 `%APPDATA%\mytools\config.json`

## 启动与打包位置

本机双击项目内的 **`target\mytools.lnk`** 启动当前版本。右键快捷方式选择「打开文件所在的位置」可找到实际程序。

| 用途 | 实际文件 |
| --- | --- |
| 日常调试 | `%USERPROFILE%\source\mytools-build\debug\mytools.exe` |
| 正式打包，仅在明确要求后生成 | `%USERPROFILE%\source\mytools-build\release\mytools.exe` |

发布时只交付一个 `mytools.exe`，新版本沿用同一路径。项目内的快捷方式只用于本机启动。目录管理与更新步骤见 [AGENTS.md](AGENTS.md) 的「单版本目录与打包规范」。

## 编译与运行

在项目根目录的 PowerShell 中执行。新开终端时先设置下方的构建目录，避免 Cargo 在项目 `target\` 内生成多套产物，也避免从低完整性目录运行导致配置无法保存。详见[构建与验证](docs/01-development/01-build.md)。

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:USERPROFILE 'source\mytools-build'
cargo check
cargo test
cargo build
```

如果调试版正在托盘运行，重新构建前先在托盘菜单选择「退出 mytools」，以便 Cargo 覆盖可执行文件。

首次检出项目或没有快捷方式时，可直接运行调试版。

```powershell
& (Join-Path $env:USERPROFILE 'source\mytools-build\debug\mytools.exe')
```

- 启动后静默驻留系统托盘；**双击托盘图标**打开极简主设置界面，**右键托盘**可打开菜单或彻底退出。
- 默认按 **`Alt + Space`** 呼出无选中内部模块快捷启动菜单（可在「App 本体设置」中修改）。

在「App 本体设置」中可开启随 Windows 登录启动，也可以把快捷启动入口录制为鼠标侧键。双击工具列表中的「截图工具」可设置截图触发键、长截图自动滚动速度和保存文件夹。锁定选区后按 `Enter` 复制，按 `Ctrl+S` 保存 PNG，或双击选区贴图。详见[截图工具操作说明](docs/03-screenshot/01-capture.md)。

在桌面或资源管理器选中文件，或在任意应用复制一个本地路径或网页链接，默认按**鼠标侧键 2**呼出快捷操作。选择「前往文件夹」「定位文件」或「打开链接」执行导航。双击工具列表中的「鼠标快捷操作」可修改触发键、选择要显示的操作。点击浮窗外部即可收起快捷启动或文件操作菜单。

## 文档入口

- [文档总索引](docs/README.md)
- [原始需求文档](docs/00-project/01-requirements.md)
- [构建与验证指南](docs/01-development/01-build.md)
- [主体程序模块设计](docs/02-app/01-design.md)
- [截图模块设计](docs/03-screenshot/01-capture.md)
- [鼠标快捷操作](docs/04-mouse-actions/01-actions.md)
