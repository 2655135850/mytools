# 构建与验证

## 1. 环境要求

- 操作系统：Windows 10 / 11（x64）
- Rust 工具链：已核实 `rustc 1.100.1`（`stable-x86_64-pc-windows-gnu`）
- 链接配置：仓库内 [`.cargo/config.toml`](../../.cargo/config.toml) 已为 `x86_64-pc-windows-gnu` 配置 `-C link-self-contained=yes`，强制使用 Rust 自带 MinGW 运行库，避免与系统 `PATH` 中外部 GCC（如 `w64devkit` 缺少 `libgcc_eh`）冲突。

调试配置保留行号信息（`profile.dev.debug = "line-tables-only"`），减少日常重编的符号数据。直接运行已构建的调试程序即可启动托盘。

## 2. 常用命令

本机先按下节设置独立构建目录，再从项目根目录执行以下命令。

```powershell
# 静态类型检查
cargo check

# 检查配置、触发、文件操作筛选、菜单定位、识框、标注编辑、PNG 导出和滚动拼接等行为
cargo test

# 本机已安装当前用户及简体中文 OCR 语言包时，同时运行 Windows 系统识别测试
cargo test -- --include-ignored

# 调试构建（在 Cargo 构建目录的 debug 子目录生成 mytools.exe）
cargo build
```

仅在用户明确要求打包时执行下方命令。发布文件位置和单版本管理规则见[启动与打包位置](../../README.md#启动与打包位置)。

```powershell
cargo build --release
```

## 3. 本机独立构建目录

本机的 `Desktop\Pan_Work\Temp` 目录带低完整性标签。直接在该目录生成并运行的可执行文件曾因 `os error 5` 无法写入用户配置。项目内的 `target\mytools.lnk` 只用于启动独立构建目录中的程序。每次新开 PowerShell 时，先执行下方第一行设置构建目录，再按需构建或运行。

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:USERPROFILE 'source\mytools-build'
cargo build
& (Join-Path $env:CARGO_TARGET_DIR 'debug\mytools.exe')
```

Cargo 在同一目录复用增量产物。后续启动只需最后一行。需要重新链接正在运行的调试版时，先右键托盘选择「退出 mytools」。

若要保留正在运行的托盘实例，可执行 `cargo build --target-dir (Join-Path $env:CARGO_TARGET_DIR 'verify')` 单独验证调试构建。本机使用默认目标即可，显式传入 `--target x86_64-pc-windows-gnu` 时，宿主构建脚本可能调用缺少 `libgcc_eh` 的外部链接器。

## 4. 运行与调试注意事项

- 程序使用 `#![cfg_attr(not(test), windows_subsystem = "windows")]`：运行 `mytools.exe` 时不会弹出控制台黑窗，而执行 `cargo test` 时仍正常输出测试日志。
- 若正在构建的 `mytools.exe` 已在后台托盘运行，再次执行 `cargo build` 覆盖二进制文件会报 `拒绝访问 (os error 5)`；请先右键系统托盘选择「退出 mytools」后再重新构建。
