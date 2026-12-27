# 07 - 文件搜索

源码入口见 [Windows](../../windows/src/file_search/mod.rs) 的 `FileSearch`、`shutdown` 和 [Ubuntu](../../linux/src/file_search/mod.rs) 的 `open`、`folder`。查询解析 `Input::parse` 由 [Windows](../../windows/src/file_search/query.rs) 和 [Ubuntu](../../linux/src/file_search/query.rs) 各自实现。

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| 01 | [本机文件搜索](01-search.md) | [Ubuntu 文件搜索](01-search.md#ubuntu-文件搜索)、Windows 窗口操作、[查询示例](01-search.md#查询示例)、索引与验证 |
