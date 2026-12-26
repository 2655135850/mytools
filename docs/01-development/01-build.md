# 构建与验证

## 1. 环境要求

- 操作系统：Windows 10 / 11（x64）
- Rust 工具链：已核实 `rustc 1.100.1`（`stable-x86_64-pc-windows-gnu`）
- 图标资源编译使用 GNU `windres`。在 PowerShell 执行 `windres --version` 可确认工具可用。本机使用 w64devkit 提供的版本，也可通过 `WINDRES` 指定其可执行文件路径。该工具仅在构建时使用。
- 链接配置：仓库内 [`.cargo/config.toml`](../../.cargo/config.toml) 已为 `x86_64-pc-windows-gnu` 配置 `-C link-self-contained=yes`，强制使用 Rust 自带 MinGW 运行库，避免与系统 `PATH` 中外部 GCC（如 `w64devkit` 缺少 `libgcc_eh`）冲突。

调试配置保留行号信息（`profile.dev.debug = "line-tables-only"`），减少日常重编的符号数据。直接运行已构建的调试程序即可启动托盘。

## 2. 常用命令

在项目根目录执行以下命令。先确认 `target_directory` 和 `build_directory` 均指向项目下的 `.dev\build`，再按需检查、测试或构建。

```powershell
# 核对构建路径
cargo metadata --no-deps --format-version 1 | ConvertFrom-Json | Select-Object target_directory,build_directory

# 静态类型检查
cargo check

# 检查配置、触发、文件操作筛选、菜单定位、识框、标注编辑、PNG 导出和滚动拼接等行为
cargo test

# 本机已安装当前用户及简体中文 OCR 语言包时，同时运行 Windows 系统识别测试
cargo test -- --include-ignored

# 调试构建（在 Cargo 构建目录的 debug 子目录生成 mytools.exe）
cargo build
```

调试构建成功后，按[编译与运行](../../README.md#编译与运行)将 `.dev\build\debug\mytools.exe` 移到 `target\mytools.exe`，同名替换旧版本。失败时保留原入口。日常研发默认不打包，上线版本由用户单独维护。

### 单文件打包

仅在用户明确要求打包时执行。先按上节核实 Cargo 目录并通过检查和测试。打包前核对 `dist` 是项目内的普通目录，若已有同名文件，确认是上次生成的分发副本且未被占用。发现外部链接、用户维护的上线版本或无关文件时，保留原文件，不清空目录。

在项目根目录的 PowerShell 中执行。发布构建完成后只复制 EXE，并核对源文件和分发副本的 SHA-256。

```powershell
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw '发布构建失败，保留旧文件' }
$source = '.\.dev\build\release\mytools.exe'
$package = '.\dist\mytools.exe'
New-Item -ItemType Directory -Path .\dist -Force -ErrorAction Stop | Out-Null
Copy-Item -LiteralPath $source -Destination $package -ErrorAction Stop
if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $package).Hash) {
    throw '打包文件校验失败'
}
Get-ChildItem -LiteralPath .\dist -Force
```

验证 `dist` 仅有 `mytools.exe`。用 Windows 图标提取接口或资源管理器大小图标视图检查深色圆角底板、三个白块和右上角绿块。修改[图标构建脚本](../../src/app/build.rs)时，额外核对 EXE 的 `RT_GROUP_ICON` 含 16、20、24、32、40、48、64、96、128、256 像素的 32 位图标，透明边角正常。无需启动程序即可完成检查。

只分发 `dist\mytools.exe`，不附带图标、密钥、配置、待办数据、构建缓存或安装程序。发布版使用[当前用户的漫游配置目录](../02-app/01-design.md)，不读取项目内的 `.dev\config.json` 和 `.dev\tasks.json`。打包后不自动运行或安装。

单独试运行发布版前，先从托盘退出研发版。两个版本共用单实例互斥体。普通权限的重复启动可能无法唤醒管理员实例的设置窗，此时从已有托盘打开设置。可用 `Get-Process -Name mytools -ErrorAction SilentlyContinue | Select-Object Id, Path` 核对运行路径。

## 3. 项目内构建与清理

仓库的 [`.cargo/config.toml`](../../.cargo/config.toml) 指定 `.dev\build\` 为 Cargo 缓存目录，日常使用默认目标。若路径异常，检查当前终端的 `CARGO_TARGET_DIR`、`CARGO_BUILD_BUILD_DIR` 和命令行参数，避免构建或清理到项目外。显式指定 `--target x86_64-pc-windows-gnu` 时，宿主构建脚本可能调用缺少 `libgcc_eh` 的外部链接器。

核对构建目录后，按需运行 `cargo clean`。保留同级的 `.dev\config.json`、`.dev\tasks.json` 和项目启动文件 `target\mytools.exe`。不要整体删除 `.dev\` 或将 `target\` 作为清理目标。

研发阶段允许将配置目录放在项目外。调试版从项目 `target\mytools.exe` 的实际位置定位 `.dev\config.json`，移动仓库无需为配置路径重新构建。独立运行时的目录规则见[主体设计](../02-app/01-design.md)。遇到配置写入被拒绝时，核对设置页显示的实际路径、写入权限和目录完整性标签，程序和构建缓存仍须留在项目内。

## 4. 运行与调试注意事项

- 程序使用 `#![cfg_attr(not(test), windows_subsystem = "windows")]`：运行 `mytools.exe` 时不会弹出控制台黑窗，而执行 `cargo test` 时仍正常输出测试日志。
- 更新入口时若遇到 `拒绝访问 (os error 5)`，先检查 `target\mytools.exe` 是否仍在运行。右键托盘选择「退出 mytools」后再替换。原路径替换不需要重新设置开机自启动。
- 验证自启动时用隐藏窗口和模拟写入检查切换与回滚。可手动运行 `.\target\mytools.exe --autostart` 检查静默启动和重复启动行为。开发验证不得实际注册开机自启。
- 运行 `cargo test app:: -- --include-ignored` 可额外只读检查本机 Program Files 目录权限和当前账户的任务查询接口。任务计划程序测试只在内存中往返 XML，管理员登录任务的写入在研发版及测试中禁用。无需同意 UAC、安装程序或改动系统启动项。
