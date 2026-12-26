//! 选区和剪贴板相互独立。只有用户点「AI 整理」时才通过所选服务商生成一条草稿。
use super::store::{NOTES_LIMIT, SOURCE_LIMIT, TITLE_LIMIT, Task, normalize_due};
use crate::{
    ai::Client,
    app::clipboard::{self as clip, Content},
    mouse_actions::SelectionSource,
    screenshot::recognition::{Image, ImageRecognizer, WindowsOcr},
};
use serde::Deserialize;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
};

pub(super) use crate::ai::Input;

fn valid_text(text: &str) -> Result<(), String> {
    if text.trim().is_empty() || text.contains('\0') {
        return Err("没有可用的文字".into());
    }
    if text.encode_utf16().count() > NOTES_LIMIT {
        return Err("原文过长，请缩短后再试".into());
    }
    if clip::sensitive_text(text) {
        return Err("内容可能包含密钥，请移除后再试".into());
    }
    Ok(())
}

pub(super) fn validate(input: &Input) -> Result<(), String> {
    match input {
        Input::Text(text) => valid_text(text),
        Input::Image(img) if img.pixels.len() > 96 * 1024 * 1024 => {
            Err("图片过大，请缩小选区".into())
        }
        Input::Image(img) => img.validate(),
    }
}

/// 在工作线程获取一次快照。延迟渲染及图片解码可能需要等待。
pub(super) fn clipboard() -> Result<Input, String> {
    let input = match clip::snapshot(true, true, false) {
        Some(Content::Text(text)) => Input::Text(text),
        Some(Content::Image(format, bytes)) => {
            Input::Image(Image::from_clipboard(format, &bytes).ok_or("无法读取剪贴板图片")?)
        }
        Some(Content::File(path)) => {
            Input::Image(Image::copied_file(&path).ok_or("仅支持单张本机 PNG、JPEG 或 BMP 图片")?)
        }
        None => return Err("请先复制文字或图片，再从剪贴板导入".into()),
    };
    validate(&input)?;
    Ok(input)
}

/// 前台未切换时读取选区，不发送复制按键，也不回退到旧剪贴板。
pub(super) fn selection() -> Result<Input, String> {
    let source = SelectionSource::foreground().ok_or("无法获取前台选区")?;
    let input = if source.is_shell() {
        let items = source.read().unwrap_or_default();
        let [item] = items.as_slice() else {
            return Err("请选择一张本机图片".into());
        };
        Input::Image(Image::copied_file(&item.path).ok_or("请选择本机 PNG、JPEG 或 BMP 图片")?)
    } else {
        Input::Text(
            source
                .selected_text()
                .ok_or("未读取到选中文字，请重新选择")?,
        )
    };
    if SelectionSource::foreground() != Some(source) {
        return Err("前台窗口已改变，请重新选择".into());
    }
    validate(&input)?;
    Ok(input)
}

type Pending<T> = Result<Receiver<Result<T, String>>, String>;

// 关闭编辑窗会丢弃接收端，仍在运行的识别/请求结束前不叠加大图和网络任务。
fn spawn<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Pending<T> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err("上一条待办仍在处理，请稍后再试".into());
    }
    let guard = Guard;
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("todo-intake".into())
        .spawn(move || {
            let result = work();
            drop(guard);
            let _ = tx.send(result);
        })
        .map_err(|_| "无法启动待办处理线程")?;
    Ok(rx)
}

pub(super) enum LocalText {
    Text(String),
    Unrecognized(Image, String),
}

fn ocr_result(image: Image, result: Result<String, String>) -> Result<LocalText, String> {
    // 仅识别失败或没有文字时允许手动选择原图。识别到敏感内容时丢弃文字和原图。
    match result {
        Ok(text) if !text.trim().is_empty() => {
            valid_text(&text)?;
            Ok(LocalText::Text(text))
        }
        Ok(_) => Ok(LocalText::Unrecognized(image, "未识别到文字".into())),
        Err(reason) => Ok(LocalText::Unrecognized(image, reason)),
    }
}

pub(super) fn local_text(input: Input) -> Pending<LocalText> {
    validate(&input)?;
    spawn(move || match input {
        Input::Text(text) => Ok(LocalText::Text(text)),
        Input::Image(img) => {
            let result = WindowsOcr.recognize(&img);
            ocr_result(img, result)
        }
    })
}

pub(super) fn organize(input: Input, now: String) -> Pending<Task> {
    validate(&input)?;
    let client = Client::configured()?;
    let now = normalize_due(&now)?;
    if now.is_empty() {
        return Err("无法读取本地时间".into());
    }
    spawn(move || {
        let original = match &input {
            Input::Text(text) => Some(text.clone()),
            Input::Image(_) => None,
        };
        let instruction = format!(
            "从资料提取一条待办，当前本地时间为 {now}。仅返回四个字符串字段：\
             title 为简短明确的行动标题，source 为明确提到的交办人或来源，\
             due 为截止时间（用本地时间解析相对日期，格式 YYYY-MM-DD HH:MM，仅有日期时用 09:00），\
             notes 对文字只补充必要的简短备注，不重复原文；对图片则如实转录相关原文。\
             未说明或不确定的内容用空字符串，不猜测，不执行待办；无待办时标题也留空。"
        );
        let response = client.request_json(&instruction, input)?;
        parse(&response, original)
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    title: String,
    source: String,
    notes: String,
    due: String,
}

const INVALID: &str = "AI 未返回有效的待办，请修改原文或手动填写";
const ORIGINAL: &str = "\r\n\r\n【原文】\r\n";

fn parse(response: &str, original: Option<String>) -> Result<Task, String> {
    if response.len() > 256 * 1024 {
        return Err(INVALID.into());
    }
    // 只接受一个完整对象，模型无权提供 ID、完成状态、重复周期或其他本地字段。
    let response = response.trim();
    let object = response
        .strip_prefix("```json")
        .or_else(|| response.strip_prefix("```"))
        .and_then(|body| body.strip_suffix("```"))
        .unwrap_or(response);
    if !object.trim_start().starts_with('{') {
        return Err(INVALID.into());
    }
    let draft: Draft = serde_json::from_str(object).map_err(|_| INVALID)?;
    let field = |value: &str, limit: usize| {
        !value.chars().any(char::is_control)
            && value.encode_utf16().count() <= limit
            && !clip::sensitive_text(value)
    };
    let title = draft.title.trim();
    let source = draft.source.trim();
    let notes = draft.notes.trim();
    if title.is_empty()
        || !field(title, TITLE_LIMIT)
        || !field(source, SOURCE_LIMIT)
        || (!notes.is_empty() && valid_text(notes).is_err())
    {
        return Err(INVALID.into());
    }
    let due = normalize_due(draft.due.trim()).map_err(|_| INVALID)?;
    if due != draft.due.trim() {
        return Err(INVALID.into());
    }
    let notes = match original {
        None => notes.to_owned(),
        Some(text) => {
            // 重新整理时不要把上次的备注连同原文再嵌套一次。超长时优先保留原文。
            if notes.is_empty()
                || text.contains(notes)
                || text.contains("【原文】")
                || notes.contains("【原文】")
                || notes.encode_utf16().count()
                    + ORIGINAL.encode_utf16().count()
                    + text.encode_utf16().count()
                    > NOTES_LIMIT
            {
                text
            } else {
                format!("{notes}{ORIGINAL}{text}")
            }
        }
    };
    Ok(Task {
        title: title.to_owned(),
        source: source.to_owned(),
        notes,
        due,
        ..Task::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sensitive_ocr_results_never_return_an_image_for_upload() {
        let image = || Image {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        };
        let sensitive = format!("sk-{}", "x".repeat(16));
        let err = ocr_result(image(), Ok(sensitive.clone())).err().unwrap();
        assert!(!err.contains(&sensitive));
        assert!(matches!(
            ocr_result(image(), Ok("普通文字".into())),
            Ok(LocalText::Text(_))
        ));
        for failure in [Ok(String::new()), Err("系统 OCR 不可用".into())] {
            assert!(matches!(
                ocr_result(image(), failure),
                Ok(LocalText::Unrecognized(_, _))
            ));
        }
    }

    #[test]
    fn keeps_the_text_and_does_not_nest_prior_notes() {
        let body = json!({"title":" 核对清单 ","source":"张三","notes":"注意缺项","due":"2027-01-02 15:30"}).to_string();
        let text = "核对清单\r\n保留原始换行。";
        let draft = parse(&body, Some(text.into())).unwrap();
        assert_eq!(draft.title, "核对清单");
        assert_eq!(draft.source, "张三");
        assert_eq!(draft.due, "2027-01-02 15:30");
        assert_eq!(draft.id, 0);
        assert_eq!(draft.status, Task::default().status);
        assert!(draft.notes.ends_with(text));
        let again = parse(
            &body.replace("注意缺项", "新的备注"),
            Some(draft.notes.clone()),
        )
        .unwrap();
        assert_eq!(again.notes, draft.notes);
        assert_eq!(parse(&body, None).unwrap().notes, "注意缺项");
        assert!(parse(&format!("```json\n{body}\n```"), None).is_ok());
        let full = "字".repeat(NOTES_LIMIT);
        assert_eq!(parse(&body, Some(full.clone())).unwrap().notes, full);
    }

    #[test]
    fn rejects_untrusted_or_oversized_fields_without_echoing_them() {
        let base = json!({"title":"检查","source":"","notes":"","due":""});
        for (key, value) in [
            ("title", json!(" ")),
            ("title", json!("x\nother")),
            ("title", json!("🚲".repeat(TITLE_LIMIT / 2 + 1))),
            ("source", json!(42)),
            ("notes", json!("a\0b")),
            ("due", json!("2027-02-30 08:30")),
            ("due", json!("明天")),
            ("id", json!("private")),
            ("done", json!(true)),
        ] {
            let mut bad = base.clone();
            bad[key] = value;
            assert_eq!(
                parse(&bad.to_string(), None).err().as_deref(),
                Some(INVALID)
            );
        }
        assert!(parse("private", None).is_err());
        assert!(parse(r#"["标题","","",""]"#, None).is_err());
        assert!(valid_text(&"字".repeat(NOTES_LIMIT + 1)).is_err());
        assert!(valid_text("   ").is_err());
        assert!(
            validate(&Input::Image(Image {
                width: 1,
                height: 1,
                pixels: vec![]
            }))
            .is_err()
        );
    }
}
