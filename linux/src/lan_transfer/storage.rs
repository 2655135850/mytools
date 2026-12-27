use super::files::{MAX_FILES, safe_name};
use super::tls;
use std::{
    ffi::{CStr, CString, OsStr},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
    path::{Component, Path, PathBuf},
};

pub(super) async fn open_source(path: &Path) -> io::Result<tokio::fs::File> {
    let path = std::path::absolute(path)?;
    // 确认清单到实际上传之间，任一级目录或文件都可能已被替换成链接。
    tokio::task::spawn_blocking(move || {
        let mut dir = File::open("/")?;
        let mut parts = path.components().skip(1).peekable();
        while let Some(part) = parts.next() {
            let name = CString::new(part.as_os_str().as_bytes())?;
            if parts.peek().is_some() {
                dir = open_at(&dir, &name, libc::O_PATH | libc::O_DIRECTORY)?;
            } else {
                let file = open_at(
                    &dir,
                    &name,
                    libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
                )?;
                if file.metadata()?.is_file() {
                    return Ok(tokio::fs::File::from_std(file));
                }
            }
        }
        Err(io::Error::other("文件已不可用"))
    })
    .await?
}

pub(super) fn check_source(_: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    if !meta.is_file() && !meta.is_dir() {
        return Err(io::Error::other("不能发送符号链接或特殊文件"));
    }
    Ok(())
}

fn open_at(parent: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600 as libc::mode_t,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // openat 成功后交给 File 独占并关闭该描述符。
    Ok(unsafe { File::from_raw_fd(fd) })
}

// O_PATH 配合 O_NOFOLLOW 打开符号链接自身。只检查句柄，普通文件占名时才允许换名。
fn directory(parent: &File, name: &OsStr) -> io::Result<Option<File>> {
    let name = CString::new(name.as_bytes())?;
    let dir = match open_at(parent, &name, libc::O_PATH) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::AlreadyExists {
                    return Err(e);
                }
            }
            open_at(parent, &name, libc::O_PATH)?
        }
        Err(e) => return Err(e),
    };
    let kind = dir.metadata()?.file_type();
    if kind.is_dir() {
        Ok(Some(dir))
    } else if kind.is_file() {
        Ok(None)
    } else {
        Err(io::Error::other("接收目录含符号链接或特殊文件"))
    }
}

fn open_root(root: &Path) -> io::Result<File> {
    if !root.is_absolute() || root.components().any(|c| c == Component::ParentDir) {
        return Err(io::Error::other("接收目录必须是无上级引用的绝对路径"));
    }
    let mut dir = File::open("/")?;
    for part in root.components().skip(1) {
        dir = directory(&dir, part.as_os_str())?
            .ok_or_else(|| io::Error::other("接收目录被文件占用"))?;
    }
    Ok(dir)
}

fn prefix(s: &str, limit: usize) -> &str {
    let mut end = s.len().min(limit);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

// Linux 文件系统通常按字节限制单段长度，首次保存也可能需要截短来自 Windows 的名称。
fn numbered_name(name: &str, i: usize, file: bool) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(at) if file && at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    let suffix = if i == 0 {
        String::new()
    } else {
        format!(" ({i})")
    };
    let room = 255 - suffix.len();
    let ext = prefix(ext, room - stem.chars().next().unwrap().len_utf8());
    let stem = prefix(stem, room - ext.len());
    format!("{stem}{suffix}{ext}")
}

fn child_dir(parent: &File, part: &str) -> io::Result<(File, String)> {
    for i in 0..=MAX_FILES {
        let name = numbered_name(part, i, false);
        if let Some(dir) = directory(parent, OsStr::new(&name))? {
            return Ok((dir, name));
        }
    }
    Err(io::Error::other("同名目录过多"))
}

pub(super) struct Partial {
    dir: File,
    display_dir: PathBuf,
    name: String,
    temporary: Option<CString>,
}

impl Partial {
    pub fn create(root: &Path, name: &str) -> io::Result<(Self, File)> {
        if !safe_name(name) {
            return Err(io::Error::other("文件名不安全"));
        }
        let mut dir = open_root(root)?;
        let mut display_dir = root.to_owned();
        let mut parts = name.split('/');
        let name = parts.next_back().unwrap().to_owned();
        for part in parts {
            let (child, actual) = child_dir(&dir, part)?;
            dir = child;
            display_dir.push(actual);
        }
        let temporary = CString::new(format!(".{}.part", tls::token()))?;
        let file = open_at(
            &dir,
            &temporary,
            libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY,
        )?;
        Ok((
            Self {
                dir,
                display_dir,
                name,
                temporary: Some(temporary),
            },
            file,
        ))
    }

    pub fn finish(mut self) -> io::Result<PathBuf> {
        let fd = self.dir.as_raw_fd();
        let from = self.temporary.as_ref().unwrap();
        for i in 0..=MAX_FILES {
            let name = numbered_name(&self.name, i, true);
            let to = CString::new(name.as_str())?;
            // 不重新解析展示路径，由内核原子检查目标是否被并发接收占用。
            if unsafe {
                libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_NOREPLACE)
            } == 0
            {
                self.temporary = None;
                return Ok(self.display_dir.join(name));
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e);
            }
        }
        Err(io::Error::other("同名文件过多"))
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(name) = &self.temporary {
            unsafe { libc::unlinkat(self.dir.as_raw_fd(), name.as_ptr(), 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let project = std::env::current_dir().unwrap();
            let target = project.parent().unwrap().join("target");
            open_root(&target).unwrap();
            let path = target.join(format!("lan-storage-{}", tls::token()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[tokio::test]
    async fn upload_rechecks_the_selected_path() {
        let tmp = Temp::new();
        let folder = tmp.0.join("selected");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("file");
        fs::write(&path, b"ok").unwrap();
        assert!(open_source(&path).await.is_ok());
        fs::rename(&folder, tmp.0.join("moved")).unwrap();
        symlink("moved", &folder).unwrap();
        assert!(open_source(&path).await.is_err());
    }

    #[test]
    fn refuses_redirects_and_parent_components() {
        let tmp = Temp::new();
        symlink(".", tmp.0.join("link")).unwrap();
        assert!(Partial::create(&tmp.0.join("link/new"), "a").is_err());
        assert!(Partial::create(&tmp.0, "link/new/a").is_err());
        assert!(Partial::create(&tmp.0.join("new/.."), "a").is_err());
        assert!(Partial::create(&tmp.0, "new/../a").is_err());
        assert!(Partial::create(Path::new("."), "a").is_err());
        assert!(!tmp.0.join("new").exists());
    }

    #[test]
    fn cancellation_cleans_the_open_directory_after_rename() {
        let tmp = Temp::new();
        let root = tmp.0.join("new/receive");
        let (part, file) = Partial::create(&root, "a").unwrap();
        let moved = tmp.0.join("moved");
        fs::rename(&root, &moved).unwrap();
        symlink(&tmp.0, &root).unwrap();
        drop(file);
        drop(part);
        assert_eq!(fs::read_dir(moved).unwrap().count(), 0);
    }

    #[test]
    fn keeps_extensions_and_utf8_boundaries_on_collisions() {
        let tmp = Temp::new();
        let name = format!("{}.txt", "文".repeat(251));
        let (part, file) = Partial::create(&tmp.0, &name).unwrap();
        drop(file);
        let original = tmp.0.join(format!("{}.txt", "文".repeat(83)));
        fs::write(&original, b"original").unwrap();
        let saved = part.finish().unwrap();
        assert_eq!(saved, tmp.0.join(format!("{} (1).txt", "文".repeat(82))));
        assert_eq!(fs::read(original).unwrap(), b"original");
        assert_eq!(fs::metadata(saved).unwrap().len(), 0);
        assert_eq!(numbered_name(".config", 1, true), ".config (1)");
        assert_eq!(numbered_name("docs.v1", 1, false), "docs.v1 (1)");
    }
}
