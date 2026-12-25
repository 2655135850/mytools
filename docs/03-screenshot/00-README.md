# 03 - 截图工具模块（screenshot）

源码入口：[mod.rs](../../src/screenshot/mod.rs) · `ScreenshotTool`, `close_if_active`；自动识框：[detect.rs](../../src/screenshot/detect.rs) · `RectDetector`；选区覆盖层：[overlay.rs](../../src/screenshot/overlay.rs) · `start_capture`, `close_capture`。

## 文档列表

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| `01` | [截图选区捕获设计](01-capture.md) | 设置入口、自动识框与手动拖拽框选状态机、以及 Esc 任意状态退出机制 |
