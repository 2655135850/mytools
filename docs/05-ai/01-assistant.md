# 识别与翻译

## 设置

1. 双击托盘图标，在主设置窗双击「AI 助手」。选择服务商和翻译目标。
2. 在对应的密码框中输入自己的 API Key，展开模型下拉框或点「刷新」。首次展开自动获取，后续展开使用本次设置窗口内的列表。也可手动填写，留空使用下表默认值。选择或输入模型后，点「保存」生效。
3. 默认中英互译，中文为主的内容译为英语，其他内容译为简体中文。也可指定简体中文、英语或日语。关闭「启用 AI 助手」可隐藏在线入口。

| 服务商 | 默认模型 | 请求地址 |
| --- | --- | --- |
| [DeepSeek](https://api-docs.deepseek.com/guides/vision/) | `deepseek-flash` | `https://api.deepseek.com/chat/completions` |
| [OpenAI](https://developers.openai.com/api/docs/models/gpt-5-mini) | `gpt-5-mini` | `https://api.openai.com/v1/responses` |

OpenAI 使用 [Responses API](https://developers.openai.com/api/docs/guides/migrate-to-responses)，请求设置 `store: false`，只提取助手的最终输出文字。DeepSeek 使用 Chat Completions。更换模型前，确认账户有调用权限、模型支持对应接口。识图及图片翻译还需要支持[图片输入](https://developers.openai.com/api/docs/guides/images-vision)。实际请求使用服务商的 API 额度。

## 刷新模型列表

- DeepSeek 和 OpenAI 各自使用本行对应的密钥，支持已保存的密钥或刚粘贴的新值。清空密钥后不会继续使用原密钥。刷新不会切换服务商或修改已选模型。
- 仅在首次展开空列表或点「刷新」时向对应的 [DeepSeek 模型列表](https://api-docs.deepseek.com/api/list-models/) 或 [OpenAI 模型列表](https://developers.openai.com/api/reference/resources/models/methods/list/) 发起 GET 请求。查询不包含原文、图片和剪贴板内容，不调用生成接口。
- [模型列表](../../src/ai/models.rs)按 ID 排序、去重。当前名称未出现在返回结果中时会提示，仍可保留或改选。列出模型并不保证它支持识图或当前请求接口。查询失败时可以重试或手动输入。
- 更换密钥、恢复默认设置、切换配置窗口或关闭时丢弃相应列表和未返回的查询结果。配置文件只保存选定的模型名和原有设置。

## 操作与数据范围

- 锁定[截图](../03-screenshot/01-capture.md)后，「AI 提取」返回识别原文，「图片翻译」返回译文。只对当前选区及标注进行内存 PNG 编码，不上传其他桌面内容，不改写原图。长截图先点「完成」。原始像素缓冲区上限 96 MiB，PNG 上限 16 MiB，超限时缩小选区。
- [鼠标快捷操作](../04-mouse-actions/01-actions.md)支持直接翻译选中文字。无法读取选区时，只有明确选择「翻译剪贴板文字」才发送对应文字。剪贴板历史不随请求发送。
- 复制图片后可在同一菜单选「AI 提取图片文字」或「AI 翻译图片」。只将该次菜单对应的图像像素重新编码为 PNG 发送，不上传路径、文件名或历史列表。

## 对照与复制

[结果窗口](../../src/ai/result.rs)默认左侧显示原文或原图，右侧显示译文或识别结果。点「收起对照」可让结果占满窗口，再点「展开对照」恢复。可调整窗口大小。鼠标在[原图](../../src/ai/preview.rs)上时可滚轮缩放、按住左键平移、双击还原。

| 操作 | 快捷键 | 效果 |
| --- | --- | --- |
| 复制 | `Ctrl+C` | 复制整个结果，保留窗口。若已在原文或结果中选中文字，快捷键只复制选中部分 |
| 复制并关闭 | `Enter` | 复制整个结果，写入成功后关闭 |
| 关闭 | `Esc` | 直接关闭，保留剪贴板内容 |

请求在工作线程执行。未完成或失败时隐藏复制按钮，回车不会把状态提示写入剪贴板。关闭后丢弃未返回的结果，已发出的请求仍可能计费。

## 排查请求失败

未配置密钥时不会发送请求，点「AI 设置」即可填写。401 或 403 检查密钥和权限，429 检查额度和调用频率。收到 404 时，若服务返回模型不存在的错误码，核对模型名和密钥所属项目的调用权限。其他 404 会显示请求路径，可检查代理与接口可达性。窗口不显示服务端错误原文，不自动切换模型或服务商。

## 密钥管理

[secret.rs](../../src/ai/secret.rs) 使用 Windows 当前用户的 [DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata)。[统一配置](../02-app/01-design.md)的 `tools.ai.settings.deepseek_key` 和 `openai_key` 存放带有 `dpapi:` 前缀的密文。保存后再次打开只显示固定掩码，保持不动会保留原值，全选后粘贴可替换，清空后保存可移除。还原默认设置并保存会清除两把密钥。

更换电脑或 Windows 用户后可能需要重新输入。不要将密钥直接写进 JSON、提交到 Git 或贴入聊天。配置加密不能隔离同一用户权限下运行的所有程序。
