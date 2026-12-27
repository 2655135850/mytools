use std::{os::windows::ffi::OsStrExt, path::PathBuf, ptr};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{ILCreateFromPathW, SHOpenFolderAndSelectItems};

use crate::app::clipboard::copy_text;
use crate::app::config::ToolConfig;
use crate::app::module::{SettingKind, SettingSpec, SettingValue};
use crate::app::ui::open_directory_in_explorer;
use crate::file_search;
use crate::screenshot::{self, recognition::Image};

use super::selection::{Apartment, Item};
use super::target::Target;
use super::window_pin::WindowPin;

#[derive(Default)]
pub struct Context {
    pub window: Option<WindowPin>,
    pub items: Vec<Item>,
    pub copied: Option<Target>,
    pub selected: Option<String>,
    pub copied_text: Option<String>,
    pub image: Option<Image>,
    pub search_folder: bool,
    pub search_clipboard_folder: bool,
}

impl Context {
    // 只在拾取线程检查目录。复制的路径与当前选择相同时，优先保留已启用的选中项操作。
    pub fn check_folders(&mut self, selected: bool, copied: bool, file: Option<PathBuf>) {
        let selected = match self.items.as_slice() {
            [item] if selected && item.directory && file_search::can_search_folder(&item.path) => {
                Some(&item.path)
            }
            _ => None,
        };
        self.search_folder = selected.is_some();
        self.search_clipboard_folder = false;
        if !copied {
            return;
        }
        let path = match (&file, &self.copied) {
            (Some(path), _) => path,
            (None, Some(Target::Path(item))) if item.directory => &item.path,
            _ => return,
        };
        let lower = |p: &PathBuf| PathBuf::from(p.to_string_lossy().to_lowercase());
        if selected.is_some_and(|p| lower(p) == lower(path))
            || !file_search::can_search_folder(path)
        {
            return;
        }
        if let Some(path) = file {
            self.copied = Some(Target::Path(Item {
                path,
                directory: true,
            }));
        }
        self.search_clipboard_folder = true;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Text,
    Copy,
    Navigate,
    Clipboard,
    Image,
    ImageAi,
    Lan,
    Window,
}

#[derive(Clone, Copy)]
pub enum Icon {
    Todo,
    Translate,
    Pin,
    Save,
    Ocr,
    Ai,
    Path,
    Name,
    Folder,
    Search,
    Locate,
    Web,
    Lan,
    WindowPin,
}

pub struct Action {
    key: &'static str,
    pub label: &'static str,
    description: &'static str,
    pub group: Group,
    pub icon: Icon,
    pub available: fn(&Context) -> bool,
    pub run: fn(HWND, &mut Context) -> Result<(), String>,
}

// 注册顺序同时决定配置项和菜单顺序。按适用条件筛选后，窗口只在分组变化时画分隔线。
const ACTIONS: &[Action] = &[
    Action {
        key: "translate",
        label: "翻译所选文字",
        description: "直接读取选中的文字，点击后交给 AI 助手",
        group: Group::Text,
        icon: Icon::Translate,
        available: |ctx| ctx.selected.is_some(),
        run: |_, ctx| translate(ctx.selected.as_deref()),
    },
    Action {
        key: "copy_selected",
        label: "复制所选文字",
        description: "将选中内容复制为纯文本",
        group: Group::Text,
        icon: Icon::Name,
        available: |ctx| ctx.selected.is_some(),
        run: |hwnd, ctx| copy_text(hwnd, ctx.selected.as_deref().ok_or("未选中文字")?),
    },
    Action {
        key: "todo_selection",
        label: "选中文字建待办",
        description: "将选中的文字带入待办草稿，核对后再保存",
        group: Group::Text,
        icon: Icon::Todo,
        available: |ctx| ctx.selected.is_some(),
        run: |_, ctx| crate::todo::from_text(ctx.selected.take().ok_or("未选中文字")?),
    },
    Action {
        key: "translate_clipboard",
        label: "翻译剪贴板文字",
        description: "没有可读选区时，点击可翻译刚复制的普通文字",
        group: Group::Text,
        icon: Icon::Translate,
        available: |ctx| {
            ctx.selected.is_none() && ctx.items.is_empty() && ctx.copied.is_none() && ctx.copied_text.is_some()
        },
        run: |_, ctx| translate(ctx.copied_text.as_deref()),
    },
    Action {
        key: "copy_path",
        label: "复制路径",
        description: "复制完整路径，多选时每行一项",
        group: Group::Copy,
        icon: Icon::Path,
        available: |ctx| !ctx.items.is_empty(),
        run: |hwnd, ctx| copy_text(hwnd, &lines(&ctx.items, false)),
    },
    Action {
        key: "copy_name",
        label: "复制名称",
        description: "复制文件或文件夹名称，保留扩展名",
        group: Group::Copy,
        icon: Icon::Name,
        available: |ctx| {
            !ctx.items.is_empty() && ctx.items.iter().all(|i| i.path.file_name().is_some())
        },
        run: |hwnd, ctx| copy_text(hwnd, &lines(&ctx.items, true)),
    },
    Action {
        key: "open_folder",
        label: "打开文件夹",
        description: "单选文件夹时进入该目录",
        group: Group::Navigate,
        icon: Icon::Folder,
        available: |ctx| matches!(ctx.items.as_slice(), [item] if item.directory),
        run: |_, ctx| open_directory_in_explorer(&ctx.items[0].path),
    },
    Action {
        key: "search_folder",
        label: "在文件夹内搜索",
        description: "在选中的本机文件夹及其子目录中搜索",
        group: Group::Navigate,
        icon: Icon::Search,
        available: |ctx| ctx.search_folder,
        run: |_, ctx| file_search::open_folder(&ctx.items[0].path),
    },
    Action {
        key: "reveal",
        label: "定位到所在目录",
        description: "单选时打开上级目录并选中该项",
        group: Group::Navigate,
        icon: Icon::Locate,
        available: |ctx| matches!(ctx.items.as_slice(), [item] if item.path.parent().is_some()),
        run: |_, ctx| reveal(&ctx.items[0].path),
    },
    Action {
        key: "pin_image",
        label: "贴图",
        description: "将剪贴板图片置顶，支持拖动、缩放和右键编辑",
        group: Group::Image,
        icon: Icon::Pin,
        available: |ctx| ctx.image.is_some(),
        run: |_, ctx| screenshot::pin_clipboard(take_image(ctx)?),
    },
    Action {
        key: "save_image",
        label: "保存图片",
        description: "保存剪贴板图片到截图目录，自动命名为 PNG",
        group: Group::Image,
        icon: Icon::Save,
        available: |ctx| ctx.image.is_some(),
        run: |_, ctx| screenshot::save_clipboard(ctx.image.as_ref().ok_or("没有图片")?),
    },
    Action {
        key: "ocr_image",
        label: "提取文字并复制",
        description: "使用本机离线识别剪贴板图片，识别成功后复制文字",
        group: Group::Image,
        icon: Icon::Ocr,
        available: |ctx| ctx.image.is_some(),
        run: |_, ctx| screenshot::recognition::copy_text_async(take_image(ctx)?),
    },
    Action {
        key: "todo_image",
        label: "图片建待办",
        description: "将剪贴板图片带入待办草稿，可手动选择 AI 整理",
        group: Group::Image,
        icon: Icon::Todo,
        available: |ctx| ctx.image.is_some(),
        run: |_, ctx| crate::todo::from_image(take_image(ctx)?),
    },
    Action {
        key: "ai_extract_image",
        label: "AI 提取图片文字",
        description: "将剪贴板图片交给 AI 助手识字",
        group: Group::ImageAi,
        icon: Icon::Ai,
        available: |ctx| ctx.image.is_some(),
        run: |_, ctx| {
            crate::ai::submit(crate::ai::Request::Extract(take_image(ctx)?));
            Ok(())
        },
    },
    Action {
        key: "ai_translate_image",
        label: "AI 翻译图片",
        description: "将剪贴板图片交给 AI 助手翻译",
        group: Group::ImageAi,
        icon: Icon::Translate,
        available: |ctx| ctx.image.is_some(),
        run: |_, ctx| {
            crate::ai::submit(crate::ai::Request::TranslateImage(take_image(ctx)?));
            Ok(())
        },
    },
    Action {
        key: "clipboard_path",
        label: "前往文件夹",
        description: "复制目录后直接进入，复制文件路径后定位文件",
        group: Group::Clipboard,
        icon: Icon::Folder,
        available: |ctx| matches!(ctx.copied, Some(Target::Path(_))),
        run: |_, ctx| match &ctx.copied {
            Some(Target::Path(item)) if item.directory => open_directory_in_explorer(&item.path),
            Some(Target::Path(item)) => reveal(&item.path),
            _ => Err("未识别到路径".into()),
        },
    },
    Action {
        key: "search_clipboard_folder",
        label: "在已复制的文件夹内搜索",
        description: "复制本机文件夹或目录路径后，在该目录内搜索",
        group: Group::Clipboard,
        icon: Icon::Search,
        available: |ctx| ctx.search_clipboard_folder,
        run: |_, ctx| match &ctx.copied {
            Some(Target::Path(item)) if item.directory => file_search::open_folder(&item.path),
            _ => Err("未识别到文件夹".into()),
        },
    },
    Action {
        key: "open_url",
        label: "打开链接",
        description: "使用系统默认浏览器访问复制的网页链接",
        group: Group::Clipboard,
        icon: Icon::Web,
        available: |ctx| matches!(ctx.copied, Some(Target::Web { .. })),
        run: |_, ctx| ctx.copied.as_ref().ok_or("未识别到链接")?.open_web(),
    },
    Action {
        key: "lan_send",
        label: "局域网发送",
        description: "优先发送选区，没有选区时使用剪贴板图片或文字",
        group: Group::Lan,
        icon: Icon::Lan,
        available: |ctx| !ctx.items.is_empty() || ctx.selected.is_some()
            || ctx.image.is_some() || ctx.copied_text.is_some(),
        run: |_, ctx| {
            use crate::lan_transfer::{Input, send};
            send(if !ctx.items.is_empty() {
                Input::Files(ctx.items.drain(..).map(|i| i.path).collect())
            } else if let Some(text) = ctx.selected.take() {
                Input::Text(text)
            } else if let Some(img) = ctx.image.take() {
                Input::Image(img)
            } else {
                Input::Text(ctx.copied_text.take().ok_or("未读取到内容")?)
            })
        },
    },
    Action {
        key: "pin_window",
        label: "置顶窗口",
        description: "切换鼠标指针下程序窗口的置顶状态",
        group: Group::Window,
        icon: Icon::WindowPin,
        available: |ctx| ctx.window.is_some(),
        run: |_, ctx| ctx.window.as_ref().ok_or("未找到目标窗口")?.apply(),
    },
];

fn take_image(ctx: &mut Context) -> Result<Image, String> {
    ctx.image.take().ok_or_else(|| "没有图片".into())
}

impl Action {
    pub fn menu_label(&self, ctx: &Context) -> &'static str {
        if self.group == Group::Window && ctx.window.as_ref().is_some_and(WindowPin::is_topmost) {
            "取消置顶"
        } else {
            self.label
        }
    }

    pub fn uses_image(&self) -> bool {
        matches!(self.group, Group::Image | Group::ImageAi)
    }

    pub fn online(&self) -> bool {
        matches!(self.key, "translate" | "translate_clipboard") || self.group == Group::ImageAi
    }

    pub fn reads_text(&self) -> bool {
        matches!(self.group, Group::Clipboard | Group::Lan) || self.key == "translate_clipboard"
    }

    pub fn searches_folder(&self) -> bool {
        self.key == "search_folder"
    }

    pub fn searches_clipboard_folder(&self) -> bool {
        self.key == "search_clipboard_folder"
    }
}

fn translate(text: Option<&str>) -> Result<(), String> {
    let text = text.ok_or("没有可翻译的文字")?;
    crate::ai::submit(crate::ai::Request::TranslateText(text.to_owned()));
    Ok(())
}

pub fn settings() -> Vec<SettingSpec> {
    ACTIONS
        .iter()
        .map(|a| SettingSpec {
            key: a.key,
            label: a.label,
            description: a.description,
            kind: SettingKind::Toggle,
            default: SettingValue::Bool(true),
        })
        .collect()
}

pub fn enabled(config: &ToolConfig) -> Vec<&'static Action> {
    ACTIONS
        .iter()
        .filter(|a| {
            config
                .settings
                .get(a.key)
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        })
        .collect()
}

fn lines(items: &[Item], names: bool) -> String {
    let mut text = String::new();
    for item in items {
        let path = item.path.as_os_str();
        let value = if names {
            item.path.file_name().unwrap_or(path)
        } else {
            path
        };
        if !text.is_empty() {
            text.push_str("\r\n");
        }
        text.push_str(&value.to_string_lossy());
    }
    text
}

pub(crate) fn reveal(path: &std::path::Path) -> Result<(), String> {
    let _sta = Apartment::enter().ok_or("无法初始化资源管理器接口")?;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let pidl = ILCreateFromPathW(path.as_ptr());
        if pidl.is_null() {
            return Err("选中项已不存在或无法访问".into());
        }
        // cidl = 0 时传入目标的绝对 PIDL，由 Shell 打开父目录并选中目标。
        let hr = SHOpenFolderAndSelectItems(pidl, 0, ptr::null(), 0);
        CoTaskMemFree(pidl.cast());
        if hr < 0 {
            return Err("无法在资源管理器中定位选中项".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> [Item; 2] {
        [
            Item {
                path: r"C:\示例\文档 1.txt".into(),
                directory: false,
            },
            Item {
                path: r"C:\示例\目录".into(),
                directory: true,
            },
        ]
    }

    #[test]
    fn clipboard_lines_keep_extensions_and_selection_order() {
        let items = sample();
        assert_eq!(lines(&items, true), "文档 1.txt\r\n目录");
        assert_eq!(
            lines(&items, false),
            "C:\\示例\\文档 1.txt\r\nC:\\示例\\目录"
        );
    }

    #[test]
    fn selected_text_and_clipboard_translation_are_distinct() {
        let keys = |ctx: &Context| {
            enabled(&ToolConfig::default())
                .into_iter()
                .filter(|action| (action.available)(ctx))
                .map(|action| action.key)
                .collect::<Vec<_>>()
        };
        let mut ctx = Context {
            selected: Some("正在阅读".into()),
            copied_text: Some("之前复制".into()),
            ..Default::default()
        };
        assert_eq!(keys(&ctx), ["translate", "copy_selected", "todo_selection", "lan_send"]);
        ctx.selected = None;
        assert_eq!(keys(&ctx), ["translate_clipboard", "lan_send"]);
        ctx.items = sample().into();
        assert!(!keys(&ctx).contains(&"translate_clipboard"));
    }

    #[test]
    fn image_toggles_are_independent_and_pixels_are_consumed_only_once() {
        let mut cfg = ToolConfig::default();
        cfg.settings.insert("save_image".into(), false.into());
        cfg.settings
            .insert("ai_translate_image".into(), false.into());
        let mut ctx = Context {
            image: Some(Image {
                width: 1,
                height: 1,
                pixels: vec![1, 2, 3, 255],
            }),
            ..Context::default()
        };
        let keys = enabled(&cfg)
            .into_iter()
            .filter(|a| (a.available)(&ctx))
            .map(|a| a.key)
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            ["pin_image", "ocr_image", "todo_image", "ai_extract_image", "lan_send"]
        );
        cfg.settings.insert("ocr_image".into(), false.into());
        assert!(
            enabled(&cfg)
                .iter()
                .any(|a| a.key == "todo_image" && (a.available)(&ctx))
        );
        assert_eq!(take_image(&mut ctx).unwrap().pixels, [1, 2, 3, 255]);
        assert!(take_image(&mut ctx).is_err());
    }

    #[test]
    fn menu_follows_selection_and_toggles() {
        let items = sample();
        let keys = |cfg: &ToolConfig, items: &[Item]| {
            let ctx = Context {
                items: items.to_vec(),
                ..Default::default()
            };
            enabled(cfg)
                .into_iter()
                .filter(|a| (a.available)(&ctx))
                .map(|a| a.key)
                .collect::<Vec<_>>()
        };
        let mut cfg = ToolConfig::default();
        assert!(keys(&cfg, &[]).is_empty());
        assert_eq!(
            keys(&cfg, &items[..1]),
            ["copy_path", "copy_name", "reveal", "lan_send"]
        );
        assert_eq!(
            keys(&cfg, &items[1..]),
            ["copy_path", "copy_name", "open_folder", "reveal", "lan_send"]
        );
        assert_eq!(keys(&cfg, &items), ["copy_path", "copy_name", "lan_send"]);
        cfg.settings.insert("copy_name".into(), false.into());
        assert_eq!(keys(&cfg, &items), ["copy_path", "lan_send"]);
    }

    #[test]
    fn folder_search_respects_both_toggles_and_prefers_the_selection_for_duplicates() {
        let root = std::env::current_dir().unwrap();
        let mut ctx = Context {
            items: vec![Item {
                path: root.clone(),
                directory: true,
            }],
            copied: Target::parse(&format!(
                "\"{}\\\"",
                root.display().to_string().to_uppercase()
            )),
            ..Default::default()
        };
        let searches = |cfg: &ToolConfig, ctx: &mut Context| {
            let actions = enabled(cfg);
            ctx.check_folders(
                actions.iter().any(|a| a.searches_folder()),
                actions.iter().any(|a| a.searches_clipboard_folder()),
                None,
            );
            actions
                .into_iter()
                .filter(|a| {
                    (a.searches_folder() || a.searches_clipboard_folder()) && (a.available)(ctx)
                })
                .map(|a| a.key)
                .collect::<Vec<_>>()
        };
        let mut cfg = ToolConfig::default();
        assert_eq!(searches(&cfg, &mut ctx), ["search_folder"]);
        cfg.settings.insert("search_folder".into(), false.into());
        assert_eq!(searches(&cfg, &mut ctx), ["search_clipboard_folder"]);
        cfg.settings
            .insert("search_clipboard_folder".into(), false.into());
        assert!(searches(&cfg, &mut ctx).is_empty());
    }

    #[test]
    fn copied_shell_folder_is_searchable_but_files_links_and_multi_selection_are_not() {
        let root = std::env::current_dir().unwrap();
        let mut ctx = Context::default();
        ctx.check_folders(false, true, Some(root.clone()));
        assert!(ctx.search_clipboard_folder);
        assert!(matches!(ctx.copied, Some(Target::Path(i)) if i.path == root && i.directory));

        let file = root.join("Cargo.toml");
        let mut ctx = Context {
            items: vec![
                Item {
                    path: root,
                    directory: true,
                },
                Item {
                    path: file.clone(),
                    directory: false,
                },
            ],
            ..Default::default()
        };
        ctx.check_folders(true, true, Some(file.clone()));
        assert!(!ctx.search_folder && !ctx.search_clipboard_folder && ctx.copied.is_none());
        ctx.items.remove(0);
        for text in [file.to_str().unwrap(), "https://example.org", "普通文字"] {
            ctx.copied = Target::parse(text);
            ctx.check_folders(true, true, None);
            assert!(!ctx.search_folder && !ctx.search_clipboard_folder);
        }
    }

    #[test]
    fn clipboard_actions_are_independent_of_shell_selection() {
        let mut ctx = Context {
            items: vec![],
            copied: Target::parse("https://example.org/"),
            ..Default::default()
        };
        let keys = |cfg: &ToolConfig, ctx: &Context| {
            enabled(cfg)
                .into_iter()
                .filter(|a| (a.available)(ctx))
                .map(|a| a.key)
                .collect::<Vec<_>>()
        };
        let mut cfg = ToolConfig::default();
        assert_eq!(keys(&cfg, &ctx), ["open_url"]);
        cfg.settings.insert("open_url".into(), false.into());
        assert!(keys(&cfg, &ctx).is_empty());
        ctx.copied = Some(Target::Path(sample().into_iter().next().unwrap()));
        assert_eq!(keys(&cfg, &ctx), ["clipboard_path"]);
        ctx.items = sample().into();
        assert_eq!(
            keys(&cfg, &ctx),
            ["copy_path", "copy_name", "clipboard_path", "lan_send"]
        );
        cfg.settings.insert("clipboard_path".into(), false.into());
        assert_eq!(keys(&cfg, &ctx), ["copy_path", "copy_name", "lan_send"]);
    }
}
