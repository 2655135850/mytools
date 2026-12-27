//! 请求与剪贴板所有者关联，迟到的回调不得覆盖新记录或恢复已清空的历史。
use gtk::{gdk, gdk_pixbuf::Pixbuf, glib, prelude::*};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

#[derive(Clone)]
enum Item {
    Text(String),
    Image(Pixbuf),
    Files(Vec<String>),
}
impl Item {
    fn bytes(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Image(img) => img.byte_length(),
            Self::Files(paths) => paths.iter().map(|p| p.len() + 1).sum(),
        }
    }
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), Self::Text(b)) => a == b,
            (Self::Files(a), Self::Files(b)) => a == b,
            (Self::Image(a), Self::Image(b)) => {
                a.width() == b.width()
                    && a.height() == b.height()
                    && a.read_pixel_bytes() == b.read_pixel_bytes()
            }
            _ => false,
        }
    }
    fn summary(&self) -> (&'static str, String) {
        match self {
            Self::Text(text) => (
                "文字",
                text.chars()
                    .take(180)
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect(),
            ),
            Self::Image(img) => ("图片", format!("{} × {} 像素", img.width(), img.height())),
            Self::Files(uris) => (
                "文件",
                format!(
                    "{} 项   {}",
                    uris.len(),
                    gtk::gio::File::for_uri(&uris[0]).parse_name()
                ),
            ),
        }
    }
    fn matches(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let (kind, preview) = self.summary();
        if kind.contains(query) || preview.to_lowercase().contains(query) {
            return true;
        }
        match self {
            Self::Text(content) => content.to_lowercase().contains(query),
            Self::Image(_) => false,
            Self::Files(uris) => uris.iter().any(|uri| {
                gtk::gio::File::for_uri(uri)
                    .parse_name()
                    .to_lowercase()
                    .contains(query)
            }),
        }
    }
    fn restore(&self) {
        let clipboard = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        match self {
            Self::Text(t) => clipboard.set_text(t),
            Self::Image(img) => clipboard.set_image(img),
            Self::Files(uris) => {
                let uris = uris.clone();
                let entries = ["text/uri-list", "x-special/gnome-copied-files"]
                    .map(|s| gtk::TargetEntry::new(s, gtk::TargetFlags::empty(), 0));
                clipboard.set_with_data(&entries, move |_, data, _| {
                    if data.target().name() == "text/uri-list" {
                        data.set_uris(&uris.iter().map(|s| s.as_str()).collect::<Vec<_>>());
                    } else {
                        data.set(
                            &data.target(),
                            8,
                            format!("copy\n{}", uris.join("\n")).as_bytes(),
                        )
                    }
                });
            }
        }
    }
}

#[derive(Default)]
struct History {
    records: VecDeque<Rc<Item>>,
    limit: usize,
    version: u64,
    hook: Option<glib::SignalHandlerId>,
    list: glib::WeakRef<gtk::ListBox>,
}
impl History {
    fn trim(&mut self) {
        self.records.truncate(self.limit);
        while self.records.iter().map(|r| r.bytes()).sum::<usize>() > 96 * 1024 * 1024 {
            self.records.pop_back();
        }
    }
    fn push(&mut self, v: u64, item: Item) -> bool {
        if self.limit == 0 || v != self.version || item.bytes() == 0 {
            return false;
        }
        if match &item {
            Item::Text(s) => s.encode_utf16().count() > 1048576 || crate::ai::sensitive_text(s),
            Item::Files(uris) => {
                uris.len() > 10000
                    || item.bytes() > 2 * 1024 * 1024
                    || !uris.iter().all(|u| u.starts_with("file://"))
            }
            Item::Image(_) => item.bytes() > 32 * 1024 * 1024,
        } {
            return false;
        }
        self.records.retain(|r| !r.same(&item));
        self.records.push_front(Rc::new(item));
        self.trim();
        true
    }
}
thread_local! {static HISTORY:RefCell<History>=RefCell::default();}
fn accept(v: u64, item: Item) {
    if HISTORY.with_borrow_mut(|h| h.push(v, item)) {
        refresh();
    }
}
pub(crate) fn excluded(targets: &gtk::SelectionData) -> bool {
    let types = targets.targets().unwrap_or_default();
    types.iter().any(|t| {
        matches!(
            t.name().as_str(),
            "application/x-kde-passwordManagerHint"
                | "x-kde-passwordManagerHint"
                | "x-special/gnome-copied-password"
        )
    })
}
fn capture(clip: &gtk::Clipboard) {
    let version = HISTORY.with_borrow_mut(|h| {
        h.version += 1;
        h.version
    });
    clip.request_contents(&gdk::Atom::intern("TARGETS"), move |clip, targets| {
        if !HISTORY.with_borrow(|h| h.limit != 0 && h.version == version) {
            return;
        }
        if excluded(targets) {
            return;
        }
        if targets.targets_include_uri() {
            clip.request_uris(move |_, uris| {
                accept(
                    version,
                    Item::Files(uris.iter().map(ToString::to_string).collect()),
                )
            });
        } else if targets.targets_include_image(false) {
            clip.request_image(move |_, img| {
                if let Some(i) = img {
                    accept(version, Item::Image(i.clone()))
                }
            });
        } else if targets.targets_include_text() {
            clip.request_text(move |_, text| {
                if let Some(t) = text {
                    accept(version, Item::Text(t.into()))
                }
            });
        }
    });
}
pub(crate) fn configure(limit: usize) {
    let clip = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
    HISTORY.with_borrow_mut(|h| {
        h.version += 1;
        h.limit = limit.min(100);
        h.trim();
        if limit == 0 {
            if let Some(hook) = h.hook.take() {
                clip.disconnect(hook);
            }
        } else if h.hook.is_none() {
            h.hook = Some(clip.connect_local("owner-change", false, |args| {
                if let Ok(clipboard) = args[0].get::<gtk::Clipboard>() {
                    capture(&clipboard);
                }
                None
            }));
        }
    });
    refresh();
}
fn refresh() {
    let Some((list, items)) =
        HISTORY.with_borrow(|h| h.list.upgrade().map(|l| (l, h.records.clone())))
    else {
        return;
    };
    for row in list.children() {
        list.remove(&row)
    }
    for item in items {
        let (kind, text) = item.summary();
        let row = gtk::ListBoxRow::new();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.set_border_width(10);
        let tag = gtk::Label::new(Some(kind));
        tag.style_context().add_class("muted");
        line.add(&tag);
        if let Item::Image(img) = &*item {
            let w = (img.width() as i64 * 38 / i64::from(img.height())).clamp(1, 80) as i32;
            if let Some(icon) = img.scale_simple(w, 38, gtk::gdk_pixbuf::InterpType::Bilinear) {
                line.add(&gtk::Image::from_pixbuf(Some(&icon)))
            }
        }
        let preview = gtk::Label::new(Some(&text));
        preview.set_xalign(0.);
        preview.set_ellipsize(gtk::pango::EllipsizeMode::End);
        line.pack_start(&preview, true, true, 0);
        row.add(&line);
        list.add(&row);
    }
    list.show_all();
    select_first(&list);
}
fn select_first(list: &gtk::ListBox) {
    let first = list
        .children()
        .into_iter()
        .find(|r| r.is_child_visible())
        .and_then(|r| r.downcast::<gtk::ListBoxRow>().ok());
    list.select_row(first.as_ref());
}
pub(crate) fn open(app: &gtk::Application) {
    let Some((window, body)) =
        crate::app::tool_window(app, "clipboard_history", "剪贴板", 510, 450)
    else {
        return;
    };
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("搜索文字、文件路径或类型"));
    body.add(&search);
    let list = gtk::ListBox::new();
    let empty = gtk::Label::new(Some(if crate::app::clipboard_limit() == 0 {
        "历史容量为 0，请在设置中启用"
    } else {
        "暂无记录，复制文字、图片或文件后会显示在这里"
    }));
    let initial = empty.text();
    list.set_filter_func(Some(Box::new(glib::clone!(@weak search=>@default-return false, move |r:&gtk::ListBoxRow|{
        let query=search.text().trim().to_lowercase();
        HISTORY.with_borrow(|h|h.records.get(r.index() as usize).is_some_and(|item|item.matches(&query)))
    }))));
    search.connect_changed(glib::clone!(@weak list,@weak empty=>move |s|{
        empty.set_text(if s.text().trim().is_empty(){initial.as_str()}else{"没有匹配的历史记录"});
        list.invalidate_filter();
        select_first(&list);
    }));
    search.connect_activate(glib::clone!(@weak list=>move |_|{
        if let Some(row)=list.selected_row().filter(|r|r.is_child_visible()){row.emit_activate();}
    }));
    search.connect_stop_search(glib::clone!(@weak window=>move |_|window.close()));
    empty.set_margin_top(28);
    empty.show();
    list.set_placeholder(Some(&empty));
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.add(&list);
    body.pack_start(&scroll, true, true, 0);
    HISTORY.with_borrow_mut(|h| h.list.set(Some(&list)));
    list.connect_row_activated(glib::clone!(@weak window=>move |_,row|{
        if let Some(item)=HISTORY.with_borrow(|h|h.records.get(row.index() as usize).cloned()){
            item.restore();window.close();
        }
    }));
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let note = gtk::Label::new(Some("点击重新复制 · 记录仅保存在内存中"));
    note.style_context().add_class("muted");
    actions.add(&note);
    let clear = gtk::Button::with_label("清空历史");
    clear.connect_clicked(|_| {
        HISTORY.with_borrow_mut(|h| {
            h.version += 1;
            h.records.clear()
        });
        refresh()
    });
    actions.pack_end(&clear, false, false, 0);
    body.add(&actions);
    refresh();
    window.show_all();
    search.grab_focus();
}

#[cfg(test)]
pub(crate) fn exercise_history(filter: &gtk::SearchEntry) {
    let version = HISTORY.with_borrow(|h| h.version);
    accept(version, Item::Text("演示文字".into()));
    accept(version, Item::Text("第二条".into()));
    let list = HISTORY.with_borrow(|h| h.list.upgrade()).unwrap();
    assert_eq!(list.children().len(), 2);
    filter.set_text("演示");
    assert_eq!(list.selected_row().unwrap().index(), 1);
    filter.emit_activate();
    let clip = gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
    assert_eq!(clip.wait_for_text().as_deref(), Some("演示文字"));
}
#[test]
fn bounded_and_private() {
    let mut h = History {
        limit: 2,
        ..Default::default()
    };
    for s in ["one", "two", "two", "three"] {
        assert!(h.push(0, Item::Text(s.into())))
    }
    assert_eq!(h.records.len(), 2);
    assert_eq!(h.records[1].summary().1, "two");
    assert!(!h.push(0, Item::Text(format!("sk-{}", "x".repeat(20)))));
    assert!(!h.push(2, Item::Text("已过期".into())));
    h.limit = 0;
    h.trim();
    assert!(h.records.is_empty());
}
