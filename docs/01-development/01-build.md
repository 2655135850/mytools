# 构建与验证

## Ubuntu 研发主机

先按[远程研发与测试红线](../../AGENTS.md#ubuntu-远程研发与测试红线)校验主机和工作目录，使用 SSH/SFTP 只同步 `linux/` 中的源码、样式、研发脚本、清单及锁文件。禁止上传本地 `target/` 或在目录外中转文件。Ubuntu 工程自行维护源码、Cargo 配置和测试，无需上传 Windows 工程或仓库根配置。

远端已核对 Ubuntu 22.04 x86_64、Rust 1.98.1、GTK 3.24、GCC、pkg-config、Python 3、Bubblewrap 和 Broadway。首次构建需要下载 Cargo 依赖。在 `/home/pan/Pan_Work/PanTools` 下按顺序执行。

```bash
bash linux/dev.sh check
bash linux/dev.sh test
bash linux/dev.sh build
bash linux/dev.sh ui-test
```

[研发脚本](../../linux/dev.sh)核对用户、主机名和物理目录。它通过 Bubblewrap 将项目外的宿主文件系统挂为只读，把 Cargo 缓存、进程配置、运行时目录和临时文件重定向到项目内的 `target/`。调试程序位于 `target/build/debug/PanTools`。`ui-test` 使用独立的 Broadway 显示服务测试快捷启动、工具窗口复用、设置、文件索引、标注、模拟侧键事件、快捷操作面板的复用与刷新、局域网接收及退出，无需连接用户桌面。

验证 [Wayland 快捷键](../02-app/01-design.md#ubuntu-快捷键)时，在 Ubuntu 的 Wayland 桌面终端执行 `bash linux/dev.sh key-test`。测试用该会话的键盘映射，在隐藏的 GTK 测试窗口中验证按键的触发与解除。它不会更改桌面快捷键或向前台程序发按键。

[Wayland 截图](../03-screenshot/01-capture.md#ubuntu-截图)需要当前图形会话的 D-Bus、提供 `org.freedesktop.portal.ScreenCast` 的桌面门户、PipeWire、`/usr/bin/gst-launch-1.0` 及 GStreamer 的 `pipewiresrc`、`videoconvert`、`pngenc` 和 `fdsink` 插件。

在 Wayland 桌面终端执行 `bash linux/dev.sh portal-test`。测试先用 `gst-inspect-1.0` 检查 `pipewiresrc` 插件，再向系统门户创建会话、协商来源并关闭会话，随后用 `videotestsrc` 生成测试画面，验证单帧编码与解码，并用 `fdsrc` 检查子进程能否读取传入的文件描述符。测试不会启动桌面共享或读取桌面内容。要验证实际取帧，请运行 `bash linux/dev.sh run screenshot`，在系统对话框中选择一个测试窗口，确认编辑器显示对应画面并可拖动框选。另试一次取消授权，确认可重新选择或手动导入剪贴板图片。

离线识字另用 `bash linux/dev.sh ocr-test` 验证。测试会在独立 GTK 会话里渲染中英文和数字，检查本机识别结果。当前研发机的 `target/ocr/` 内有 Tesseract 4、`libtesseract.so.4`、`liblept.so.5`、`chi_sim.traineddata` 和 `eng.traineddata`。这些文件取自与本机 APT 索引 SHA-256 一致的 Ubuntu 22.04 软件包，仅供本地研发，不提交。识字进程单独使用该目录的库和语言数据。没有项目内引擎时，改用系统已有的 `tesseract`。

在 Ubuntu 图形终端执行 `bash linux/dev.sh run` 打开[桌面主界面](../02-app/01-design.md#ubuntu-桌面)。普通 SSH 会话可用[命令行收发](../10-lan-transfer/01-transfer.md#ubuntu-收发)。以下章节适用于 Windows。

## 1. 环境要求

- 操作系统：Windows 10 / 11（x64）
- Rust 工具链：已核实 `rustc 1.100.1`（`stable-x86_64-pc-windows-gnu`）
- 局域网传输使用的 rustls 以 `ring` 为加密提供方。构建需要 MinGW GCC 与 `ar`，本机由 w64devkit 提供。Cargo 为子进程设置项目内的 `TMPDIR`，GNU 编译中间文件保留在 `target/build/`，无需修改系统环境。
- 图标资源编译使用 GNU `windres`。在 PowerShell 执行 `windres --version` 可确认工具可用。本机使用 w64devkit 提供的版本，也可通过 `WINDRES` 指定其可执行文件路径。该工具仅在构建时使用。
- 链接配置：[根配置](../../.cargo/config.toml)为仓库根命令引用 [Windows 工程配置](../../windows/.cargo/config.toml)，后者为 `x86_64-pc-windows-gnu` 配置 `-C link-self-contained=yes`，强制使用 Rust 自带 MinGW 运行库，避免与系统 `PATH` 中外部 GCC（如 `w64devkit` 缺少 `libgcc_eh`）冲突。

调试配置保留行号信息（`profile.dev.debug = "line-tables-only"`），减少日常重编的符号数据。研发时从 `target\PanTools.exe` 启动托盘。

## 2. 常用命令

在仓库根目录打开 PowerShell。Windows 工程清单位于 [windows/Cargo.toml](../../windows/Cargo.toml)，下列路径均相对于仓库根目录。构建、打包和清理前，先核对实际输出目录以及运行中的程序路径。

```powershell
cargo metadata --manifest-path windows/Cargo.toml --no-deps --format-version 1 | ConvertFrom-Json | Select-Object target_directory,build_directory
Get-Process -Name PanTools -ErrorAction SilentlyContinue | Select-Object Id,Path
```

确认 `target_directory` 和 `build_directory` 均指向项目内的 `target\build\`。若待替换的 EXE 正在运行，从托盘选择「退出 PanTools」。进程路径为空时可能是权限不足，先核实对应实例。

```powershell
# 静态类型检查
cargo check --manifest-path windows/Cargo.toml

# 检查配置、触发、文件操作筛选、菜单定位、识框、标注编辑、PNG 导出、滚动拼接和局域网回环传输等行为
cargo test --manifest-path windows/Cargo.toml

# 本机已安装当前用户及简体中文 OCR 语言包时，同时运行 Windows 系统识别测试
cargo test --manifest-path windows/Cargo.toml -- --include-ignored

# 调试构建（在 Cargo 构建目录的 debug 子目录生成 PanTools.exe）
cargo build --manifest-path windows/Cargo.toml
```

Rust 包名为 `pantools`，二进制目标为 `PanTools`。调试构建成功后，按[编译与运行](../../README.md#编译与运行)使用 `Move-Item` 将 `target\build\debug\PanTools.exe` 移到 `target\PanTools.exe`，同名替换旧版本。失败时保留原入口。日常研发默认不打包。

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

验证本次只向打包目录写入 `target\package\PanTools.exe`，没有替换研发入口 `target\PanTools.exe` 或覆盖个人数据。用 Windows 图标提取接口或资源管理器大小图标视图检查深色圆角底板、三个白块和右上角绿块。修改[图标构建脚本](../../windows/src/app/build.rs)时，额外核对 EXE 的 `RT_GROUP_ICON` 含 16、20、24、32、40、48、64、96、128、256 像素的 32 位图标，透明边角正常。无需启动程序即可完成检查。

只交付 `target\package\PanTools.exe`。构建缓存、个人配置、加密密钥和待办原文均不随程序分发。打包不启动程序、不安装、不注册启动项。

两个免安装入口共用单实例互斥体和[启动授权流程](../02-app/01-design.md#登录启动与权限)。切换入口前先从托盘退出原实例。若重复启动未能唤醒设置窗，可从已有托盘打开设置。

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
- 使用 `cargo test --manifest-path windows/Cargo.toml --locked -- --include-ignored` 检查快捷键、原子保存、启动与托盘逻辑以及已安装的 OCR 语言包。
