# Agent 开发规则

<!-- PanKit:begin -->
<!-- PanKit Version: 1.3.0 -->
## PanKit 开发规范

日常开发直接遵循本文件。仅在用户显式调用 PanKit 时执行对应指令。用 `/pankit help` 查看用法，Codex 使用 `$pankit help`。`init` 首次初始化项目，再次调用时重新扫描各仓库，刷新根 `AGENTS.md` 和 `README.md` 中的项目内容。`update` 只升级已有的 PanKit 通用规则。查看帮助、项目状态、技能列表和检查改动时保持只读。新对话可用 `analyze` 只读梳理近期提交、本地改动、验证情况和下一步。

### 编码与验证

- 修改前查看相关实现、调用方和已有工具，优先复用现有逻辑，沿用项目命名、目录和格式。只修改当前需求涉及的部分，保留用户已有改动。
- 多仓库工程按文件所属仓库核对适用规则和 Git 状态。在各模块指定目录执行构建和验证，涉及共享协议或公共库时核对受影响的调用方。实际提交时按授权范围逐仓库检查和提交。
- 公共接口、配置或数据格式变化时检查调用方和旧数据兼容性。引入依赖前先核实项目现有能力，避免无关重构或整文件格式化。
- 注释简明，说明意图、约束和边界原因。修改代码时同步纠正受影响的注释，清理本次产生的临时日志和调试代码。
- 按改动范围执行相关编译、测试或检查，报告实际结果和无法验证的项目。所有平台的上位机程序默认不打包，只有用户明确要求打包时才生成发布目录、压缩包、安装包或其他分发包。

### 文档存放与维护

以下路径均相对于项目根目录。每次新建、修改或移动文档都遵守这些规则，包括普通开发任务。

- 项目说明文档统一放在根目录的 `docs/`。禁止在根目录、源码、模块、测试、脚本或构建目录散放说明文件，禁止另建平行文档目录。根 [README](README.md) 简述项目、主要目录与仓库、编译运行方式和文档入口。根 `AGENTS.md` 维护执行规则、仓库分工及构建验证入口。用户指定路径、工具要求固定位置的文件和技能自身资源按各自约定存放。
- 写之前先查 [文档总索引](docs/README.md) 和对应章节的 `00-README.md`。优先更新已有主题。项目概览和架构归入 `docs/00-project/`，构建、调试和 Git 操作归入 `docs/01-development/`，模块设计、接口、使用及排障归入对应的 `docs/NN-模块名/`。沿用项目已有的等价章节和编号。
- 新业务章节从 `02` 起选用未占用的编号。章节内以 `00-README.md` 为索引，正文从 `01-主题.md` 起编号，超过两位后扩展为三位。配图和附件放在所属章节的 `assets/`。有实际内容才建目录和文件。
- `docs/README.md` 按编号列出章节用途并链接到章节索引。章节索引按编号列出各主题及相对链接。新增、改名、移动或删除文档时，同步修正各级索引和引用。
- 模块的 `00-README.md` 可用一行“源码入口”链接到已核实的入口文件并标明关键符号。提交涉及入口迁移或符号改名时同步校正。索引使用稳定的相对路径和符号名，分析时再定位行号。
- 项目已有进度说明或任务清单时，提交前同步核对本次涉及的目标、待办及阻塞，原地更新已确认的变化。沿用现有记录，避免另建对话交接文件。
- 同一知识点只维护一份准确说明。发现错误直接在原处改正，其他位置链接引用。历史变更留在 Git 中。工作计划、聊天记录、临时排查过程和本次任务总结默认只在对话中反馈。

### 每次 Git 提交前必须执行

只有用户明确要求实际提交时才暂存和提交。检查改动、拟提交说明及日常开发均不构成提交授权。无论通过 PanKit 还是直接要求 Agent 提交，都按以下顺序执行。

1. **确定范围**。核对当前分支、暂存区、工作区和相关未跟踪文件。仅提交指定范围，保留其他改动及暂存选择。仅提交已暂存内容时以暂存区快照为准。
2. **核对文档**。逐项对照拟提交的功能、接口、配置、默认值、构建命令和使用方式。按上方归属更新对应章节，补充遗漏，原地纠错，移除已删除功能的失效说明。仅内部实现变化且已有文档仍准确时跳过写入。
3. **检查位置和索引**。合并本次新增的散落或重复说明到对应主题，核对总索引、章节索引、相对链接、锚点和附件。保留范围外的既有文档。若必要修改超出用户限定范围，先说明并确认。
4. **检查注释并验证**。检查本次改动及直接受影响的注释，纠正失效内容，只为难以看出的意图和约束补充简短说明。执行相关验证，复核最终差异，排除无关文件、临时产物和敏感信息。
5. **一并提交**。将本次代码、注释、配套文档和索引纳入同一次本地提交。优先采用项目既有格式，默认使用 `type(scope): 简洁摘要`，无明确模块时用 `type: 简洁摘要`。提交后核对哈希和剩余改动，汇报文档同步及验证结果。推送需要单独授权。

### 项目技能

- PanKit 提取的技能存放在 `.agents/skills/pankit-<用途>/SKILL.md`。只有用户明确要求提取或更新技能时才修改对应技能。保留其他来源的技能。目标含糊时，询问用户要提取哪项操作。
- 在下方“技能索引”中登记技能链接和适用场景。日常任务匹配时读取并复用相应项目技能，遵守当前授权范围。PanKit 主入口始终由用户显式调用。
<!-- PanKit:end -->

## 项目结构与专属约束

### 仓库与当前状态

- PanTools 为单个 Git 仓库（默认分支 `master`）。Windows 工程的 [windows/Cargo.toml](windows/Cargo.toml) 定义 Rust 包 `pantools` 和唯一的二进制目标 `PanTools`，使用 Rust 2024 edition 和 `x86_64-pc-windows-gnu` 工具链。
- 本仓库只维护 Windows 版 PanTools。局域网收发遵循 [LocalSend v2 协议](docs/10-lan-transfer/01-transfer.md#协议与边界)，变更协议行为时检查收发双方。引用或修改上游代码时保留[许可和版权声明](docs/10-lan-transfer/01-transfer.md#localsend-来源与许可)并标明修改。
- 手动启动无需参数。[登录启动](windows/src/app/startup.rs)使用 `--autostart`，[授权后接手](windows/src/app/elevation.rs)使用 `--start-elevated`。主体程序确认单实例和管理员权限后才创建托盘宿主，按需创建设置和快捷启动窗口。修改启动流程时核对[登录启动与权限](docs/02-app/01-design.md#登录启动与权限)。
- 详细原始需求见 [原始需求文档](docs/00-project/01-requirements.md)，文档总入口见 [文档总索引](docs/README.md)。

### 目录分工

| 相对路径 | 角色 | 源码入口 / 状态 |
| --- | --- | --- |
| `windows/` | Windows 原生实现，包含 `Cargo.toml`、`Cargo.lock` 与 `src/` | [工程清单](windows/Cargo.toml) |
| [windows/.cargo/config.toml](windows/.cargo/config.toml) | Windows 自包含链接和构建目录 | [根配置](.cargo/config.toml)供仓库根目录命令引用 |
| `windows/src/main.rs` | 极简程序根入口（仅挂接模块与调用 `app::run()`） | [windows/src/main.rs](windows/src/main.rs) · `main` |
| `windows/src/app/` | 单实例、托盘、主设置窗、统一配置窗、快捷启动和配置管理。[全局触发](windows/src/app/hotkey.rs)支持键盘组合键、鼠标侧键、中键和长按右键 | [windows/src/app/mod.rs](windows/src/app/mod.rs) · `run`, `build_registry`, `shutdown_runtime` |
| `windows/src/screenshot/` | 截图工具模块（选区交互、编辑、滚动捕获、导出与本地识别） | [windows/src/screenshot/mod.rs](windows/src/screenshot/mod.rs) · `ScreenshotTool`, `close_if_active` |
| `windows/src/mouse_actions/` | [鼠标快捷操作](docs/04-mouse-actions/01-actions.md)（窗口置顶、选词、文件选择、剪贴板图片与地址导航） | [windows/src/mouse_actions/mod.rs](windows/src/mouse_actions/mod.rs) · `MouseActions`, `close_if_active` |
| `windows/src/ai/` | [AI 助手](docs/05-ai/01-assistant.md)的服务商、模型列表、密钥、识字翻译、结果对照与待办整理 | [windows/src/ai/mod.rs](windows/src/ai/mod.rs) · `Assistant`, `submit`, `Client` |
| `windows/src/clipboard_history/` | 剪贴板监听、内存历史和重新复制 | [windows/src/clipboard_history/mod.rs](windows/src/clipboard_history/mod.rs) · `ClipboardHistory`, `configure` |
| `windows/src/file_search/` | [文件搜索](docs/07-file-search/01-search.md)、文件夹内搜索、内存索引、目录变更监听与结果窗口 | [windows/src/file_search/mod.rs](windows/src/file_search/mod.rs) · `FileSearch`, `open_folder`, `shutdown` |
| `windows/src/memory_cleaner/` | [内存清理](docs/08-memory-cleaner/01-clean.md)、会话工作集整理与系统缓存写回 | [windows/src/memory_cleaner/mod.rs](windows/src/memory_cleaner/mod.rs) · `MemoryCleaner`, `shutdown` |
| `windows/src/todo/` | 待办管理、划选与剪贴板导入、本地数据和托盘到期提醒 | [windows/src/todo/mod.rs](windows/src/todo/mod.rs) · `Todo`, `configure`, `shutdown` |
| `windows/src/lan_transfer/` | 局域网按 IP 批量发送、LocalSend 发现与按需接收 | [windows/src/lan_transfer/mod.rs](windows/src/lan_transfer/mod.rs) · `LanTransfer`, `capture_selection`, `shutdown` |
| `docs/` | 项目文档目录（按 PanKit 两级索引维护） | 已维护 |
| `target/` | 唯一构建目录，包含研发入口 `PanTools.exe`、Cargo 缓存 `build/`、测试临时文件和按需生成的 `package/` | Git 忽略，见[构建与验证](docs/01-development/01-build.md) |

`windows/docs/07-file-search/.gitkeep` 仅供[文件搜索测试](windows/src/file_search/window.rs)读取非空目录。项目说明统一放在根目录的 `docs/`。

八个工具均实现 [ToolModule](windows/src/app/module.rs)，由主体程序的 `build_registry` 注册。修改模块契约或注册、启动与退出流程时，同步核对各工具的实现和资源清理。

### 跨模块调用

- [鼠标菜单](windows/src/mouse_actions/actions.rs)复用[截图工具](docs/03-screenshot/01-capture.md)的贴图、保存和本机 OCR，也能在文件夹内搜索、创建待办和发起局域网发送。
- [待办导入](windows/src/todo/intake.rs)与[局域网发送](windows/src/lan_transfer/input.rs)共用 `mouse_actions::SelectionSource`、[剪贴板快照](windows/src/app/clipboard.rs)和 `screenshot::recognition::Image`。[剪贴板历史](docs/06-clipboard-history/01-history.md)独立维护内存记录。
- 截图和鼠标菜单通过 `ai::submit` 发起在线识字或翻译，[待办管理](docs/09-todo/01-tasks.md)通过 `ai::Client` 整理图文。修改[密钥文本检查](windows/src/ai/sensitive.rs)时也要核对剪贴板历史、待办导入和局域网发送。

### 硬性开发约束

- **开发阶段无需向后兼容**。本条优先于上方 PanKit 通用规范中的旧数据兼容性检查。接口、配置和数据格式以当前版本需求为准，变更时同步更新当前调用方、测试和文档。确认废弃的配置字段可以移除，保留仍在使用的设置。仅在确有必要时再与用户确认适配范围，默认不保留旧接口、不写迁移逻辑或旧版本兼容性测试。
- **研发阶段不安装程序**。源码、可执行文件、构建缓存和验证产物都必须留在项目内。不得把程序复制到项目外、创建外部启动入口或在开发、验证或打包时注册开机自启。开机自启动默认关闭，仅允许用户在本体设置中主动开启并保存后登记当前用户的普通登录启动项。不要为了绕过权限问题把构建目录移到用户目录或修改系统环境。
- **Windows 用户数据**。所有入口通过 Windows 已知文件夹 `FOLDERID_Profile` 定位当前用户的 `%USERPROFILE%\.PanTools\`，在该目录原子保存 `config.json` 和 `tasks.json`。不按 EXE 或工作目录定位，不自动删除旧数据。设置窗的两个入口打开同一目录并选中对应文件，文件尚未创建时只打开目录。只允许个人配置和数据外置，禁止纳入 Git 或包内。截图等导出沿用用户指定位置，默认保存在系统「图片」目录下的 `PanTools` 子目录。
- **Windows 技术栈与形态**。使用纯 Rust + Windows 原生 API（`windows-sys` 自绘极简风）编写 Windows 个人专属一体化效率工具，追求高性能。目标交付为单个 `.exe` 可执行文件，单进程源码直调，不做插件系统，不引入多进程/多 IPC 架构。
- **严格模块目录管理**。严格遵守“一个模块一个目录”。Windows 主体程序位于 `windows/src/app/`，其余工具模块统一与 `app` 同级放在 `windows/src/<模块名>/`。除单 crate 必需的 `windows/src/main.rs` 根入口外，绝对禁止出现无目录归属的散乱程序文件。
- **范围边界**。当前工具模块以目录分工表为准。未经用户明确要求，不得擅自规划、预设或新建其他工具目录与代码骨架。
- **敏感数据**。Windows 端使用当前用户的 DPAPI 加密密钥，再写入唯一配置。不得在仓库、日志或测试中写入真实密钥。只有显式选择在线操作时才发送对应内容，剪贴板历史仅在内存中保留。
- **Windows 统一设置界面**。本体设置与各工具配置共用同一套配置窗口引擎（`windows/src/app/ui/config_window.rs`）。

### Windows 构建与验证

以下命令均在仓库根目录执行，通过 `--manifest-path windows/Cargo.toml` 选择 Windows 工程。根配置引用 `windows/.cargo/config.toml`，为 `x86_64-pc-windows-gnu` 开启 `-C link-self-contained=yes` 以避免与系统外部 GCC 冲突。详细说明见 [构建与验证](docs/01-development/01-build.md)。

项目的 `.cargo/config.toml` 将 Cargo 产物和 GNU 编译临时文件放入 `target\build\`。构建和清理前核对 `cargo metadata --manifest-path windows/Cargo.toml --locked --no-deps --format-version 1` 返回的 `target_directory` 和 `build_directory`，确保两者均指向该目录。测试临时文件也放在 `target\` 内，测试结束后清理本次创建的文件。

构建需要 MinGW GCC、`ar` 和 GNU `windres`（可通过 `WINDRES` 指定）。[资源构建脚本](windows/src/app/build.rs)在 Cargo 输出目录内生成图标与 `VERSIONINFO` 版本资源。调试入口和免安装 EXE 都必须内嵌同一套多尺寸程序图标与版本信息。

1. 运行 `cargo check --manifest-path windows/Cargo.toml --locked` 检查类型。
2. 运行 `cargo test --manifest-path windows/Cargo.toml --locked`。涉及 OCR 时，按[Windows 系统识字测试](docs/01-development/01-build.md#windows-系统识字测试)核对语言包并运行系统识别测试。
3. 运行 `cargo build --manifest-path windows/Cargo.toml --locked` 构建调试版。成功后按[编译与运行](README.md#编译与运行)使用 `Move-Item` 将 `target\build\debug\PanTools.exe` 移至 `target\PanTools.exe`。

如需复现 [CI 验证](.github/workflows/ci.yml)，在第 1 步追加 `--all-targets`，再运行 `cargo clippy --manifest-path windows/Cargo.toml --locked --all-targets -- -D warnings`，然后执行第 2 步。

### Windows 单版本目录与打包规范

1. **单一入口**。研发只从 `target\PanTools.exe` 启动，不从 Cargo 中间目录启动程序，不另建快捷方式或备份版本。
2. **更新与清理**。替换前核对进程路径并正常退出占用该文件的托盘实例。构建成功才更新入口，失败时保留可用版本。清理 Cargo 缓存只针对 `target\build\`，禁止整体删除 `target\`。
3. **打包只生成免安装 EXE**。日常研发默认不打包，工程没有安装版。推送 `v*` 标签后，[CI](.github/workflows/ci.yml) 仅在验证通过且标签与 `windows/Cargo.toml` 中的版本号匹配时构建并上传 `PanTools.exe` 和 SHA-256 校验文件到 GitHub Release。本地按用户要求打包时，仅以当前代码构建可独立运行的单文件。打包禁止创建系统启动项、计划任务、安装记录或项目外程序副本。
4. **明确要求打包时**，按[单文件打包](docs/01-development/01-build.md#单文件打包)执行 `cargo build --manifest-path windows/Cargo.toml --release --locked`。`release` 只是优化构建参数。成功后仅复制 `target\build\release\PanTools.exe` 到 `target\package\PanTools.exe`，核对哈希、嵌入图标和目录内容。重复打包保留已有用户文件，个人配置、待办、凭据和构建缓存都不随 EXE 打包。打包不替换 `target\PanTools.exe`，不自动运行程序或写入用户配置。

## 技能索引

当前暂无已登记的项目技能。
