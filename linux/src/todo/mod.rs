//! 待办只在打开列表时保留完整记录，后台只保存下一次提醒时间。
mod editor;
mod store;

use gtk::{
    Orientation::{Horizontal, Vertical},
    gdk, gio, glib,
    prelude::*,
};
use std::{cell::RefCell, rc::Rc, time::Duration};
use store::{Filter, Repeat, Status, Store, Task};

thread_local! {
    static PANEL: RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
    static NEXT: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn now() -> String {
    glib::DateTime::now_local()
        .and_then(|d| d.format("%Y-%m-%d %H:%M"))
        .expect("系统本地时间")
        .to_string()
}

fn load() -> Result<Store, String> {
    Store::open(crate::app::data_dir().join("tasks.json"))
}

fn schedule(store: &Store) {
    NEXT.with(|s| s.replace(store.next_reminder().map(str::to_owned)));
}

fn notify(app: &gtk::Application, store: &mut Store, minute: &str) -> Result<(), String> {
    let due = store.due(minute);
    if !due.is_empty() {
        let title = format!("有 {} 项待办到期", due.len());
        let summary = due
            .iter()
            .take(3)
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if app.dbus_connection().is_some() {
            let popup = gio::Notification::new(&title);
            popup.set_body(Some(&summary));
            popup.set_default_action("app.todo");
            app.send_notification(Some("todo-due"), &popup);
        } else {
            let dialog = gtk::MessageDialog::new(
                app.active_window().as_ref(),
                gtk::DialogFlags::empty(),
                gtk::MessageType::Info,
                gtk::ButtonsType::Close,
                &format!("{title}\n{summary}"),
            );
            dialog.set_application(Some(app));
            dialog.connect_response(|d, _| d.close());
            dialog.show_all();
        }
        store.mark_due(minute)?;
    }
    schedule(store);
    Ok(())
}

pub(crate) fn start(app: &gtk::Application) {
    match load() {
        Ok(store) => schedule(&store),
        Err(error) => eprintln!("{error}"),
    }
    let app = app.downgrade();
    let mut previous = String::new();
    glib::timeout_add_local(Duration::from_secs(10), move || {
        let Some(app) = app.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if !crate::app::enabled("todo") {
            return glib::ControlFlow::Continue;
        }
        let minute = now();
        let ui = PANEL.with(|s| s.borrow().clone());
        if previous != minute {
            if let Some(ui) = &ui {
                ui.refresh(ui.selected());
            }
            previous = minute.clone();
        }
        if NEXT.with(|s| s.borrow().as_ref().is_some_and(|d| d <= &minute)) {
            let result = if let Some(ui) = ui {
                notify(&app, &mut ui.store.borrow_mut(), &minute)
            } else {
                load().and_then(|mut store| notify(&app, &mut store, &minute))
            };
            if let Err(error) = result {
                eprintln!("{error}");
            }
        }
        glib::ControlFlow::Continue
    });
}

struct Panel {
    window: gtk::ApplicationWindow,
    store: RefCell<Store>,
    stack: gtk::Stack,
    search: gtk::SearchEntry,
    filter: gtk::ComboBoxText,
    tree: gtk::TreeView,
    model: gtk::ListStore,
    label: gtk::Label,
    editor: editor::Editor,
    complete: gtk::Button,
    waiting: gtk::Button,
}

fn combo(labels: &[&str]) -> gtk::ComboBoxText {
    let combo = gtk::ComboBoxText::new();
    for label in labels {
        combo.append_text(label)
    }
    combo.set_active(Some(0));
    combo
}

fn message(window: &gtk::ApplicationWindow, text: &str, confirm: bool) -> bool {
    let (kind, buttons) = if confirm {
        (gtk::MessageType::Question, gtk::ButtonsType::YesNo)
    } else {
        (gtk::MessageType::Error, gtk::ButtonsType::Close)
    };
    let d = gtk::MessageDialog::new(Some(window), gtk::DialogFlags::MODAL, kind, buttons, text);
    let yes = d.run() == gtk::ResponseType::Yes;
    d.close();
    yes
}

pub(crate) fn draft(app: &gtk::Application, text: &str) {
    open(app);
    if let Some(ui) = PANEL.with(|s| s.borrow().clone()) {
        ui.import(text);
    }
}

pub(crate) fn open(app: &gtk::Application) {
    if !crate::app::enabled("todo") {
        return;
    }
    let Some((window, root)) = crate::app::tool_window(app, "todo", "待办管理", 830, 540)
    else {
        return;
    };
    let store = match load() {
        Ok(store) => store,
        Err(error) => {
            message(&window, &error, false);
            window.close();
            return;
        }
    };
    schedule(&store);
    let stack = gtk::Stack::new();
    root.pack_start(&stack, true, true, 0);
    let list = gtk::Box::new(Vertical, 12);
    stack.add_named(&list, "list");
    let top = gtk::Box::new(Horizontal, 8);
    list.add(&top);
    let filter = combo(&["全部", "今天", "逾期", "待回复", "已完成"]);
    top.add(&filter);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("搜索标题、来源、备注，或 @完整来源"));
    top.pack_start(&search, true, true, 0);
    let paste = gtk::Button::with_label("粘贴导入");
    let add = gtk::Button::with_label("新建待办");
    add.style_context().add_class("primary");
    top.add(&paste);
    top.add(&add);
    let model = gtk::ListStore::new(&[
        u64::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
    ]);
    let tree = gtk::TreeView::with_model(&model);
    tree.set_enable_search(false);
    for (n, title, width) in [
        (1, "状态", 82),
        (2, "标题", 175),
        (3, "来源", 110),
        (4, "到期时间", 157),
        (5, "重复", 67),
    ] {
        let cell = gtk::CellRendererText::new();
        cell.set_ellipsize(gtk::pango::EllipsizeMode::End);
        cell.set_padding(5, 9);
        let column = gtk::TreeViewColumn::new();
        column.set_title(title);
        column.set_min_width(width);
        column.set_resizable(true);
        column.set_expand(n == 2);
        TreeViewColumnExt::pack_start(&column, &cell, true);
        TreeViewColumnExt::add_attribute(&column, &cell, "text", n);
        tree.append_column(&column);
    }
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.add(&tree);
    list.pack_start(&scroll, true, true, 0);
    let actions = gtk::Box::new(Horizontal, 8);
    list.add(&actions);
    let label = gtk::Label::new(None);
    label.set_xalign(0.);
    label.style_context().add_class("muted");
    actions.pack_start(&label, true, true, 0);
    let edit = gtk::Button::with_label("编辑");
    let complete = gtk::Button::with_label("完成");
    let waiting = gtk::Button::with_label("待回复");
    let source = gtk::Button::with_label("同来源");
    let remove = gtk::Button::with_label("删除");
    for button in [&edit, &complete, &waiting, &source, &remove] {
        actions.add(button);
    }
    let editor = editor::Editor::new(&stack);
    let ui = Rc::new(Panel {
        window,
        store: RefCell::new(store),
        stack,
        search,
        filter,
        tree,
        model,
        label,
        editor,
        complete,
        waiting,
    });
    ui.editor.connect(&ui);
    ui.search
        .connect_search_changed(glib::clone!(@weak ui=>move |_|ui.refresh(None)));
    ui.filter
        .connect_changed(glib::clone!(@weak ui=>move |_|ui.refresh(None)));
    ui.tree
        .connect_row_activated(glib::clone!(@weak ui=>move |_,_,_|ui.edit_selected()));
    ui.search
        .connect_activate(glib::clone!(@weak ui=>move |_|ui.edit_selected()));
    add.connect_clicked(glib::clone!(@weak ui=>move |_|ui.edit(Task::default())));
    paste.connect_clicked(glib::clone!(@weak ui=>move |_|ui.paste()));
    edit.connect_clicked(glib::clone!(@weak ui=>move |_|ui.edit_selected()));
    ui.complete
        .connect_clicked(glib::clone!(@weak ui=>move |_|ui.change(false)));
    ui.waiting
        .connect_clicked(glib::clone!(@weak ui=>move |_|ui.change(true)));
    source.connect_clicked(glib::clone!(@weak ui=>move |_|{
        if let Some(t)=ui.current(){ui.search.set_text(&format!("@{}",t.source.trim()));}
    }));
    remove.connect_clicked(glib::clone!(@weak ui=>move |_|{
        if let Some(t)=ui.current() && message(&ui.window,&format!("删除「{}」？",t.title),true) {
            let result=ui.store.borrow_mut().delete(t.id);
            match result {
                Ok(())=>{schedule(&ui.store.borrow());ui.refresh(None);}
                Err(e)=>{message(&ui.window,&e,false);}
            }
        }
    }));
    ui.tree
        .selection()
        .connect_changed(glib::clone!(@weak ui=>move |_|{
            let task=ui.current();
            let done=task.as_ref().is_some_and(|t| t.status==Status::Done);
            let waiting=task.as_ref().is_some_and(|t|t.status==Status::Waiting);
            let repeat=task.as_ref().is_some_and(|t|t.repeat!=Repeat::None);
            ui.complete.set_label(if done {"重新打开"}else if repeat{"完成并顺延"}else{"完成"});
            ui.waiting.set_label(if waiting {"移回待办"}else{"待回复"});
            for b in [&edit,&ui.complete,&remove]{ b.set_sensitive(task.is_some()) }
            ui.waiting.set_sensitive(task.is_some() && !done);
            source.set_sensitive(task.is_some_and(|t|!t.source.trim().is_empty()));
        }));
    ui.window.connect_key_press_event(glib::clone!(@weak ui=>@default-return glib::Propagation::Proceed,move |_,event|{
        use gdk::keys::constants as key;
        let ctrl=event.state().contains(gdk::ModifierType::CONTROL_MASK);
        match (ui.editing(),ctrl,event.keyval()) {
            (false,true,key::n)=>ui.edit(Task::default()),
            (false,true,key::v)=>ui.paste(),
            (false,true,key::f)=>{ui.search.grab_focus();ui.search.select_region(0,-1);}
            (false,true,key::Return)=>ui.change(false),
            (true,true,key::Return)=>ui.save(ui.editor.read()),
            (true,false,key::Escape)=>ui.finish_edit(),
            (false,false,key::Escape)=>if ui.search.text().is_empty(){ui.window.close()}else{ui.search.set_text("")},
            _=>return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }));
    ui.window.connect_destroy(|_| {
        PANEL.with(|s| s.take());
    });
    PANEL.with(|s| s.replace(Some(ui.clone())));
    ui.window.show_all();
    ui.stack.set_visible_child_name("list");
    ui.refresh(None);
    ui.search.grab_focus();
}

impl Panel {
    fn selected(&self) -> Option<u64> {
        let (model, iter) = self.tree.selection().selected()?;
        model.value(&iter, 0).get().ok()
    }

    fn current(&self) -> Option<Task> {
        self.store.borrow().get(self.selected()?).cloned()
    }

    fn refresh(&self, select: Option<u64>) {
        self.model.clear();
        let filter = match self.filter.active() {
            Some(1) => Filter::Today,
            Some(2) => Filter::Overdue,
            Some(3) => Filter::Waiting,
            Some(4) => Filter::Done,
            _ => Filter::All,
        };
        let query = self.search.text();
        let source = query.trim().strip_prefix('@').filter(|s| !s.is_empty());
        let time = now();
        let store = self.store.borrow();
        let mut count = 0;
        let mut row = None;
        for t in store.list(filter, if source.is_some() { "" } else { &query }, &time) {
            if source.is_some_and(|s| !s.eq_ignore_ascii_case(t.source.trim())) {
                continue;
            }
            let status = match t.status {
                Status::Waiting => "待回复",
                Status::Done => "已完成",
                Status::Open if t.overdue(&time) => "逾期",
                Status::Open => "待办",
            };
            let repeat = match t.repeat {
                Repeat::None => "",
                Repeat::Daily => "每天",
                Repeat::Weekly => "每周",
                Repeat::Monthly => "每月",
            };
            let iter = self.model.append();
            self.model.set(
                &iter,
                &[
                    (0, &t.id),
                    (1, &status),
                    (2, &t.title),
                    (3, &t.source),
                    (4, &t.due),
                    (5, &repeat),
                ],
            );
            if Some(t.id) == select || count == 0 {
                row = Some(iter);
            }
            count += 1;
        }
        self.label.set_text(&format!("{count} 项"));
        if let Some(iter) = row {
            self.tree.selection().select_iter(&iter);
        } else {
            self.tree.selection().emit_by_name::<()>("changed", &[]);
        }
    }

    fn edit_selected(&self) {
        self.edit(self.current().unwrap_or_else(|| Task {
            title: self.search.text().to_string(),
            ..Default::default()
        }))
    }
    fn change(&self, waiting: bool) {
        if let Some(mut t) = self.current() {
            t.status = if waiting {
                if t.status == Status::Waiting {
                    Status::Open
                } else {
                    Status::Waiting
                }
            } else if t.status == Status::Done {
                Status::Open
            } else {
                Status::Done
            };
            self.save(t)
        }
    }
    fn save(&self, task: Task) {
        let result = self.store.borrow_mut().save(task);
        match result {
            Ok(id) => {
                schedule(&self.store.borrow());
                if self.editing() {
                    self.finish_edit();
                    self.search.set_text("");
                    self.filter.set_active(Some(0));
                }
                self.refresh(Some(id));
            }
            Err(e) => {
                message(&self.window, &e, false);
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn exercise_save() {
    let ui = PANEL.with_borrow(Clone::clone).unwrap();
    assert!(ui.editing());
    ui.editor.submit();
    let store = load().unwrap();
    let results = store.list(Filter::All, "Ubuntu", &now());
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "核对 Ubuntu 项目");
    std::fs::remove_file(crate::app::data_dir().join("tasks.json")).unwrap();
}

pub(crate) fn draft_image(app: &gtk::Application, image: &gtk::gdk_pixbuf::Pixbuf) {
    open(app);
    if let Some(ui) = PANEL.with(|s| s.borrow().clone()) {
        ui.import_image(image);
    }
}
