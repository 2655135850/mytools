# 02 - 主体程序模块（app）

源码入口：[mod.rs](../../windows/src/app/mod.rs) · `run`, `build_registry`；模块契约：[module.rs](../../windows/src/app/module.rs) · `ToolModule`, `ModuleRegistry`。

Ubuntu 的 [app/mod.rs](../../linux/src/app/mod.rs) 以 `TOOLS` 注册工具，由 `run` 建立 GTK 会话，`launch` 分派操作。

## 文档列表

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| `01` | [主体设计与接入说明](01-design.md) | [Ubuntu 桌面](01-design.md#ubuntu-桌面)、[Ubuntu 快捷键](01-design.md#ubuntu-快捷键)、Windows 主程序架构、配置与模块接入 |
