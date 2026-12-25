# 构建与验证

## 1. 环境要求

- 操作系统：Windows 10 / 11（x64）
- Rust 工具链：已核实 `rustc 1.100.1`（`stable-x86_64-pc-windows-gnu`）
- 链接配置：仓库内 [`.cargo/config.toml`](../../.cargo/config.toml) 已为 `x86_64-pc-windows-gnu` 配置 `-C link-self-contained=yes`，强制使用 Rust 自带 MinGW 运行库，避免与系统 `PATH` 中外部 GCC（如 `w64devkit` 缺少 `libgcc_eh`）冲突。

## 2. 常用命令

所有命令均在项目根目录执行：

```powershell
# 静态类型检查
cargo check

# 执行单元测试（覆盖配置原子读写、键值转换、键盘/鼠标触发解析、模块检索与截图识框/选区边界）
cargo test

# 调试构建（生成 target\debug\mytools.exe）
cargo build
```

如需构建精简单文件发布版（按规范仅在明确需要发布时执行）：

```powershell
cargo build --release
```

## 3. 运行与调试注意事项

- 程序使用 `#![cfg_attr(not(test), windows_subsystem = "windows")]`：运行 `mytools.exe` 时不会弹出控制台黑窗，而执行 `cargo test` 时仍正常输出测试日志。
- 若 `target\debug\mytools.exe` 正在后台托盘运行，再次执行 `cargo build` 覆盖二进制文件会报 `拒绝访问 (os error 5)`；请先右键系统托盘选择「退出 mytools」后再重新构建。
