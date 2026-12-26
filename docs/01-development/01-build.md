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

调试构建成功后，按[编译与运行](../../README.md#编译与运行)将 `.dev\build\debug\mytools.exe` 移到 `target\mytools.exe`，同名替换旧版本。失败时保留原入口。日常研发默认不打包。

### 单文件打包

仅在用户明确要求时生成免安装单文件。打包前核实 Cargo 目录并通过检查和测试。确认 `dist` 是项目内普通目录，已有 `mytools.exe` 是上次打包的文件且未被占用。保留可能存在的旧版 `mytools-data` 和其他用户文件，不清空目录。

在项目根目录的 PowerShell 中执行。`release` 表示 Cargo 优化构建。打包只复制 EXE，完成后核对 SHA-256。

```powershell
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw '构建失败，保留旧文件' }
$source = '.\.dev\build\release\mytools.exe'
$package = '.\dist\mytools.exe'
New-Item -ItemType Directory -Path .\dist -Force -ErrorAction Stop | Out-Null
Copy-Item -LiteralPath $source -Destination $package -ErrorAction Stop
if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $package).Hash) {
    throw '打包文件校验失败'
}
Get-ChildItem -LiteralPath .\dist -Force
```

验证本次只生成 `dist\mytools.exe`，没有覆盖个人数据。用 Windows 图标提取接口或资源管理器大小图标视图检查深色圆角底板、三个白块和右上角绿块。修改[图标构建脚本](../../src/app/build.rs)时，额外核对 EXE 的 `RT_GROUP_ICON` 含 16、20、24、32、40、48、64、96、128、256 像素的 32 位图标，透明边角正常。无需启动程序即可完成检查。

只交付 `dist\mytools.exe`，避免将旧目录中的个人配置、加密密钥或待办原文一并分发。打包不启动程序、不安装、不注册启动项。

`target\mytools.exe` 和 `dist\mytools.exe` 都是免安装单文件，共用单实例互斥体。切换入口前先从托盘退出原实例。普通权限的重复启动可能无法唤醒管理员实例的设置窗，此时从已有托盘打开设置。可用 `Get-Process -Name mytools -ErrorAction SilentlyContinue | Select-Object Id, Path` 核对运行路径，权限不足时路径可能为空。

## 3. 项目内构建与清理

仓库的 [`.cargo/config.toml`](../../.cargo/config.toml) 指定 `.dev\build\` 为 Cargo 缓存目录，日常使用默认目标。若路径异常，检查当前终端的 `CARGO_TARGET_DIR`、`CARGO_BUILD_BUILD_DIR` 和命令行参数，避免构建或清理到项目外。显式指定 `--target x86_64-pc-windows-gnu` 时，宿主构建脚本可能调用缺少 `libgcc_eh` 的外部链接器。

核对构建目录后，按需运行 `cargo clean`。不要整体删除 `.dev\` 或将 `target\` 作为清理目标。保留 `.dev\` 和 `dist\mytools-data\` 内已有的旧版配置和待办。

### 核对用户目录和登录启动

两个入口都使用当前用户的 Windows 已知文件夹。漫游设置通常在 `%APPDATA%\mytools\config.json`，本机待办通常在 `%LOCALAPPDATA%\mytools\tasks.json`。更换 EXE 位置或工作目录不影响这两个路径。打开「App 本体设置」，分别点击「配置文件路径」「数据文件路径」旁的「打开目录」可核对实际位置。缺失的目录会先创建。

「开机自启动」默认关闭，只有用户主动开启并保存才会登记当前用户的普通权限登录启动项，不会自动提权。启动项记录 EXE 的实际路径。若已开启，移动或停用原入口前，先在该入口关闭开关并保存，再从托盘退出。需要继续使用时，可在新入口重新开启并保存。

清理或手动恢复个人数据前，先退出托盘并分别备份新旧位置的文件。若发现多份同名文件，逐一核对，保留原件，避免直接覆盖。详见[主体设计](../02-app/01-design.md)。

## 4. 运行与调试注意事项

- 程序使用 `#![cfg_attr(not(test), windows_subsystem = "windows")]`：运行 `mytools.exe` 时不会弹出控制台黑窗，而执行 `cargo test` 时仍正常输出测试日志。
- 更新入口时若遇到 `拒绝访问 (os error 5)`，先检查 `target\mytools.exe` 是否仍在运行。右键托盘选择「退出 mytools」后再替换。
- 使用 `cargo test --locked -- --include-ignored` 检查快捷键、原子保存、启动与托盘逻辑以及已安装的 OCR 语言包。
