# 10 - 局域网传输

源码入口见 [mod.rs](../../windows/src/lan_transfer/mod.rs) 的 `LanTransfer`、`capture_selection` 和 `shutdown`。[网络模块](../../windows/src/lan_transfer/net.rs)实现服务线程和 LocalSend v2 设备发现。

## 文档列表

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| `01` | [局域网发送与接收](01-transfer.md) | 多目标发送、接收确认、LocalSend 协议与排障 |
