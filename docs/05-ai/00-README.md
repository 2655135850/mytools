# 05 - AI 助手

[Windows 入口](../../windows/src/ai/mod.rs)为 `Assistant` 和 `submit`。[Ubuntu 入口](../../linux/src/ai/mod.rs)为 `open`、`translate`、`image`、`organize` 和 `organize_image`，另有[模型与会话设置](../../linux/src/ai/settings.rs)和 [HTTPS 客户端](../../linux/src/ai/client.rs)。密钥文本检查见 [Windows 实现](../../windows/src/ai/sensitive.rs)和 [Ubuntu 实现](../../linux/src/ai/sensitive.rs)。

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| 01 | [识别与翻译](01-assistant.md) | [Ubuntu 手动发送与会话密钥](01-assistant.md#ubuntu-操作)、[Windows 设置与结果对照](01-assistant.md#windows-操作)、服务商、模型列表、翻译、识字与待办整理 |
