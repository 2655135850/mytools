# mytools

面向个人使用的 Windows 极简一体化后台效率工具箱。采用纯 Rust + Windows 原生 API（`windows-sys`）开发，无重型 GUI/WebView 依赖，目标编译为单个 `.exe` 可执行文件，由个人在源码中按模块直接维护，不做插件体系与多进程 IPC。

## 目录结构

| 路径 | 用途 | 状态 |
| --- | --- | --- |
| `Cargo.toml`、`.cargo/config.toml` | Rust 工程配置与 `windows-gnu` 自包含链接配置 | 已就绪 |
| `src/main.rs` | 极简程序根入口（仅挂接模块并启动 `app::run()`） | 已实现 |
| `src/app/` | 主体程序模块（单实例、后台托盘、主设置窗、统一配置窗、无选中快捷启动浮窗、键盘与鼠标侧键全局触发及配置管理） | 已实现 |
| `src/screenshot/` | 截图工具模块（与 `app` 同级；启用开关、快捷启动入口、组合键启动、自动识框与手动拖拽框选，`Esc` 退出） | 第一阶段已实现 |
| `docs/` | 项目文档目录（PanKit 两级索引） | 已维护 |
| `AGENTS.md` | PanKit 开发规范与项目硬性约束 | 已维护 |

## 技术栈与环境要求

- **目标平台**：Windows 10 / 11（后台托盘常驻）
- **工具链**：Rust（已核实 `rustc 1.100.1`、`stable-x86_64-pc-windows-gnu`）
- **界面与系统能力**：纯 `windows-sys` 原生 Win32 + 双缓冲自绘极简界面 + ClearType 原生中文渲染
- **配置目录**：用户区唯一规范配置文件 `%APPDATA%\mytools\config.json`

## 编译与运行

在项目根目录执行（详细说明见 [构建与验证](docs/01-development/01-build.md)）：

```powershell
cargo check
cargo test
cargo build
```

运行调试版程序：

```powershell
.\target\debug\mytools.exe
```

- 启动后静默驻留系统托盘；**双击托盘图标**打开极简主设置界面，**右键托盘**可打开菜单或彻底退出。
- 默认按 **`Alt + Space`** 呼出无选中内部模块快捷启动菜单（可在「App 本体设置」中修改）。

## 文档入口

- [文档总索引](docs/README.md)
- [原始需求文档](docs/00-project/01-requirements.md)
- [构建与验证指南](docs/01-development/01-build.md)
- [主体程序模块设计](docs/02-app/01-design.md)
- [截图模块设计](docs/03-screenshot/01-capture.md)
