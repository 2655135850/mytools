//! 目录范围与查询条件只在内存中保留。切换回普通搜索时恢复上一组条件。
mod index;
mod query;
pub(crate) use index::validate_root;

use gtk::{Orientation::Horizontal, gdk, gio, glib, prelude::*};
use index::{PAGE_SIZE, Request, Row, Worker};
use query::{Column, Input, Kind};
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

thread_local! {
    static PANEL: RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
    static REGULAR: RefCell<Input> = RefCell::new(Input::default());
}

struct Panel {
    window: gtk::ApplicationWindow,
    worker: Worker,
    root: RefCell<PathBuf>,
    scope: gtk::Label,
    search: gtk::SearchEntry,
    kind: gtk::ComboBoxText,
    paths: gtk::CheckButton,
    tree: gtk::TreeView,
    model: gtk::ListStore,
    status: gtk::Label,
    pages: gtk::Label,
    prev: gtk::Button,
    next: gtk::Button,
    order: Cell<Option<(Column, bool)>>,
    page: Cell<usize>,
    revision: Cell<u64>,
    rows: RefCell<Vec<Row>>,
    loading: Cell<bool>,
}

pub(crate) fn open(app: &gtk::Application) {
    folder(app, &crate::app::search_root())
}

pub(crate) fn folder(app: &gtk::Application, path: &Path) {
    if !crate::app::enabled("file_search") {
        return;
    }
    if let Some(ui) = PANEL.with(|s| s.borrow().clone()) {
        ui.window.present();
        if ui.root.borrow().as_path() != path {
            ui.change_root(path);
        }
        ui.search.grab_focus();
        return;
    }
    let Some((window, root)) = crate::app::tool_window(app, "file_search", "文件搜索", 950, 600)
    else {
        return;
    };
    let top = gtk::Box::new(Horizontal, 8);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("名称、路径或扩展名，例如  报告 !草稿 ext:pdf;docx"));
    top.pack_start(&search, true, true, 0);
    let kind = gtk::ComboBoxText::new();
    for title in ["全部", "文件", "文件夹"] {
        kind.append_text(title);
    }
    top.add(&kind);
    let paths = gtk::CheckButton::with_label("匹配路径");
    top.add(&paths);
    let refresh = gtk::Button::with_label("刷新");
    top.add(&refresh);
    root.add(&top);
    let location = gtk::Box::new(Horizontal, 8);
    root.add(&location);
    let scope = gtk::Label::new(None);
    scope.set_xalign(0.);
    scope.style_context().add_class("muted");
    scope.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    location.pack_start(&scope, true, true, 0);
    let choose = gtk::Button::with_label("选择目录");
    let reset = gtk::Button::with_label("默认范围");
    location.add(&choose);
    location.add(&reset);
    let model = gtk::ListStore::new(&[String::static_type(); 5]);
    let tree = gtk::TreeView::with_model(&model);
    tree.set_enable_search(false);
    tree.set_tooltip_column(4);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.add(&tree);
    root.pack_start(&scroll, true, true, 0);
    let bar = gtk::Box::new(Horizontal, 8);
    let status = gtk::Label::new(None);
    status.set_xalign(0.);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.style_context().add_class("muted");
    bar.pack_start(&status, true, true, 0);
    let prev = gtk::Button::with_label("上一页");
    let next = gtk::Button::with_label("下一页");
    let pages = gtk::Label::new(None);
    let copy = gtk::Button::with_label("复制路径");
    let locate = gtk::Button::with_label("定位");
    locate.set_tooltip_text(Some("在文件管理器中显示选中项  Ctrl+Enter"));
    let launch = gtk::Button::with_label("打开");
    launch.style_context().add_class("primary");
    bar.add(&prev);
    bar.add(&pages);
    bar.add(&next);
    bar.add(&copy);
    bar.add(&locate);
    bar.add(&launch);
    root.add(&bar);
    let ui = Rc::new(Panel {
        window,
        worker: Worker::start(),
        root: RefCell::default(),
        scope,
        search,
        kind,
        paths,
        tree,
        model,
        status,
        pages,
        prev,
        next,
        order: Cell::default(),
        revision: Cell::default(),
        page: Cell::default(),
        rows: RefCell::default(),
        loading: Cell::default(),
    });
    for (n, title, field, width) in [
        (0, "名称", Column::Name, 200),
        (1, "所在目录", Column::Path, 235),
        (2, "大小", Column::Size, 102),
        (3, "修改时间", Column::Modified, 165),
    ] {
        let cell = gtk::CellRendererText::new();
        cell.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        cell.set_padding(5, 7);
        let col = gtk::TreeViewColumn::new();
        col.set_title(title);
        col.set_min_width(width);
        col.set_resizable(true);
        col.set_expand(n < 2);
        col.set_clickable(true);
        TreeViewColumnExt::pack_start(&col, &cell, true);
        TreeViewColumnExt::add_attribute(&col, &cell, "text", n);
        col.connect_clicked(glib::clone!(@weak ui=>move |_|{
            let reverse=ui.order.get()==Some((field,false));
            ui.order.set(Some((field,reverse)));
            ui.sort_icons();
            ui.request(false,0);
        }));
        ui.tree.append_column(&col);
    }
    ui.search
        .connect_changed(glib::clone!(@weak ui=>move |_| ui.request(false,0)));
    ui.kind
        .connect_changed(glib::clone!(@weak ui=>move |_|ui.request(false,0)));
    ui.paths
        .connect_toggled(glib::clone!(@weak ui=>move |_|ui.request(false,0)));
    ui.prev.connect_clicked(
        glib::clone!(@weak ui=>move |_|ui.request(false,ui.page.get().saturating_sub(1))),
    );
    ui.next
        .connect_clicked(glib::clone!(@weak ui=>move |_|ui.request(false,ui.page.get()+1)));
    refresh.connect_clicked(glib::clone!(@weak ui=>move |_|ui.request(true,0)));
    choose.connect_clicked(glib::clone!(@weak ui=>move |_|{
        let dialog=gtk::FileChooserNative::new(Some("选择搜索目录"),Some(&ui.window),gtk::FileChooserAction::SelectFolder,
            Some("选择"),Some("取消"));
        dialog.set_current_folder(&*ui.root.borrow());
        if dialog.run()==gtk::ResponseType::Accept && let Some(path)=dialog.filename(){ui.change_root(&path);}
    }));
    reset.connect_clicked(
        glib::clone!(@weak ui=>move |_|ui.change_root(&crate::app::search_root())),
    );
    launch.connect_clicked(glib::clone!(@weak ui=>move |_|ui.open_item(false)));
    locate.connect_clicked(glib::clone!(@weak ui=>move |_|ui.open_item(true)));
    copy.connect_clicked(glib::clone!(@weak ui=>move |_|ui.copy()));
    ui.tree
        .connect_row_activated(glib::clone!(@weak ui=>move |_,_,_|ui.open_item(false)));
    ui.search
        .connect_activate(glib::clone!(@weak ui=>move |_|ui.open_item(false)));
    ui.window.connect_key_press_event(glib::clone!(@weak ui=>@default-return glib::Propagation::Proceed,move |_,event|{
        use gdk::keys::constants as key;
        let ctrl=event.state().contains(gdk::ModifierType::CONTROL_MASK);
        match (ctrl,event.keyval()){
            (true,key::f|key::l)=>{ui.search.grab_focus();ui.search.select_region(0,-1);}
            (true,key::Return)=>ui.open_item(true),
            (true,key::c) if !ui.search.has_focus()||ui.search.selection_bounds().is_none()=>ui.copy(),
            (false,key::Down) if ui.search.has_focus()=>ui.tree.grab_focus(),
            (false,key::F5)=>ui.request(true,0),
            (false,key::Escape)=>ui.window.close(),
            _=>return glib::Propagation::Proceed
        }
        glib::Propagation::Stop
    }));
    ui.window.connect_destroy(|_| {
        PANEL.with(|s| s.take());
    });
    glib::timeout_add_local(
        Duration::from_millis(80),
        glib::clone!(@weak ui=>@default-return glib::ControlFlow::Break,move ||{
            ui.receive();glib::ControlFlow::Continue
        }),
    );
    PANEL.with(|s| s.replace(Some(ui.clone())));
    ui.window.show_all();
    ui.change_root(path);
}

impl Panel {
    fn sort_icons(&self) {
        let fields = [Column::Name, Column::Path, Column::Size, Column::Modified];
        for (col, field) in self.tree.columns().iter().zip(fields) {
            col.set_sort_indicator(self.order.get().is_some_and(|(f, _)| f == field));
            col.set_sort_order(if self.order.get() == Some((field, true)) {
                gtk::SortType::Descending
            } else {
                gtk::SortType::Ascending
            });
        }
    }

    fn change_root(&self, path: &Path) {
        self.loading.set(true);
        self.root.replace(path.to_owned());
        self.scope.set_text(&format!("范围   {}", path.display()));
        self.scope.set_tooltip_text(Some(&path.to_string_lossy()));
        let input = if path == crate::app::search_root() {
            REGULAR.with(|s| s.borrow().clone())
        } else {
            Input::default()
        };
        self.search.set_text(&input.text);
        self.kind.set_active(Some(match input.kind {
            Kind::All => 0,
            Kind::File => 1,
            Kind::Folder => 2,
        }));
        self.paths.set_active(input.paths);
        self.order.set(input.order);
        self.sort_icons();
        self.loading.set(false);
        self.search.grab_focus();
        self.request(true, 0);
    }

    fn request(&self, refresh: bool, page: usize) {
        if self.loading.get() {
            return;
        }
        let input = Input {
            text: self.search.text().to_string(),
            kind: match self.kind.active() {
                Some(1) => Kind::File,
                Some(2) => Kind::Folder,
                _ => Kind::All,
            },
            paths: self.paths.is_active(),
            order: self.order.get(),
        };
        let root = self.root.borrow().clone();
        if root == crate::app::search_root() {
            REGULAR.with(|s| s.replace(input.clone()));
        }
        let revision = self.revision.get() + 1;
        self.revision.set(revision);
        self.model.clear();
        self.rows.borrow_mut().clear();
        self.prev.set_sensitive(false);
        self.next.set_sensitive(false);
        self.status.set_text(if refresh {
            "正在扫描目录…"
        } else {
            "正在检索…"
        });
        self.worker.send(Request {
            root,
            input,
            page,
            revision,
            refresh,
        });
    }

    fn receive(&self) {
        let Some(page) = self
            .worker
            .take()
            .filter(|p| p.revision == self.revision.get())
        else {
            return;
        };
        let selected = self.selected();
        self.model.clear();
        self.page.set(page.page);
        let pages = page.matched.div_ceil(PAGE_SIZE).max(1);
        self.pages.set_text(&format!("{} / {pages}", page.page + 1));
        self.prev.set_sensitive(page.page > 0);
        self.next.set_sensitive(page.page + 1 < pages);
        let status = format!("{} 项匹配 · {}", page.matched, page.status);
        self.status.set_text(&status);
        self.status.set_tooltip_text(Some(&status));
        let mut active = None;
        for row in &page.rows {
            let name = row.path.file_name().unwrap_or_default().to_string_lossy();
            let parent = row.path.parent().unwrap_or(Path::new("")).to_string_lossy();
            let size = if row.folder {
                "文件夹".into()
            } else {
                size(row.size)
            };
            let modified = glib::DateTime::from_unix_local(row.modified)
                .and_then(|d| d.format("%Y-%m-%d %H:%M"))
                .unwrap_or_default();
            let tip = glib::markup_escape_text(&row.path.to_string_lossy());
            let iter = self.model.insert_with_values(
                None,
                &[
                    (0, &name.as_ref()),
                    (1, &parent.as_ref()),
                    (2, &size),
                    (3, &modified),
                    (4, &tip),
                ],
            );
            if active.is_none() || Some(&row.path) == selected.as_ref() {
                active = Some(iter);
            }
        }
        self.rows.replace(page.rows);
        if let Some(iter) = active {
            self.tree.selection().select_iter(&iter)
        }
    }

    fn selected(&self) -> Option<PathBuf> {
        let (model, iter) = self.tree.selection().selected()?;
        let path = model.path(&iter)?;
        let i = *path.indices().first()? as usize;
        self.rows.borrow().get(i).map(|row| row.path.clone())
    }

    fn open_item(&self, locate: bool) {
        let Some(path) = self.selected() else { return };
        let status = self.status.clone();
        let open = move |target: &Path| {
            let uri = gio::File::for_path(target).uri();
            if let Err(e) =
                gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>)
            {
                status.set_text(&format!("打开失败：{e}"));
            }
        };
        if !locate {
            open(&path);
            return;
        }
        // 文件管理器不支持 ShowItems 时，仍可打开目标的父目录。
        let parent = path.parent().unwrap_or(&path).to_owned();
        if let Some(bus) = self
            .window
            .application()
            .and_then(|app| app.dbus_connection())
        {
            let args = (vec![gio::File::for_path(path).uri().to_string()], "").to_variant();
            bus.call(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1",
                "ShowItems",
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                3000,
                gio::Cancellable::NONE,
                move |result| {
                    if result.is_err() {
                        open(&parent);
                    }
                },
            );
        } else {
            open(&parent);
        }
    }

    fn copy(&self) {
        if let Some(path) = self.selected() {
            if let Some(path) = path.to_str() {
                gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(path);
                self.status.set_text("已复制完整路径");
            } else {
                self.status.set_text("此路径含非 UTF-8 字符，无法无损复制");
            }
        }
    }
}

fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    for suffix in ["KiB", "MiB", "GiB", "TiB"] {
        value /= 1024.;
        if value < 1024. || suffix == "TiB" {
            return format!("{value:.1} {suffix}");
        }
    }
    unreachable!()
}
