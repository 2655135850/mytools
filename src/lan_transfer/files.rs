use crate::{
    app::clipboard::{self, Content},
    mouse_actions::SelectionSource,
    screenshot::recognition::Image,
};
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    os::windows::io::AsRawHandle,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileAttributeTagInfo, GetFileInformationByHandleEx, MoveFileW,
};
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_WOF,
};

pub(crate) enum Input {
    Files(Vec<PathBuf>),
    Image(Image),
    Text(String),
    Empty,
}

pub(super) fn selected(seq: u32) -> Input {
    if let Some(src) = SelectionSource::foreground() {
        if src.is_shell() {
            if let Some(paths) = src.read_paths(MAX_FILES + 1).filter(|p| !p.is_empty()) {
                return Input::Files(paths);
            }
        } else if let Some(s) = src.selected_text() {
            return Input::Text(s);
        }
    }
    clipboard_at(seq).unwrap_or(Input::Empty)
}
pub(super) fn clipboard_at(seq: u32) -> Result<Input, String> {
    Ok(match clipboard::snapshot_at(seq, MAX_FILES)? {
        Content::File(paths) => Input::Files(paths),
        Content::Image(fmt, data) => {
            Input::Image(Image::from_clipboard(fmt, &data).ok_or("无法读取图片")?)
        }
        Content::Text(s) => Input::Text(s),
    })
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
                if clipboard::sensitive_text(&s) {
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
fn open_node(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

fn reparse_tag(file: &fs::File) -> io::Result<u32> {
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    // 查询实际打开的对象，不能沿联接读取目标的属性。
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ReparseTag)
}

fn is_storage_tag(tag: u32) -> bool {
    tag & !IO_REPARSE_TAG_CLOUD_MASK == IO_REPARSE_TAG_CLOUD || tag == IO_REPARSE_TAG_WOF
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
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && !is_storage_tag(reparse_tag(&open_node(&path)?)?)
    {
        return Err(io::Error::other("不能发送符号链接、目录联接或未知重解析点"));
    }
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

fn utf16_prefix(s: &str, mut remaining: usize) -> &str {
    for (i, c) in s.char_indices() {
        if c.len_utf16() > remaining {
            return &s[..i];
        }
        remaining -= c.len_utf16();
    }
    s
}

// NTFS 的单段长度按 UTF-16 单元计算，优先为序号和原扩展名留出空间。
fn numbered_name(name: &str, i: usize, file: bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(at) if file && at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    let suffix = format!(" ({i})");
    let room = 255 - suffix.len();
    let ext = utf16_prefix(ext, room - stem.chars().next().map_or(0, char::len_utf16));
    let stem = utf16_prefix(stem, room - ext.encode_utf16().count());
    format!("{stem}{suffix}{ext}")
}

fn child_dir(parent: &Path, name: &str) -> io::Result<PathBuf> {
    for i in 0..=MAX_FILES {
        let path = if i == 0 {
            parent.join(name)
        } else {
            parent.join(numbered_name(name, i, false))
        };
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let meta = path.symlink_metadata()?;
                // 云文件也会占用目录名。目录交给下一级句柄检查，不能跳过联接。
                if meta.is_dir() {
                    return Ok(path);
                }
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    && !is_storage_tag(reparse_tag(&open_node(&path)?)?)
                {
                    return Err(io::Error::other("目录含联接或未知重解析点"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("同名目录过多"))
}

// 保持父目录句柄，拒绝共享删除，避免传输过程中把路径替换成联接。
pub(super) struct Partial {
    path: PathBuf,
    name: String,
    display_dir: PathBuf,
    _dirs: Vec<fs::File>,
}
impl Partial {
    pub fn create(root: &Path, name: &str) -> io::Result<(Self, fs::File)> {
        if !safe_name(name) {
            return Err(io::Error::other("文件名不安全"));
        }
        fs::create_dir_all(root)?;
        let mut dir = root.to_owned();
        let mut display_dir = root.to_owned();
        let mut dirs = vec![];
        let mut parts = name.split('/').peekable();
        let name = loop {
            let guard = open_node(&dir)?;
            let meta = guard.metadata()?;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                let tag = reparse_tag(&guard)?;
                // 仅允许用户设置的根目录是本地目录联接，远端清单中的任何联接都拒绝。
                if dirs.is_empty() && tag == IO_REPARSE_TAG_MOUNT_POINT {
                    let resolved = fs::canonicalize(&dir)?;
                    if !matches!(resolved.components().next(),
                        Some(std::path::Component::Prefix(p)) if matches!(p.kind(),
                            std::path::Prefix::VerbatimDisk(_) | std::path::Prefix::Disk(_)))
                    {
                        return Err(io::Error::other("接收目录必须位于本机磁盘"));
                    }
                    dirs.push(guard);
                    dir = resolved;
                    continue;
                }
                if !is_storage_tag(tag) {
                    return Err(io::Error::other("目录含联接或未知重解析点"));
                }
            }
            if !meta.is_dir() {
                return Err(io::Error::other("目录不可用"));
            }
            dirs.push(guard);
            let component = parts.next().unwrap();
            if parts.peek().is_none() {
                break component;
            }
            dir = child_dir(&dir, component)?;
            display_dir.push(dir.file_name().unwrap());
        };
        // MoveFileW 需要长路径前缀。定位文件仍沿用用户指定的根目录和实际重名结果。
        let temporary = format!(".{}.part", super::tls::token());
        let longest = temporary.len().max(name.encode_utf16().count() + 8);
        if dir.as_os_str().encode_wide().count() + 1 + longest >= 260 {
            dir = fs::canonicalize(&dir)?;
        }
        let path = dir.join(temporary);
        let file = fs::File::create_new(&path)?;
        Ok((
            Self {
                path,
                name: name.to_owned(),
                display_dir,
                _dirs: dirs,
            },
            file,
        ))
    }
    pub fn finish(mut self) -> io::Result<PathBuf> {
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let from = wide(&self.path);
        let mut to = self.path.with_file_name(&self.name);
        for i in 1..=10001 {
            // MoveFileW 不替换既有文件，并发同名上传也不覆盖。
            if unsafe { MoveFileW(from.as_ptr(), wide(&to).as_ptr()) } != 0 {
                self.path.clear();
                return Ok(self.display_dir.join(to.file_name().unwrap()));
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::AlreadyExists {
                return Err(err);
            }
            to.set_file_name(numbered_name(&self.name, i, true));
        }
        Err(io::Error::other("同名文件过多"))
    }
}
impl Drop for Partial {
    fn drop(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[test]
fn numbered_names_preserve_extensions_and_complete_unicode_characters() {
    assert_eq!(numbered_name("docs.v1", 1, false), "docs.v1 (1)");
    assert_eq!(numbered_name(".config", 2, true), ".config (2)");
    let stem = "图".repeat(246);
    let name = format!("{stem}🙂🙂a.png");
    assert_eq!(name.encode_utf16().count(), 255);
    assert_eq!(numbered_name(&name, 1, true), format!("{stem} (1).png"));
    let dir = numbered_name(&"文".repeat(255), 10000, false);
    assert_eq!(dir.encode_utf16().count(), 255);
    assert!(dir.ends_with(" (10000)"));
}

#[test]
fn accept_only_non_redirecting_storage_tags() {
    use windows_sys::Win32::System::SystemServices::{
        IO_REPARSE_TAG_CLOUD_F, IO_REPARSE_TAG_SYMLINK,
    };
    assert!(is_storage_tag(IO_REPARSE_TAG_CLOUD));
    assert!(is_storage_tag(IO_REPARSE_TAG_CLOUD_F));
    assert!(is_storage_tag(IO_REPARSE_TAG_WOF));
    for tag in [IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK, 0] {
        assert!(!is_storage_tag(tag));
    }
}
