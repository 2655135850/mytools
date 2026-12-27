//! 快捷菜单只读取本次选区和剪贴板快照，只有选中菜单项才执行对应操作。
mod panel;
mod window;

#[cfg(test)]
pub(crate) use panel::exercise_panel;
pub(crate) use panel::install;

use crate::{app::enabled, screenshot};
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::oneshot;

// 同一组操作按桌面能力显示为 X11 菜单或 GTK 操作面板。
enum Actions<'a> {
    Popup(&'a gtk::Menu),
    Panel(&'a gtk::Box, &'a gtk::ApplicationWindow),
}

impl Actions<'_> {
    fn is_empty(&self) -> bool {
        match self {
            Self::Popup(menu) => menu.children().is_empty(),
            Self::Panel(items, _) => items.children().is_empty(),
        }
    }
}

fn action(menu: &Actions<'_>, title: &str, run: impl Fn() + 'static) {
    match menu {
        Actions::Popup(menu) => {
            let item = gtk::MenuItem::with_label(title);
            item.connect_activate(move |_| run());
            menu.append(&item);
        }
        Actions::Panel(items, window) => {
            let button = gtk::Button::new();
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            button.add(&label);
            button.set_tooltip_text(Some(title));
            let window = window.downgrade();
            button.connect_clicked(move |_| {
                run();
                if let Some(w) = window.upgrade() {
                    w.close();
                }
            });
            items.add(&button);
        }
    }
}

fn group(menu: &Actions<'_>, title: &str) {
    match menu {
        Actions::Popup(menu) => {
            if !menu.children().is_empty() {
                menu.append(&gtk::SeparatorMenuItem::new());
            }
            let heading = gtk::MenuItem::with_label(title);
            heading.set_sensitive(false);
            menu.append(&heading);
        }
        Actions::Panel(items, _) => {
            let heading = gtk::Label::new(Some(title));
            heading.set_xalign(0.);
            heading.set_line_wrap(true);
            heading.set_line_wrap_mode(gtk::pango::WrapMode::WordChar);
            heading.style_context().add_class("title-text");
            if !items.children().is_empty() {
                heading.set_margin_top(10);
            }
            items.add(&heading);
        }
    }
}

fn launch(app: &gtk::Application, uri: &str) {
    if let Err(e) = gio::AppInfo::launch_default_for_uri(uri, None::<&gio::AppLaunchContext>) {
        screenshot::notice(app, &format!("无法打开目标，{e}"));
    }
}

fn unquote(text: &str) -> &str {
    let value = text.trim();
    ['\'', '"', '`']
        .into_iter()
        .find_map(|ch| value.strip_prefix(ch)?.strip_suffix(ch))
        .unwrap_or(value)
}

fn web(text: &str) -> Option<(String, String)> {
    let value = unquote(text);
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
        || value.contains(['\\', '"', '<', '>'])
    {
        return None;
    }
    let url = if value
        .get(..4)
        .is_some_and(|s| s.eq_ignore_ascii_case("www."))
    {
        format!("https://{value}")
    } else {
        value.to_string()
    };
    let parsed = url.parse::<hyper::Uri>().ok()?;
    if !matches!(parsed.scheme_str()?, "http" | "https") {
        return None;
    }
    let authority = parsed.authority()?.as_str();
    let host = parsed.host()?;
    if host.is_empty() || authority.contains(['@', '%']) {
        return None;
    }
    if host.starts_with('[') {
        host.strip_prefix('[')?
            .strip_suffix(']')?
            .parse::<std::net::Ipv6Addr>()
            .ok()?;
    } else if host.trim_end_matches('.').split('.').any(|part| {
        part.is_empty()
            || !part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }) {
        return None;
    }
    if authority != host && parsed.port_u16().unwrap_or_default() == 0 {
        return None;
    }
    Some((url, authority.to_owned()))
}

fn local(text: &str) -> Option<PathBuf> {
    let value = unquote(text);
    if value.chars().any(char::is_control) || value.starts_with("//") {
        return None;
    }
    let path = Path::new(value);
    (path.is_absolute() && (path.is_dir() || path.is_file())).then(|| path.to_owned())
}

fn short(s: &str) -> String {
    let mut out = s
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect::<String>();
    if out.len() < s.len() {
        out.push('…');
    }
    out
}

fn paths(app: &gtk::Application, menu: &Actions<'_>, files: Vec<PathBuf>) {
    let labels = files
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n");
    let names: Option<Vec<_>> = files
        .iter()
        .map(|p| p.file_name().map(|s| s.to_string_lossy()))
        .collect();
    action(menu, "复制完整路径", move || {
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&labels)
    });
    if let Some(names) = names {
        let names = names.join("\n");
        action(menu, "复制名称", move || {
            gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&names)
        });
    }
    if let [path] = files.as_slice() {
        if path.is_dir() {
            let uri = gio::File::for_path(path).uri();
            action(
                menu,
                "打开文件夹",
                glib::clone!(@weak app=>move ||launch(&app,&uri)),
            );
            if enabled("file_search") {
                let dir = path.clone();
                action(
                    menu,
                    "在文件夹内搜索",
                    glib::clone!(@weak app=>move ||crate::file_search::folder(&app,&dir)),
                );
            }
        }
        if let Some(parent) = path.parent() {
            let uri = gio::File::for_path(parent).uri();
            action(
                menu,
                "打开所在目录",
                glib::clone!(@weak app=>move ||launch(&app,&uri)),
            );
        }
    }
    if enabled("lan_transfer") {
        action(
            menu,
            "局域网发送文件…",
            glib::clone!(@weak app=>move ||crate::lan_transfer::files(&app,files.clone())),
        );
    }
}

fn text_actions(
    app: &gtk::Application,
    menu: &Actions<'_>,
    source: &str,
    text: String,
    selected: bool,
) {
    if let Some(path) = local(&text) {
        group(
            menu,
            &format!("{source} · {}", short(&path.to_string_lossy())),
        );
        paths(app, menu, vec![path]);
        return;
    }
    group(menu, &format!("{source} · {} 字", text.chars().count()));
    if let Some((url, authority)) = web(&text) {
        action(
            menu,
            &format!("打开链接 · {}", short(&authority)),
            glib::clone!(@weak app=>move ||launch(&app,&url)),
        );
    }
    if selected {
        action(
            menu,
            "复制所选文字",
            glib::clone!(@strong text=>move ||gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text)),
        );
    }
    if enabled("ai") {
        action(
            menu,
            "翻译文字…",
            glib::clone!(@weak app,@strong text=>move ||crate::ai::translate(&app,&text)),
        );
    }
    if enabled("todo") {
        action(
            menu,
            "文字建待办",
            glib::clone!(@weak app,@strong text=>move ||crate::todo::draft(&app,&text)),
        );
    }
    if enabled("lan_transfer") {
        action(
            menu,
            "局域网发送文字…",
            glib::clone!(@weak app=>move ||crate::lan_transfer::text(&app,&text)),
        );
    }
}

fn picture(app: &gtk::Application, menu: &Actions<'_>, image: Pixbuf) {
    group(
        menu,
        &format!("剪贴板图片 · {} × {}", image.width(), image.height()),
    );
    let factor = (148. / image.width() as f64)
        .min(70. / image.height() as f64)
        .min(1.);
    let thumb = image.scale_simple(
        (image.width() as f64 * factor).max(1.) as i32,
        (image.height() as f64 * factor).max(1.) as i32,
        gtk::gdk_pixbuf::InterpType::Bilinear,
    );
    let preview = gtk::Image::from_pixbuf(thumb.as_ref());
    match menu {
        Actions::Popup(popup) => {
            let item = gtk::MenuItem::new();
            item.add(&preview);
            item.set_sensitive(false);
            popup.append(&item);
        }
        Actions::Panel(items, _) => items.add(&preview),
    }
    if enabled("screenshot") {
        action(
            menu,
            "贴图",
            glib::clone!(@weak app,@strong image=>move ||screenshot::pin(&app,&image)),
        );
        action(
            menu,
            "编辑图片",
            glib::clone!(@weak app,@strong image=>move ||screenshot::edit(&app,&image)),
        );
        action(
            menu,
            "保存图片",
            glib::clone!(@weak app,@strong image=>move ||screenshot::save(&app,&image)),
        );
        action(
            menu,
            "本机识字并复制",
            glib::clone!(@weak app,@strong image=>move ||screenshot::ocr(&app,&image)),
        );
    }
    if enabled("ai") {
        action(
            menu,
            "AI 识字 / 翻译…",
            glib::clone!(@weak app,@strong image=>move ||crate::ai::image(&app,&image)),
        );
    }
    if enabled("todo") {
        action(
            menu,
            "图片建待办",
            glib::clone!(@weak app,@strong image=>move ||crate::todo::draft_image(&app,&image)),
        );
    }
    if enabled("lan_transfer") {
        action(
            menu,
            "局域网发送图片…",
            glib::clone!(@weak app=>move ||crate::lan_transfer::image(&app,&image)),
        );
    }
}

fn local_files(uris: &[glib::GString]) -> Option<Vec<PathBuf>> {
    if uris.is_empty() || uris.len() > 4096 {
        return None;
    }
    uris.iter()
        .map(|uri| {
            if !uri.starts_with("file:///") {
                return None;
            }
            gio::File::for_uri(uri).path().filter(|p| p.is_absolute())
        })
        .collect()
}

#[derive(Default)]
struct Snapshot {
    files: Option<Vec<PathBuf>>,
    text: Option<String>,
    image: Option<Pixbuf>,
}

async fn snapshot(clip: gtk::Clipboard, pictures: bool) -> Snapshot {
    // GTK 可以跨进程请求内容，失去响应的选区所有者不应阻塞主循环。
    let read = async {
        let mut value = Snapshot::default();
        let (tx, rx) = oneshot::channel();
        clip.request_contents(&gdk::Atom::intern("TARGETS"), move |_, targets| {
            if !crate::clipboard_history::excluded(targets) {
                let _ = tx.send((
                    targets.targets_include_uri(),
                    targets.targets_include_image(false),
                    targets.targets_include_text(),
                ));
            }
        });
        let Ok((files, image, text)) = rx.await else {
            return value;
        };
        if files {
            let (tx, rx) = oneshot::channel();
            clip.request_uris(move |_, uris| {
                let _ = tx.send(local_files(uris));
            });
            value.files = rx.await.unwrap_or(None);
        } else if image && pictures {
            let (tx, rx) = oneshot::channel();
            clip.request_image(move |_, image| {
                let _ = tx.send(image.cloned());
            });
            value.image = rx.await.unwrap_or(None);
        } else if text {
            let (tx, rx) = oneshot::channel();
            clip.request_text(move |_, text| {
                let _ = tx.send(
                    text.filter(|s| {
                        s.len() <= 131072
                            && !s.trim().is_empty()
                            && s.chars().count() <= 32768
                            && !crate::ai::sensitive_text(s)
                    })
                    .map(str::to_owned),
                );
            });
            value.text = rx.await.unwrap_or(None);
        }
        value
    };
    glib::future_with_timeout(Duration::from_millis(450), read)
        .await
        .unwrap_or_default()
}

thread_local! {
    static MENU:RefCell<Option<gtk::Menu>>=const{RefCell::new(None)};
    static PENDING:Cell<u64>=const{Cell::new(0)};
}

async fn read_snapshots() -> (Snapshot, Snapshot) {
    let primary = gtk::Clipboard::get(&gdk::SELECTION_PRIMARY);
    let clip = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
    futures_util::future::join(snapshot(primary, false), snapshot(clip, true)).await
}

pub(crate) fn open(app: &gtk::Application) {
    if !enabled("mouse_actions") {
        return;
    }
    if !crate::app::x11() {
        panel::open(app);
        return;
    }
    let serial = PENDING.get().wrapping_add(1);
    PENDING.set(serial);
    if let Some(menu) = MENU.take() {
        menu.popdown();
        return;
    }
    let target = window::Target::at_pointer();
    let app = app.clone();
    let hold = app.hold();
    glib::MainContext::default().spawn_local(async move {
        let (selected, copied) = read_snapshots().await;
        if PENDING.get() == serial && enabled("mouse_actions") {
            let menu = gtk::Menu::new();
            populate(&app, &Actions::Popup(&menu), target, selected, copied);
            menu.connect_selection_done(move |_| {
                let _keep = &hold;
                MENU.take();
            });
            MENU.replace(Some(menu.clone()));
            menu.show_all();
            menu.popup_easy(0, gtk::current_event_time());
        }
    });
}

fn populate(
    app: &gtk::Application,
    menu: &Actions<'_>,
    target: Option<window::Target>,
    selection: Snapshot,
    copied: Snapshot,
) {
    let Snapshot {
        files: selected,
        text,
        ..
    } = selection;
    if let Some(files) = &selected {
        group(menu, &format!("选中文件 · {} 项", files.len()));
        paths(app, menu, files.clone());
    } else if let Some(text) = &text {
        text_actions(app, menu, "所选文字", text.clone(), true);
    }
    if let Some(files) = copied.files {
        if selected.as_ref() != Some(&files) {
            group(menu, &format!("剪贴板文件 · {} 项", files.len()));
            paths(app, menu, files);
        }
    } else if let Some(image) = copied.image {
        if image.height() as i64 * image.rowstride() as i64 <= 96 * 1024 * 1024 {
            picture(app, menu, image);
        } else {
            group(menu, "剪贴板图片超过 96 MiB");
        }
    } else if let Some(value) = copied.text.filter(|s| Some(s) != text.as_ref()) {
        text_actions(app, menu, "剪贴板文字", value, false);
    }
    if let Some(target) = target {
        group(menu, &target.title);
        let label = if target.above {
            "取消置顶"
        } else {
            "置顶窗口"
        };
        action(
            menu,
            label,
            glib::clone!(@weak app=>move ||{
                if target.toggle().is_none() {screenshot::notice(&app,"目标窗口已经关闭或窗口管理器不支持置顶。");}
            }),
        );
    }
    if menu.is_empty() {
        group(
            menu,
            if matches!(menu, Actions::Popup(_)) {
                "请先划选或复制文字、图片或文件"
            } else {
                "请先复制文字、图片或文件，再点刷新。"
            },
        );
        action(
            menu,
            "打开 PanTools",
            glib::clone!(@weak app=>move ||crate::app::launch(&app,"home")),
        );
    }
}

#[cfg(test)]
pub(crate) fn exercise_actions(app: &gtk::Application) {
    let menu = gtk::Menu::new();
    text_actions(
        app,
        &Actions::Popup(&menu),
        "选区",
        "核对 Ubuntu 项目".into(),
        true,
    );
    for (label, id) in [
        ("翻译文字…", "ai"),
        ("文字建待办", "todo"),
        ("局域网发送文字…", "lan_transfer"),
    ] {
        let item = menu
            .children()
            .into_iter()
            .filter_map(|i| i.downcast::<gtk::MenuItem>().ok())
            .find(|i| i.label().as_deref() == Some(label))
            .unwrap();
        item.emit_activate();
        assert!(crate::app::existing(app, id).is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_only_accepts_explicit_web_links() {
        assert_eq!(
            web(" 'www.example.org:8443/a?q=1' ").unwrap(),
            (
                "https://www.example.org:8443/a?q=1".into(),
                "www.example.org:8443".into()
            )
        );
        assert!(web("https://[::1]:80/path").is_some());
        for bad in [
            "ssh://example.org",
            "file:///home/pan",
            "http://x:0",
            "https://x:65536",
            "https://a@b/",
            "http://a/\nhttp://b",
            "https://a\\b",
            "plain text",
        ] {
            assert!(web(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn local_paths_must_be_single_and_absolute() {
        assert_eq!(local("\"/\""), Some(PathBuf::from("/")));
        for p in [".", "../x", "//share", "/\n/etc", "file:///etc"] {
            assert!(local(p).is_none());
        }
    }
}
