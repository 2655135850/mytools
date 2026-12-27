# 06 - 剪贴板

[Windows 入口](../../windows/src/clipboard_history/mod.rs)为 `ClipboardHistory` 和 `configure`。[Ubuntu 入口](../../linux/src/clipboard_history/mod.rs)为 `open` 和 `configure`。密钥文本检查 `sensitive_text` 在 [Windows](../../windows/src/ai/sensitive.rs) 和 [Ubuntu](../../linux/src/ai/sensitive.rs) 工程中分别实现。

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| 01 | [剪贴板历史](01-history.md) | [Ubuntu 监听与重新复制](01-history.md#ubuntu-操作)、[Windows 浮窗与格式](01-history.md#windows-操作)、容量和[敏感内容](01-history.md#敏感内容) |
