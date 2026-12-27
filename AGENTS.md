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
- `windows/` 和 `linux/` 是两个独立的 Rust 工程，分别维护源码、Cargo 清单、锁文件、平台配置和测试。禁止跨工程引用源码、依赖另一个工程的构建产物或在根目录引入公共业务层。代码改动只构建和验证涉及的平台。局域网互通通过 LocalSend v2 协议实现，变更协议行为时检查收发双方。
- Windows 主体程序启动时创建托盘宿主，按需创建设置和快捷启动窗口。[截图工具](docs/03-screenshot/01-capture.md)保留本机 OCR，截图和[鼠标快捷操作](docs/04-mouse-actions/01-actions.md)通过[AI 助手](docs/05-ai/01-assistant.md)提供手动识字与翻译。[剪贴板](docs/06-clipboard-history/01-history.md)独立维护内存历史。[待办管理](docs/09-todo/01-tasks.md)支持从文字和图片创建草稿，通过托盘发送到期通知。
- 详细原始需求见 [原始需求文档](docs/00-project/01-requirements.md)，文档总入口见 [文档总索引](docs/README.md)。

### 目录分工

| 相对路径 | 角色 | 源码入口 / 状态 |
| --- | --- | --- |
| `windows/` | Windows 原生实现，包含 `Cargo.toml`、`Cargo.lock` 与 `src/` | [工程清单](windows/Cargo.toml) |
| `linux/` | Ubuntu Rust + GTK 3 主程序、八个同级工具与收发命令行 | [main.rs](linux/src/main.rs) · `main`、[app/mod.rs](linux/src/app/mod.rs) · `run`、`TOOLS`、`launch` |
| [windows/.cargo/config.toml](windows/.cargo/config.toml) | Windows 自包含链接和构建目录 | [根配置](.cargo/config.toml)供仓库根目录命令引用，Ubuntu 主机无需同步 |
| `windows/src/main.rs` | 极简程序根入口（仅挂接模块与调用 `app::run()`） | [windows/src/main.rs](windows/src/main.rs) · `main` |
| `windows/src/app/` | 主体程序模块（单实例、托盘驻留、主设置窗、统一配置窗、无选中快捷启动浮窗、键盘与鼠标侧键全局触发及配置管理） | [windows/src/app/mod.rs](windows/src/app/mod.rs) · `run`, `build_registry` |
| `windows/src/screenshot/` | 截图工具模块（选区交互、编辑、滚动捕获、导出与本地识别） | [windows/src/screenshot/mod.rs](windows/src/screenshot/mod.rs) · `ScreenshotTool`, `close_if_active` |
| `windows/src/mouse_actions/` | 鼠标快捷操作（窗口置顶、选词、文件选择、剪贴板图片与地址导航） | [windows/src/mouse_actions/mod.rs](windows/src/mouse_actions/mod.rs) · `MouseActions`, `close_if_active` |
| `windows/src/ai/` | 服务商、模型列表、密钥、识别翻译与结果对照窗口 | [windows/src/ai/mod.rs](windows/src/ai/mod.rs) · `Assistant`, `submit` |
| `windows/src/clipboard_history/` | 剪贴板监听、内存历史和重新复制 | [windows/src/clipboard_history/mod.rs](windows/src/clipboard_history/mod.rs) · `ClipboardHistory`, `configure` |
| `windows/src/file_search/` | 文件搜索、内存索引、目录变更监听与结果窗口 | [windows/src/file_search/mod.rs](windows/src/file_search/mod.rs) · `FileSearch`, `shutdown` |
| `windows/src/memory_cleaner/` | [内存清理](docs/08-memory-cleaner/01-clean.md)、会话工作集整理与系统缓存写回 | [windows/src/memory_cleaner/mod.rs](windows/src/memory_cleaner/mod.rs) · `MemoryCleaner`, `shutdown` |
| `windows/src/todo/` | 待办管理、划选与剪贴板导入、本地数据和到期提醒 | [windows/src/todo/mod.rs](windows/src/todo/mod.rs) · `Todo`, `configure`, `shutdown` |
| `windows/src/lan_transfer/` | 局域网按 IP 批量发送、LocalSend 发现与按需接收 | [windows/src/lan_transfer/mod.rs](windows/src/lan_transfer/mod.rs) · `LanTransfer`, `capture_selection`, `shutdown` |
| `docs/` | 项目文档目录（按 PanKit 两级索引维护） | 已维护 |
| `target/` | 唯一构建目录，包含研发入口 `PanTools.exe`、Cargo 缓存 `build/`、测试临时文件和按需生成的 `package/` | Git 忽略，见[构建与验证](docs/01-development/01-build.md) |

`windows/docs/07-file-search/.gitkeep` 仅供[文件搜索测试](windows/src/file_search/window.rs)读取非空目录。项目说明统一放在根目录的 `docs/`。

Windows 各工具均实现 `windows/src/app/module.rs` 中的 `ToolModule`，由主体程序的 `build_registry` 注册。修改模块契约或注册、启动与退出流程时，同步核对各工具的实现和资源清理。

### 硬性开发约束

- **开发阶段无需向后兼容**。本条优先于上方 PanKit 通用规范中的旧数据兼容性检查。接口、配置和数据格式以当前版本需求为准，变更时同步更新当前调用方、测试和文档。确认废弃的配置字段可以移除，保留仍在使用的设置。仅在确有必要时再与用户确认适配范围，默认不保留旧接口、不写迁移逻辑或旧版本兼容性测试。
- **研发阶段不安装程序**。源码、可执行文件、构建缓存和验证产物都必须留在项目内。不得把程序复制到项目外、创建外部启动入口或在开发、验证或打包时注册开机自启。开机自启动默认关闭，仅允许用户在本体设置中主动开启并保存后登记当前用户的普通登录启动项。不要为了绕过权限问题把构建目录移到用户目录或修改系统环境。
- **Windows 用户数据**。所有入口通过 Windows 已知文件夹 `FOLDERID_Profile` 定位当前用户的 `%USERPROFILE%\.PanTools\`，在该目录原子保存 `config.json` 和 `tasks.json`。不按 EXE 或工作目录定位，不自动删除旧数据。设置窗的两个入口打开同一目录并选中对应文件，文件尚未创建时只打开目录。只允许个人配置和数据外置，禁止纳入 Git 或包内。截图等导出沿用用户指定位置，默认保存在系统「图片」目录下的 `PanTools` 子目录。
- **Windows 技术栈与形态**。使用纯 Rust + Windows 原生 API（`windows-sys` 自绘极简风）编写 Windows 个人专属一体化效率工具，追求高性能。目标交付为单个 `.exe` 可执行文件，单进程源码直调，不做插件系统，不引入多进程/多 IPC 架构。
- **严格模块目录管理**。严格遵守“一个模块一个目录”。Windows 主体程序位于 `windows/src/app/`，其余工具模块统一与 `app` 同级放在 `windows/src/<模块名>/`。除单 crate 必需的 `windows/src/main.rs` 根入口外，绝对禁止出现无目录归属的散乱程序文件。
- **范围边界**。当前工具模块以目录分工表为准。未经用户明确要求，不得擅自规划、预设或新建其他工具目录与代码骨架。
- **敏感数据**。Windows 端使用当前用户的 DPAPI 加密密钥，再写入唯一配置。不得在仓库、日志或测试中写入真实密钥。只有显式选择在线操作时才发送对应内容，剪贴板历史仅在内存中保留。
- **Windows 统一设置界面**。本体设置与各工具配置共用同一套配置窗口引擎（`windows/src/app/ui/config_window.rs`）。

### Ubuntu 远程研发与测试红线

- **指定主机**。Ubuntu 研发和测试通过 SSH 连接 `pan@192.168.106.128`（端口 `22`，主机名 `pan-virtual-machine`），不使用 WSL。Windows 工程仍在本机构建。Ubuntu 工具与 `linux/src/app/` 同级，遵守一个模块一个目录。见[桌面操作和平台限制](docs/02-app/01-design.md#ubuntu-桌面)。
- **连接与凭据**。沿用本机 OpenSSH 配置和 `known_hosts` 校验。自动连接时，用当前 Windows 用户的凭据管理器读取普通凭据 `PanTools/SSH/pan@192.168.106.128:22`（`CredReadW`），仅在内存中交给 SSH 客户端。本机可用 Python Paramiko，须加载已知主机并拒绝未知主机。不得把密码写入仓库、日志、命令行参数或远端文件。
- **连接失败**。立即停止远端操作，说明错误并提醒用户核对或更换 IP。认证失败或主机指纹不符时说明具体原因，禁止跳过校验、自动改信新指纹、扫描或改连其他地址。更换 IP 后先核实主机身份，再使用匹配该地址的凭据。
- **唯一允许写入的远端目录**为 `/home/pan/Pan_Work/PanTools` 及其子目录。上传、同步、解压、构建、测试、缓存、临时文件、日志和清理均受此限制。禁止先传至主目录、`/tmp` 等位置再移动，禁止在目录外安装、写入或删除任何项目文件。不得修改远端 SSH 配置或借助提权绕过限制。
- **每次传输或执行前**先核对用户、主机名和指定根目录的物理路径。远程命令须先 `cd -P /home/pan/Pan_Work/PanTools`，确认 `pwd -P` 与指定路径完全一致后才能继续。SFTP 等独立连接须单独核验目标路径。逐项检查实际目标和已有父目录，按路径组件判断归属，拒绝 `..`、符号链接越界、同名前缀目录和指向目录外的解压条目。目录不存在、校验失败或无法保证写入范围时，停止并报告，不得回退到默认工作目录。
- **传输与清理范围**。按任务逐项选择必要文件，将构建输出、依赖缓存和临时目录显式设在指定根目录内。保留已有用户文件，不做整目录镜像删除。清理仅限本次产生且已核对路径的文件。

### Ubuntu 构建与验证

- 只同步 `linux/` 中对应的源码、样式、清单、锁文件和研发脚本，跳过本地构建产物。操作前先执行上面的 SSH 身份与目录校验。
- 在指定远端根目录执行 `bash linux/dev.sh check`、`bash linux/dev.sh test`、`bash linux/dev.sh build`。窗口改动另运行 `bash linux/dev.sh ui-test`。涉及 Wayland 窗口内按键时，使用同一用户的 Wayland 图形会话运行 `bash linux/dev.sh key-test`。涉及 Wayland 截图时运行 `bash linux/dev.sh portal-test`，验证门户协商和合成画面取帧。禁止代用户选择共享内容、写入系统快捷键或更改桌面会话。涉及离线识字时运行 `bash linux/dev.sh ocr-test`。脚本以 Bubblewrap 限定写入范围，检查 Cargo 输出目录。依赖、缓存、临时文件和接收内容均留在远端项目的 `target/`。隔离失败须停止，不能通过禁用隔离继续。
- Ubuntu 桌面运行 `bash linux/dev.sh run`，SSH 终端运行 `bash linux/dev.sh run --help`。配置、待办和截图在 `target/data/`，AI 密钥仅在内存中保存。传输默认 HTTPS，接收须逐批确认。详见[构建与验证](docs/01-development/01-build.md#ubuntu-研发主机)及[Ubuntu 收发](docs/10-lan-transfer/01-transfer.md#ubuntu-收发)。

### Windows 构建与验证

以下命令均在仓库根目录执行，通过 `--manifest-path windows/Cargo.toml` 选择 Windows 工程。根配置引用 `windows/.cargo/config.toml`，为 `x86_64-pc-windows-gnu` 开启 `-C link-self-contained=yes` 以避免与系统外部 GCC 冲突。详细说明见 [构建与验证](docs/01-development/01-build.md)。

项目的 `.cargo/config.toml` 将 Cargo 产物放入 `target\build\`。构建和清理前核对 `cargo metadata --manifest-path windows/Cargo.toml --no-deps --format-version 1` 返回的 `target_directory` 和 `build_directory`，确保两者均指向该目录。测试临时文件也放在 `target\` 内，测试结束后清理本次创建的文件。

构建需要 MinGW GCC、`ar` 和 GNU `windres`（可通过 `WINDRES` 指定）。[图标构建脚本](windows/src/app/build.rs)在 Cargo 输出目录内生成图标资源。调试入口和免安装 EXE 都必须内嵌同一套多尺寸程序图标。

1. 运行 `cargo check --manifest-path windows/Cargo.toml` 检查类型。
2. 运行 `cargo test --manifest-path windows/Cargo.toml`。涉及 OCR 时，按[构建与验证](docs/01-development/01-build.md)核对语言包并运行系统识别测试。
3. 运行 `cargo build --manifest-path windows/Cargo.toml` 构建调试版。成功后按[编译与运行](README.md#编译与运行)使用 `Move-Item` 将 `target\build\debug\PanTools.exe` 移至 `target\PanTools.exe`。

### Windows 单版本目录与打包规范

1. **单一入口**。研发只从 `target\PanTools.exe` 启动，不从 Cargo 中间目录启动程序，不另建快捷方式或备份版本。
2. **更新与清理**。替换前核对进程路径并正常退出占用该文件的托盘实例。构建成功才更新入口，失败时保留可用版本。清理 Cargo 缓存只针对 `target\build\`，禁止整体删除 `target\`。
3. **打包只生成免安装 EXE**。日常研发默认不打包。工程没有安装版、正式版或自动发布流程。用户要求打包时，仅以当前代码构建可独立运行的单文件。打包禁止创建系统启动项、计划任务、安装记录或项目外程序副本。
4. **明确要求打包时**，按[单文件打包](docs/01-development/01-build.md#单文件打包)执行 `cargo build --manifest-path windows/Cargo.toml --release --locked`。`release` 只是优化构建参数。成功后仅复制 `target\build\release\PanTools.exe` 到 `target\package\PanTools.exe`，核对哈希、嵌入图标和目录内容。重复打包保留已有用户文件，个人配置、待办、凭据和构建缓存都不随 EXE 打包。打包不替换 `target\PanTools.exe`，不自动运行程序或写入用户配置。

## 技能索引

当前暂无已登记的项目技能。
