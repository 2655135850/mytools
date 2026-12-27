use super::storage;
use crate::screenshot::recognition::Image;
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};
use tokio_util::sync::CancellationToken;

pub(crate) enum Input {
    Files(Vec<PathBuf>),
    Image(Image),
    Text(String),
    Empty,
}

pub(super) const MAX_FILES: usize = 10000;
pub(super) const INLINE: usize = 16384;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Meta {
    pub id: String,
    pub file_name: String,
    pub size: u64,
    pub file_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}
impl Meta {
    pub fn message(&self) -> Option<&str> {
        self.preview.as_deref().filter(|s| {
            matches!(self.file_type.as_str(), "text" | "text/plain")
                && s.len() <= INLINE
                && self.size == s.len() as u64
                && !s.contains('\0')
        })
    }
}

#[derive(Clone)]
pub(super) enum Data {
    File(PathBuf),
    Memory(Bytes),
}
#[derive(Clone)]
pub(super) struct Item {
    pub meta: Meta,
    pub data: Data,
    // 仅在本机清单展示，绝对路径和剪贴板描述不进入协议元数据。
    pub detail: String,
    pub checked: bool,
}
impl Item {
    pub fn category(&self) -> &'static str {
        let name = &self.meta.file_name;
        let ext = name
            .rsplit_once('.')
            .map_or(String::new(), |(_, s)| s.to_ascii_lowercase());
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "heic" | "ico" | "tiff" => {
                "图片"
            }
            "txt" if matches!(self.data, Data::Memory(_)) => "文字",
            "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" => "压缩包",
            "txt" | "pdf" | "doc" | "docx" | "md" | "rtf" | "ppt" | "pptx" => "文档",
            "xlsx" | "xls" | "csv" | "ods" => "表格",
            "mp4" | "mov" | "mkv" | "avi" | "webm" => "视频",
            "mp3" | "wav" | "flac" | "ogg" | "m4a" => "音频",
            _ => "文件",
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Batch {
    pub items: Vec<Item>,
    total: u64,
}
pub(super) fn size(n: u64) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1048576 => format!("{:.1} KB", n as f64 / 1024.),
        1048576..1073741824 => format!("{:.1} MB", n as f64 / 1048576.),
        _ => format!("{:.1} GB", n as f64 / 1073741824.),
    }
}
impl Batch {
    #[cfg(test)]
    pub fn append(&mut self, input: Input) -> Result<(), String> {
        self.append_until(input, &CancellationToken::new())
    }
    pub fn append_until(&mut self, input: Input, stop: &CancellationToken) -> Result<(), String> {
        if stop.is_cancelled() {
            return Err("已取消".into());
        }
        let mut more = vec![];
        match input {
            Input::Empty => return Ok(()),
            Input::Files(paths) => {
                for path in paths {
                    let name = path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or("请选取具体文件或文件夹")?
                        .to_owned();
                    collect(path, name, &mut more, stop).map_err(|e| e.to_string())?;
                }
                if more.is_empty() {
                    return Err("没有可发送的文件，空目录无法传输".into());
                }
            }
            Input::Image(img) => {
                let detail = format!("剪贴板图片  ·  {} × {} 像素", img.width, img.height);
                let data = img.png_bytes()?;
                let mut image = item(
                    "剪贴板.png".into(),
                    data.len() as u64,
                    Data::Memory(data.into()),
                );
                image.detail = detail;
                more.push(image);
            }
            Input::Text(s) => {
                // 所有入口在构建清单时统一拦截，避免在对方确认前通过 preview 发送密钥。
                if crate::ai::sensitive_text(&s) {
                    return Err("文字可能包含 API 密钥，已阻止加入发送清单".into());
                }
                let preview: String = s
                    .chars()
                    .take(100)
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect();
                let detail = format!("{} 字  ·  {}", s.chars().count(), preview);
                if s.is_empty() {
                    return Err("内容为空".into());
                }
                let mut file = item(
                    "消息.txt".into(),
                    s.len() as u64,
                    Data::Memory(Bytes::copy_from_slice(s.as_bytes())),
                );
                if s.len() <= INLINE {
                    file.meta.preview = Some(s)
                }
                file.detail = detail;
                more.push(file);
            }
        };
        if more.len() + self.items.len() > MAX_FILES {
            return Err("单批最多 10000 个文件".into());
        }
        self.total = more
            .iter()
            .try_fold(self.total, |n, f| n.checked_add(f.meta.size))
            .ok_or("文件总大小超限")?;
        for mut f in more {
            f.meta.id = self.items.len().to_string();
            self.items.push(f);
        }
        Ok(())
    }

    pub fn selection(&self) -> (usize, u64) {
        self.items
            .iter()
            .filter(|item| item.checked)
            .fold((0, 0), |(n, size), item| (n + 1, size + item.meta.size))
    }

    pub fn selected_batch(self: &std::sync::Arc<Self>) -> Option<std::sync::Arc<Self>> {
        let (count, total) = self.selection();
        if count == 0 {
            return None;
        }
        if count == self.items.len() {
            return Some(self.clone());
        }
        let items = self
            .items
            .iter()
            .filter(|item| item.checked)
            .cloned()
            .collect();
        Some(std::sync::Arc::new(Self { items, total }))
    }

    pub fn remove(&mut self, index: Option<usize>) {
        if let Some(i) = index {
            self.items.remove(i);
        } else {
            self.items.retain(|item| !item.checked);
        }
        self.total = self.items.iter().map(|f| f.meta.size).sum();
        // 后续追加仍按下标生成文件 ID，删除后维持唯一性。
        for (id, file) in self.items.iter_mut().enumerate() {
            file.meta.id = id.to_string();
        }
    }
}
fn item(name: String, size: u64, data: Data) -> Item {
    let mime = match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "txt" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    };
    let detail = match &data {
        Data::File(path) => path
            .parent()
            .map(|dir| dir.display().to_string())
            .unwrap_or_default(),
        Data::Memory(_) => String::new(),
    };
    Item {
        detail,
        checked: true,
        meta: Meta {
            id: String::new(),
            file_name: name,
            file_type: mime.into(),
            size,
            preview: None,
            sha256: None,
        },
        data,
    }
}
fn collect(
    path: PathBuf,
    name: String,
    out: &mut Vec<Item>,
    stop: &CancellationToken,
) -> io::Result<()> {
    if stop.is_cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"));
    }
    if !safe_name(&name) || out.len() >= MAX_FILES {
        return Err(io::Error::other("路径不合法、目录过深或文件超过 10000 个"));
    }
    let m = path.symlink_metadata()?;
    storage::check_source(&path, &m)?;
    if m.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let child = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("无法编码文件名"))?;
            collect(entry.path(), format!("{name}/{child}"), out, stop)?;
        }
    } else if m.is_file() {
        out.push(item(name, m.len(), Data::File(path)))
    }
    Ok(())
}

pub(super) fn safe_name(name: &str) -> bool {
    name.len() <= 4096
        && name.split('/').count() <= 128
        && name.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_uppercase();
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && part.encode_utf16().count() <= 255
                && !part.chars().any(|c| {
                    c.is_control()
                        || "\\:*?\"<>|".contains(c)
                        || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
                && !matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !stem
                    .strip_prefix("COM")
                    .or_else(|| stem.strip_prefix("LPT"))
                    .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        })
}
