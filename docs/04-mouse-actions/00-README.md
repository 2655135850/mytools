# 04 - 鼠标快捷操作（mouse_actions）

- Windows 入口见 [mod.rs](../../windows/src/mouse_actions/mod.rs) 中的 `MouseActions` 和 `close_if_active`。
- Ubuntu 入口见 [mod.rs](../../linux/src/mouse_actions/mod.rs) 中的 `open`，Wayland 侧键与操作面板见 [panel.rs](../../linux/src/mouse_actions/panel.rs) 中的 `install` 和 `open`，X11 窗口判断和置顶见 [window.rs](../../linux/src/mouse_actions/window.rs) 中的 `Target`。

## 文档列表

| 编号 | 文档 | 说明 |
| --- | --- | --- |
| `01` | [鼠标快捷操作](01-actions.md) | [Ubuntu 快捷菜单](01-actions.md#ubuntu-快捷菜单)、[Windows 窗口置顶](01-actions.md#窗口置顶)、触发设置、剪贴板图片、选词翻译、地址识别、菜单分组、操作注册和验证 |
