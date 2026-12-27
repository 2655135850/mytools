use super::files::{MAX_FILES, safe_name};
use std::{
    fs, io,
    os::windows::io::AsRawHandle,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileAttributeTagInfo, GetFileInformationByHandleEx, MoveFileW,
};
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_CLOUD_MASK, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_WOF,
};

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

pub(super) async fn open_source(path: &Path) -> io::Result<tokio::fs::File> {
    tokio::fs::File::open(path).await
}

pub(super) fn check_source(path: &Path, m: &fs::Metadata) -> io::Result<()> {
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && !is_storage_tag(reparse_tag(&open_node(path)?)?)
    {
        return Err(io::Error::other("不能发送符号链接、目录联接或未知重解析点"));
    }
    Ok(())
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
