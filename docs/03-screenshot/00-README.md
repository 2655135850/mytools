# 03 - 截图工具模块（screenshot）

- Windows 入口见 [mod.rs](../../windows/src/screenshot/mod.rs) 中的 `ScreenshotTool` 和 `close_if_active`，自动识框见 [detect.rs](../../windows/src/screenshot/detect.rs) 中的 `RectDetector`，选区覆盖层见 [overlay.rs](../../windows/src/screenshot/overlay.rs) 中的 `start_capture` 和 `close_capture`。
- Ubuntu 入口见 [mod.rs](../../linux/src/screenshot/mod.rs) 中的 `open` 和 `edit`。Wayland 授权见 [portal.rs](../../linux/src/screenshot/portal.rs) 的 `capture`，单帧读取见 [frame.rs](../../linux/src/screenshot/frame.rs) 的 `capture`。标注与导出见 [editor.rs](../../linux/src/screenshot/editor.rs) 和 [output.rs](../../linux/src/screenshot/output.rs)，滚动拼接见 [scroll.rs](../../linux/src/screenshot/scroll.rs)。

## 文档列表

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| `01` | [截图选区、编辑与输出](01-capture.md) | [Ubuntu 截图](01-capture.md#ubuntu-截图)、Windows 选区与编辑、贴图、导出、滚动拼接、离线识字与 AI 识别翻译 |
