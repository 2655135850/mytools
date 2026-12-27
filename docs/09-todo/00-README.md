# 待办管理

源码入口见 [Windows](../../windows/src/todo/mod.rs) 的 `Todo`、`configure`、`shutdown` 和 [Ubuntu](../../linux/src/todo/mod.rs) 的 `open`、`draft`、`start`。待办存储 `Store` 和任务类型 `Task` 分别由 [Windows 存储模块](../../windows/src/todo/store.rs)和 [Ubuntu 存储模块](../../linux/src/todo/store.rs)提供。

- [01 待办列表、图文导入与到期提醒](01-tasks.md)（[Ubuntu 待办管理](01-tasks.md#ubuntu-待办管理)、[Windows 待办管理](01-tasks.md#windows-待办管理)）
