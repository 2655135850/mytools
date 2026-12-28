# 03 - 截图工具模块（screenshot）

源码入口见 [mod.rs](../../windows/src/screenshot/mod.rs) 中的 `ScreenshotTool` 和 `close_if_active`，自动识框见 [detect.rs](../../windows/src/screenshot/detect.rs) 中的 `RectDetector`，选区覆盖层见 [overlay.rs](../../windows/src/screenshot/overlay.rs) 中的 `start_capture` 和 `close_capture`。

## 文档列表

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| `01` | [截图选区、编辑与输出](01-capture.md) | 选区、[标注面板示例](assets/annotation-tools.png)、贴图、导出、滚动拼接、离线识字与 AI 识别翻译 |
