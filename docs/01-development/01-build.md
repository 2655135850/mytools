# 构建与验证

## 1. 环境要求

- 操作系统：Windows 10 / 11（x64）
- Rust 工具链：已核实 `rustc 1.100.1`（`stable-x86_64-pc-windows-gnu`）
- 局域网传输使用的 rustls 以 `ring` 为加密提供方。构建需要 MinGW GCC 与 `ar`，本机由 w64devkit 提供。Cargo 为子进程设置项目内的 `TMPDIR`，GNU 编译中间文件保留在 `target/build/`，无需修改系统环境。
- 图标和版本资源编译使用 GNU `windres`。在 PowerShell 执行 `windres --version` 可确认工具可用。本机使用 w64devkit 提供的版本，也可通过 `WINDRES` 指定其可执行文件路径。该工具仅在构建时使用。
- 链接配置：[根配置](../../.cargo/config.toml)为仓库根命令引用 [Windows 工程配置](../../windows/.cargo/config.toml)，后者为 `x86_64-pc-windows-gnu` 配置 `-C link-self-contained=yes`，强制使用 Rust 自带 MinGW 运行库，避免与系统 `PATH` 中外部 GCC（如 `w64devkit` 缺少 `libgcc_eh`）冲突。

调试配置保留行号信息（`profile.dev.debug = "line-tables-only"`），减少日常重编的符号数据。研发时从 `target\PanTools.exe` 启动托盘。

## 2. 构建和测试

在仓库根目录打开 PowerShell。工程清单位于 [windows/Cargo.toml](../../windows/Cargo.toml)，包名为 `pantools`，唯一的二进制目标为 `PanTools`。构建、打包和清理前，先按[编译与运行](../../README.md#编译与运行)核对 Cargo 输出目录以及运行中的程序路径。进程路径为空时可能是权限不足，请先核实对应实例。

常规检查、测试、构建和更新研发入口的命令见同一节。`--locked` 使用已提交的 [Cargo.lock](../../windows/Cargo.lock)。日常研发默认不打包。

### Windows 系统识字测试

常规测试跳过依赖本机语言包的识别用例。确认已安装当前用户语言和简体中文的 Windows OCR 语言包后，可用以下命令运行包含这些用例的完整测试。

```powershell
cargo test --manifest-path windows/Cargo.toml --locked -- --include-ignored
```

测试使用程序绘制的图片。验证截图工具的交互时，另按[离线提取文字](../03-screenshot/01-capture.md#离线提取文字)检查实际选区。

### 单文件打包

仅在用户明确要求打包时生成免安装单文件。打包前核实 Cargo 目录并通过检查和测试。确认 `target\` 和已存在的 `target\package\` 是项目内普通目录。若已有 `target\package\PanTools.exe`，先确认是上次打包的文件且未被占用。保留用户文件，不清空目录。

在项目根目录的 PowerShell 中执行。`release` 表示 Cargo 优化构建。打包只复制 EXE，完成后核对 SHA-256。

```powershell
cargo build --manifest-path windows/Cargo.toml --release --locked
if ($LASTEXITCODE -ne 0) { throw '构建失败，保留旧文件' }
$source = '.\target\build\release\PanTools.exe'
$package = '.\target\package\PanTools.exe'
New-Item -ItemType Directory -Path .\target\package -Force -ErrorAction Stop | Out-Null
Copy-Item -LiteralPath $source -Destination $package -ErrorAction Stop
if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $package).Hash) {
    throw '打包文件校验失败'
}
Get-ChildItem -LiteralPath .\target\package -Force
```

验证本次只向打包目录写入 `target\package\PanTools.exe`，没有替换研发入口 `target\PanTools.exe` 或覆盖个人数据。用 Windows 图标提取接口或资源管理器大小图标视图检查深色圆角底板、三个白块和右上角绿块，并核对文件属性中的 `FileVersion`/`ProductVersion` 与 `windows/Cargo.toml` 一致。修改[资源构建脚本](../../windows/src/app/build.rs)时，额外核对 EXE 的 `RT_GROUP_ICON` 含 16、20、24、32、40、48、64、96、128、256 像素的 32 位图标，透明边角正常。无需启动程序即可完成检查。

只交付 `target\package\PanTools.exe`。构建缓存、个人配置、加密密钥和待办原文均不随程序分发。打包不启动程序、不安装、不注册启动项。

两个免安装入口共用单实例互斥体和[启动授权流程](../02-app/01-design.md#登录启动与权限)。切换入口前先从托盘退出原实例。若重复启动未能唤醒设置窗，可从已有托盘打开设置。

### 持续集成与标签发布

仓库通过 [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) 在 `windows-latest`（MSYS2 MinGW64 + `stable-x86_64-pc-windows-gnu`）上执行自动检查和标签发布：

- **推送 `master` 或 PR**：执行 `cargo check --all-targets`、`cargo clippy --all-targets -- -D warnings` 与 `cargo test`（均带 `--locked`）。
- **推送 `v*` 标签**：验证通过后校验标签与 `windows/Cargo.toml` 的 `version` 一致（例如 `v0.1.0` 对应 `0.1.0`），构建优化版 `PanTools.exe` 并生成 `PanTools.exe.sha256`，上传至同名 GitHub Release。

创建新 Release 时，工作流单独取回远端标签，核对它指向本次构建的提交后，将标签正文写入 UTF-8 文件并通过 `gh release create --notes-file` 发布。请使用附注标签，在正文中用 Markdown 介绍更新、操作方法和升级注意事项。轻量标签只能取到提交说明。配图链接应指向该标签下的仓库文件，避免后续更新改变历史版本的示例。重新执行已有 Release 的上传步骤时只替换附件，保留发布说明。

## 3. 项目内构建与清理

项目根目录只使用 `target\` 存放构建产物。[`.cargo/config.toml`](../../.cargo/config.toml) 指定 `target\build\` 为 Cargo 缓存目录，日常使用默认目标。若路径异常，检查当前终端的 `CARGO_TARGET_DIR`、`CARGO_BUILD_BUILD_DIR` 和命令行参数，避免构建或清理到项目外。显式指定 `--target x86_64-pc-windows-gnu` 时，宿主构建脚本可能调用缺少 `libgcc_eh` 的外部链接器。

测试临时目录也放在 `target\` 内，测试结束后只清理本次生成的临时文件。确认 Cargo 的两个目录均为 `target\build\` 后，可按需运行 `cargo clean --manifest-path windows/Cargo.toml` 清理缓存。保留研发入口和已有打包产物，禁止整体删除 `target\`。

### 核对用户目录和登录启动

手动验证时，退出已有实例，双击研发入口，确认授权后只显示托盘图标。打开内存清理应显示「管理员」，再次双击 EXE 不应重复请求授权。退出后重新启动并取消授权，确认程序退出、托盘无图标且全局快捷键未启用。自动化测试模拟手动和登录启动的授权结果，不弹出真实 UAC 窗口或更改启动项。

两个入口都通过 `FOLDERID_Profile` 定位当前用户的 `%USERPROFILE%\.PanTools\`。更换 EXE 位置或工作目录不影响该路径。在「App 本体设置」中，分别点击「配置文件路径」和「数据文件路径」，应打开同一目录并分别选中 `config.json` 和 `tasks.json`。文件尚未创建时应只打开目录。

「开机自启动」默认关闭，只有用户主动开启并保存才会登记当前用户的普通登录启动项。启动项记录 EXE 的实际路径，登录时仍需确认管理员授权。若已开启，移动或停用原入口前，先在该入口关闭开关并保存，再从托盘退出。需要继续使用时，可在新入口重新开启并保存。

清理或手动恢复个人数据前，先退出托盘并分别备份新旧位置的文件。若发现多份同名文件，逐一核对，保留原件，避免直接覆盖。详见[主体设计](../02-app/01-design.md)。

## 4. 运行与调试注意事项

- 程序使用 `#![cfg_attr(not(test), windows_subsystem = "windows")]`。运行 `PanTools.exe` 时不会弹出控制台黑窗，执行 `cargo test --manifest-path windows/Cargo.toml` 时仍正常输出测试日志。
- 更新入口时若遇到 `拒绝访问 (os error 5)`，先检查 `target\PanTools.exe` 是否仍在运行。右键托盘选择「退出 PanTools」后再替换。
