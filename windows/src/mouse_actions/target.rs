//! 只识别单条本地绝对路径或网页地址。解析时不打开文件，也不访问网址。
use std::path::{Component, PathBuf, Prefix};
use std::ptr;

use windows_sys::Win32::UI::Shell::{ShellExecuteW, URL_PART_HOSTNAME, UrlGetPartW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_sys::core::w;

use super::selection::Item;
use crate::app::ui::to_wide;

#[derive(Debug)]
pub enum Target {
    Path(Item),
    Web { url: String, authority: String },
}

impl Target {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = ['"', '\'', '`']
            .into_iter()
            .find_map(|ch| text.strip_prefix(ch)?.strip_suffix(ch))
            .unwrap_or(text)
            .trim();
        if text.is_empty() || text.chars().any(char::is_control) {
            return None;
        }
        let path = PathBuf::from(text);
        // 不对来自剪贴板的 UNC 共享、设备名和相对路径发起文件系统查询。
        if path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        {
            if text[2..].contains([':', '"', '*', '?', '<', '>', '|']) {
                return None;
            }
            let meta = path.metadata().ok()?;
            return (meta.is_dir() || meta.is_file()).then_some(Self::Path(Item {
                path,
                directory: meta.is_dir(),
            }));
        }
        Self::web(text)
    }

    fn web(text: &str) -> Option<Self> {
        if text.contains(['\\', '"', '<', '>']) || text.chars().any(char::is_whitespace) {
            return None;
        }
        let url = if text
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("www."))
        {
            format!("https://{text}")
        } else {
            text.to_owned()
        };
        let (scheme, rest) = url.split_once("://")?;
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let authority = rest.split(['/', '?', '#']).next()?;
        // 由系统解析主机，再核对原始地址的主机与端口，不接受嵌入账号或多余参数。
        let wide = to_wide(&url);
        let mut host = [0u16; 512];
        let mut len = host.len() as u32;
        let hr = unsafe {
            UrlGetPartW(
                wide.as_ptr(),
                host.as_mut_ptr(),
                &mut len,
                URL_PART_HOSTNAME as u32,
                0,
            )
        };
        if hr != 0 || len == 0 {
            return None;
        }
        let host = String::from_utf16(host.get(..len as usize)?).ok()?;
        let port = authority.strip_prefix(&host)?;
        if !port.is_empty() {
            let value = port.strip_prefix(':')?;
            if !value.bytes().all(|c| c.is_ascii_digit()) || value.parse::<u16>().ok()? == 0 {
                return None;
            }
        }
        if let Some(ip) = host.strip_prefix('[') {
            ip.strip_suffix(']')?.parse::<std::net::Ipv6Addr>().ok()?;
        } else if host.trim_end_matches('.').split('.').any(|label| {
            label.is_empty()
                || !label
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        }) {
            return None;
        }
        Some(Self::Web {
            authority: authority.to_owned(),
            url,
        })
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Path(item) if item.directory => "已复制文件夹路径",
            Self::Path(_) => "已复制文件路径",
            Self::Web { .. } => "已复制网页链接",
        }
    }

    pub fn preview(&self) -> String {
        match self {
            Self::Path(item) => item.path.display().to_string(),
            Self::Web { authority, .. } => authority.clone(),
        }
    }

    pub fn open_web(&self) -> Result<(), String> {
        let Self::Web { url, .. } = self else {
            return Err("未识别到网页链接".into());
        };
        let wide = to_wide(url);
        // 固定 open 动词，完整 URL 单独传入，由系统选择默认浏览器。
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                w!("open"),
                wide.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            return Err("无法使用默认浏览器打开链接".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_paths_handle_quotes_spaces_and_files() {
        let root = std::env::current_dir().unwrap();
        let folder = format!("  \"{}\" \r\n", root.display());
        assert!(
            matches!(Target::parse(&folder),Some(Target::Path(i)) if i.directory && i.path == root)
        );
        let path = root.join("Cargo.toml");
        assert!(
            matches!(Target::parse(&path.to_string_lossy()),Some(Target::Path(i)) if !i.directory && i.path == path)
        );
        let spaced = std::env::var_os("ProgramFiles").unwrap();
        assert!(
            matches!(Target::parse(&spaced.to_string_lossy()),Some(Target::Path(i)) if i.directory)
        );
    }

    #[test]
    fn web_preview_hides_paths_queries_and_fragments() {
        for (value, host) in [
            ("https://example.org/p?q=1&b=2#part", "example.org"),
            ("HTTP://localhost:8123/", "localhost:8123"),
            ("http://[::1]:9090/demo", "[::1]:9090"),
            ("https://示例.中国/目录", "示例.中国"),
            ("www.example.com", "www.example.com"),
        ] {
            let target = Target::parse(value).unwrap();
            assert_eq!(target.preview(), host);
            let Target::Web { url, .. } = target else {
                panic!()
            };
            assert_eq!(
                url,
                if value.starts_with("www.") {
                    "https://www.example.com"
                } else {
                    value
                }
            );
        }
    }

    #[test]
    fn invalid_or_ambiguous_text_has_no_navigation_action() {
        for value in [
            "",
            "hello",
            r"src\main.rs",
            r"\\host\share",
            r"\\.\C:",
            r"C:\does-not-exist-PanTools-8472",
            "C:\\\nD:\\",
            "file:///C:/",
            "javascript:alert(1)",
            "https://",
            "http:///path",
            "https://a@b/",
            "https://example.org\nhttps://second.org",
            "https://a:123456/",
            "https://test.org bad",
            "打开 https://example.org",
            "https://.",
        ] {
            assert!(Target::parse(value).is_none(), "{value:?}");
        }
    }
}
