//! 按需建立当前用户可读的本机目录索引，不保存查询或索引文件。
mod caption;
mod index;
mod query;
mod watch;
mod window;

use crate::app::{config::ToolConfig, module::*, ui::to_wide};
use std::{
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW, GetLogicalDrives,
};

pub(crate) use caption::SearchIcon;
pub(crate) use window::{handle_key, shutdown};
pub struct FileSearch;

impl ToolModule for FileSearch {
    fn meta(&self) -> ToolMeta {
        ToolMeta {
            id: "file_search",
            name: "文件搜索",
            description: "按名称、路径或扩展名查找本机文件和文件夹",
            keywords: &[
                "本地",
                "查找",
                "搜索",
                "everything",
                "文件夹",
                "file",
                "search",
                "wjss",
            ],
            supports_quick_launch: true,
            default_quick_launch: true,
            default_hotkey: "",
        }
    }
    fn setting_specs(&self) -> Vec<SettingSpec> {
        vec![SettingSpec {
            key: "roots",
            label: "索引目录",
            description: "留空搜索本机固定盘。多个目录用英文分号分隔",
            kind: SettingKind::Text {
                placeholder: r"例如 D:\项目;C:\资料",
            },
            default: SettingValue::Text(String::new()),
        }]
    }
    fn prepare_save(&self, next: &mut ToolConfig, _: &ToolConfig) -> Result<(), String> {
        if next.enabled {
            roots(next)?;
        }
        Ok(())
    }
    fn launch(&self, ctx: &LaunchContext<'_>) -> Result<(), String> {
        window::show(window::Scope::Configured(roots(ctx.tool_config)?))
    }
}

fn fixed(path: &Path) -> bool {
    let mut parts = path.components();
    let Some(Component::Prefix(p)) = parts.next() else {
        return false;
    };
    let Prefix::Disk(letter) = p.kind() else {
        return false;
    };
    if !path.is_absolute() || path.to_string_lossy()[2..].contains(':') {
        return false;
    }
    let drive = to_wide(&format!("{}:\\", letter as char));
    unsafe { GetDriveTypeW(drive.as_ptr()) == 3 } // DRIVE_FIXED
}

fn local_folder(path: &Path) -> bool {
    fixed(path)
        && path
            .ancestors()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .all(|p| {
                p.symlink_metadata().is_ok_and(|m| {
                    m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
                })
            })
}

pub(crate) fn can_search_folder(path: &Path) -> bool {
    !path.components().any(|c| c == Component::ParentDir) && local_folder(path)
}

pub(crate) fn open_folder(path: &Path) -> Result<(), String> {
    if !crate::app::tool_enabled("file_search") {
        return Err("文件搜索已停用".into());
    }
    // 菜单展示后目录可能已被移动或替换。单个路径中的分号是目录名的一部分。
    if !can_search_folder(path) || path.read_dir().is_err() {
        return Err("无法读取该文件夹，请检查目录位置和访问权限".into());
    }
    window::show(window::Scope::Folder(path.components().collect()))
}

fn roots(cfg: &ToolConfig) -> Result<Vec<PathBuf>, String> {
    let raw = cfg
        .settings
        .get("roots")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let mut result = Vec::new();
    if raw.is_empty() {
        let drives = unsafe { GetLogicalDrives() };
        for i in 0..26 {
            if drives & (1 << i) != 0 {
                let drive = PathBuf::from(format!("{}:\\", (b'A' + i) as char));
                if fixed(&drive) {
                    result.push(drive);
                }
            }
        }
    } else {
        for value in raw.split(';').map(str::trim).filter(|v| !v.is_empty()) {
            let path = PathBuf::from(value.trim_matches('"'));
            if !can_search_folder(&path) {
                return Err("请填写本机固定盘上的有效目录，不支持链接目录".into());
            }
            let path: PathBuf = path.components().collect();
            let key = PathBuf::from(path.to_string_lossy().to_lowercase());
            let lower = |p: &PathBuf| PathBuf::from(p.to_string_lossy().to_lowercase());
            if !result.iter().any(|p| key.starts_with(lower(p))) {
                result.retain(|p| !lower(p).starts_with(&key));
                result.push(path);
            }
        }
    }
    if result.is_empty() || result.len() > 63 {
        return Err("请指定 1 到 63 个本机目录".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_folder_validates_one_literal_local_directory() {
        let here = std::env::current_dir().unwrap();
        let path = here
            .join(".dev")
            .join(format!("搜索 目录;{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let valid = can_search_folder(&path);
        std::fs::remove_dir(&path).unwrap();
        assert!(valid);
        assert!(!can_search_folder(&path));
        assert!(!can_search_folder(&here.join("Cargo.toml")));
        assert!(!can_search_folder(&here.join("src/../docs")));
        assert!(!can_search_folder(Path::new(r"\\host\share")));
    }

    #[test]
    fn scope_collapses_nested_paths_and_rejects_network_and_relative_paths() {
        let here = std::env::current_dir().unwrap();
        let mut cfg = ToolConfig::default();
        for invalid in [r"\\host\share", r"src", r"C:\..\Windows", ";;", r"\\?\C:\"] {
            cfg.settings.insert("roots".into(), invalid.into());
            assert!(roots(&cfg).is_err());
        }
        cfg.settings.insert(
            "roots".into(),
            format!(
                r"{}\src;{};{}",
                here.display(),
                here.display(),
                here.display()
            )
            .into(),
        );
        assert_eq!(roots(&cfg).unwrap(), [here]);
    }
}
