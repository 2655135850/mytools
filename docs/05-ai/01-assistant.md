# 识别与翻译

## 设置

1. 双击托盘图标，在主设置窗双击「AI 助手」。选择服务商和翻译目标。
2. 在对应的密码框中输入自己的 API Key，点击「保存」。两家服务分别保存密钥，每次仅请求所选服务，不自动切换。模型名可编辑，留空时使用下表默认值。
3. 默认中英互译，中文为主的内容译为英语，其他内容译为简体中文。也可指定简体中文、英语或日语。关闭「启用 AI 助手」可隐藏在线入口。

| 服务商 | 默认模型 | 请求地址 |
| --- | --- | --- |
| [DeepSeek](https://api-docs.deepseek.com/guides/vision/) | `deepseek-flash` | `https://api.deepseek.com/chat/completions` |
| [OpenAI](https://developers.openai.com/api/docs/models/gpt-5-mini) | `gpt-5-mini` | `https://api.openai.com/v1/chat/completions` |

更换模型前，请确认账户有调用权限，并且该模型支持 Chat Completions。两项截图操作还需要支持图片输入。实际请求使用服务商的 API 额度。

## 操作与数据范围

- 锁定[截图](../03-screenshot/01-capture.md)后，「AI 提取」返回识别原文，「图片翻译」返回译文。只对当前选区及标注进行内存 PNG 编码，不上传其他桌面内容，不改写原图。长截图先点「完成」。原始像素缓冲区上限 96 MiB，PNG 上限 16 MiB，超限时缩小选区。
- [鼠标快捷操作](../04-mouse-actions/01-actions.md)支持直接翻译选中文字。无法读取选区时，只有明确选择「翻译剪贴板文字」才发送对应文字。剪贴板历史不随请求发送。
- 请求在工作线程执行。结果窗可选择部分文字或点「复制全文」。按 `Esc` 可关闭窗口，未返回的结果会被丢弃，已经发出的请求仍可能计费。
- 未配置密钥时不会发送请求，点「AI 设置」即可填写。网络失败时检查连接，遇到 401 或 403 检查密钥和权限，遇到 429 检查额度和频率。

## 密钥管理

[secret.rs](../../src/ai/secret.rs) 使用 Windows 当前用户的 [DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata)。[统一配置](../02-app/01-design.md)的 `tools.ai.settings.deepseek_key` 和 `openai_key` 存放带有 `dpapi:` 前缀的密文。保存后再次打开只显示固定掩码，保持不动会保留原值，全选后粘贴可替换，清空后保存可移除。还原默认设置并保存会清除两把密钥。

更换电脑或 Windows 用户后可能需要重新输入。不要将密钥直接写进 JSON、提交到 Git 或贴入聊天。配置加密不能隔离同一用户权限下运行的所有程序。
