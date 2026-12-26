//! 只向对应服务商查询模型 ID，列表不写入配置，不发送用户内容。
use super::{http, secret};
use crate::app::module::ChoiceKey;
use serde_json::Value;
use std::collections::BTreeSet;

const INVALID: &str = "模型列表格式异常，请稍后刷新或手动输入";
const EMPTY: &str = "没有取得可用的模型名称，可手动输入";
const LIMIT: usize = 10_000;

pub(super) fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !id.starts_with("sk-")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

fn resolve(key: ChoiceKey) -> Result<String, String> {
    match key {
        ChoiceKey::Saved(value) if !value.is_empty() => secret::open(&value),
        ChoiceKey::Entered(value) if secret::valid(&value) => Ok(value),
        _ => Err("请先填写对应服务商的完整 API Key".into()),
    }
}

pub(super) fn deepseek(key: ChoiceKey) -> Result<Vec<String>, String> {
    let key = resolve(key)?;
    list("/models", false, |path| {
        http::get_models("api.deepseek.com", path, &key)
    })
}

pub(super) fn openai(key: ChoiceKey) -> Result<Vec<String>, String> {
    let key = resolve(key)?;
    list("/v1/models", true, |path| {
        http::get_models("api.openai.com", path, &key)
    })
}

fn list(
    base: &str,
    paged: bool,
    mut fetch: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<String>, String> {
    let mut ids = BTreeSet::new();
    let mut cursors = BTreeSet::new();
    let mut path = base.to_owned();
    loop {
        let bytes = fetch(&path)?;
        let page: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let entries = page["data"].as_array().ok_or(INVALID)?;
        for id in entries
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| valid_id(id))
        {
            ids.insert(id.to_owned());
            if ids.len() > LIMIT {
                return Err("模型列表过长，请手动输入".into());
            }
        }
        if !paged || page["has_more"] != true {
            break;
        }
        // 翻页只使用校验过的 ID，不跟随响应中的任意地址。
        let cursor = page["last_id"]
            .as_str()
            .filter(|v| valid_id(v))
            .ok_or(INVALID)?;
        if cursors.len() >= 16 || !cursors.insert(cursor.to_owned()) {
            return Err(INVALID.into());
        }
        path = format!("{base}?after={cursor}");
    }
    if ids.is_empty() {
        return Err(EMPTY.into());
    }
    Ok(ids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_paging_deduplication_and_bad_ids() {
        let result=list("/v1/models",true,|path|{
            Ok(match path {
                "/v1/models"=>br#"{"has_more":true,"last_id":"m-2","data":[{"id":"m-2"},{"id":"m-2"},{"id":" "}]}"#.to_vec(),
                "/v1/models?after=m-2"=>br#"{"data":[{"id":"ft:m-1"},{"id":"sk-dummy"},{"id":"m-1"},{"id":"https://invalid"}]}"#.to_vec(),
                _=>panic!("unexpected path"),
            })
        }).unwrap();
        assert_eq!(result, ["ft:m-1", "m-1", "m-2"]);
        let result = list("/models", false, |path| {
            assert_eq!(path, "/models");
            Ok(
                br#"{"data":[{"id":"deepseek-flash","input_modalities":["text","image"]}]}"#
                    .to_vec(),
            )
        })
        .unwrap();
        assert_eq!(result, ["deepseek-flash"]);
    }

    #[test]
    fn errors_are_bounded_and_hide_server_text() {
        for reply in [
            r#"{"data":[]}"#,
            r#"{"error":"private"}"#,
            "private",
            r#"{"data":[],"has_more":true,"last_id":"repeat"}"#,
        ] {
            let mut count = 0;
            let error = list("/v1/models", true, |_| {
                count += 1;
                Ok(reply.as_bytes().to_vec())
            })
            .unwrap_err();
            assert!(count <= 2 && !error.contains("private"));
        }
    }

    #[test]
    fn can_use_saved_or_edited_keys_but_not_blank_or_headers() {
        let secret = "dummy-test-credential";
        assert_eq!(
            resolve(ChoiceKey::Saved(secret::seal(secret).unwrap())).unwrap(),
            secret
        );
        assert_eq!(resolve(ChoiceKey::Entered(secret.into())).unwrap(), secret);
        assert!(openai(ChoiceKey::Entered(String::new())).is_err());
        assert!(deepseek(ChoiceKey::Entered("invalid\r\nheader".into())).is_err());
        assert!(resolve(ChoiceKey::Saved(String::new())).is_err());
    }
}
