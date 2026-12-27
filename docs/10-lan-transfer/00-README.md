# 10 - 局域网传输

[Windows 入口](../../windows/src/lan_transfer/mod.rs)为 `LanTransfer`、`capture_selection` 和 `shutdown`。[Ubuntu 入口](../../linux/src/lan_transfer/mod.rs)为 `open` 和 `cli`，分别进入 [GTK 窗口](../../linux/src/lan_transfer/window.rs)或[命令行](../../linux/src/lan_transfer/cli.rs)。[Windows 网络模块](../../windows/src/lan_transfer/net.rs)和 [Ubuntu 网络模块](../../linux/src/lan_transfer/net.rs)各自实现 `Worker` 与设备发现，通过 LocalSend v2 协议互通。

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| 01 | [局域网发送与接收](01-transfer.md) | [Ubuntu 收发](01-transfer.md#ubuntu-收发)、Windows 批量发送、接收确认、LocalSend 协议与排障 |
