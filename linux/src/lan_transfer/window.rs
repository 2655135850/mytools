//! GTK 只持有界面状态。目录遍历、图片编码和网络操作在 Worker 所在线程池完成。
use super::{
    Settings,
    files::{self, Batch, Input},
    net::{self, Event, Target, Worker},
    receive::{Decision, Offer},
};
use gtk::{
    Orientation::{Horizontal, Vertical},
    gdk, gdk_pixbuf, gio, glib,
    prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, VecDeque},
    net::SocketAddr,
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn styled<W: IsA<gtk::Widget>>(widget: W, name: &str) -> W {
    widget.style_context().add_class(name);
    widget
}

fn label(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.);
    label
}

fn line(text: &str) -> gtk::Label {
    let view = label(text);
    view.set_ellipsize(gtk::pango::EllipsizeMode::End);
    view.set_hexpand(true);
    view
}

fn status(label: &gtk::Label, message: &str) {
    label.set_text(message);
    label.set_tooltip_text(Some(message));
}

fn scroll(widget: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let pane = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    pane.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    pane.add(widget);
    pane.set_vexpand(true);
    pane
}

fn text_area(editable: bool) -> gtk::TextView {
    let view = gtk::TextView::new();
    view.set_editable(editable);
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.set_pixels_below_lines(5);
    view
}

fn text_buffer(view: &gtk::TextView) -> gtk::TextBuffer {
    view.buffer().expect("GTK TextView 自带缓冲区")
}

fn button(text: &str) -> gtk::Button {
    gtk::Button::with_label(text)
}

fn protocol(https: bool) -> &'static str {
    if https { "HTTPS" } else { "HTTP 明文" }
}

fn clipboard() -> gtk::Clipboard {
    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD)
}

fn file_input(uris: &[glib::GString]) -> Result<Input, String> {
    let paths: Option<Vec<_>> = uris
        .iter()
        .map(|uri| gio::File::for_uri(uri).path())
        .collect();
    Ok(Input::Files(paths.ok_or("请使用本地文件或文件夹")?))
}

struct Panel {
    window: gtk::ApplicationWindow,
    cfg: Settings,
    pages: gtk::Stack,
    addresses: gtk::ComboBoxText,
    outgoing: Worker,
    input: gtk::Box,
    files: gtk::Stack,
    model: gtk::ListStore,
    summary: gtk::Label,
    remove: gtk::Button,
    select: gtk::Button,
    batch: RefCell<Arc<Batch>>,
    adding: Cell<bool>,
    destinations: gtk::Box,
    address: gtk::Entry,
    peers: gtk::Box,
    empty: gtk::Label,
    discovered: RefCell<BTreeMap<SocketAddr, Target>>,
    chosen: RefCell<Option<Target>>,
    scheme: gtk::Label,
    send: gtk::Button,
    cancel: gtk::Button,
    job: RefCell<Option<CancellationToken>>,
    note: gtk::Label,
    incoming: RefCell<Option<Worker>>,
    listen: gtk::Button,
    service: gtk::Label,
    request: gtk::Box,
    origin: gtk::Label,
    preview: gtk::TextBuffer,
    offer: RefCell<Option<Offer>>,
    copy: gtk::Button,
    activity: gtk::Label,
    history: gtk::TextBuffer,
    history_lengths: RefCell<VecDeque<i32>>,
    active_files: RefCell<std::collections::BTreeSet<String>>,
}

thread_local! {
    static ACTIVE: RefCell<std::rc::Weak<Panel>> = RefCell::default();
}

pub(super) fn open(app: &gtk::Application, cfg: Settings) {
    if let Some(window) = crate::app::existing(app, "lan_transfer") {
        window.present();
    } else {
        let _ = build_panel(app, cfg);
    }
}

pub(super) fn append(app: &gtk::Application, cfg: Settings, input: Input) {
    if !crate::app::enabled("lan_transfer") {
        return;
    }
    open(app, cfg);
    if let Some(panel) = ACTIVE.with_borrow(std::rc::Weak::upgrade) {
        panel.pages.set_visible_child_name("send");
        if panel.locked() {
            status(&panel.note, "当前任务尚未结束，请稍后再追加");
            return;
        }
        panel.append(move || Ok(input));
    }
}

pub(super) fn add_image(image: &gdk_pixbuf::Pixbuf) {
    if let Some(panel) = ACTIVE.with_borrow(std::rc::Weak::upgrade) {
        panel.pages.set_visible_child_name("send");
        panel.append_image(image);
    }
}

fn build_panel(app: &gtk::Application, cfg: Settings) -> Option<Rc<Panel>> {
    let window = styled(gtk::ApplicationWindow::new(app), "pantools");
    window.set_widget_name("lan_transfer");
    window.set_title("PanTools · 局域网传输");
    window.set_default_size(938, 590);
    window.set_position(gtk::WindowPosition::Center);
    let css = gtk::CssProvider::new();
    if css.load_from_data(include_bytes!("style.css")).is_ok()
        && let Some(screen) = gdk::Screen::default()
    {
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        window
            .connect_destroy(move |_| gtk::StyleContext::remove_provider_for_screen(&screen, &css));
    }
    let outgoing = match Worker::start(cfg.clone(), false, net::ips()) {
        Ok(worker) => worker,
        Err(e) => {
            let dialog = gtk::MessageDialog::new(
                Some(&window),
                gtk::DialogFlags::MODAL,
                gtk::MessageType::Error,
                gtk::ButtonsType::Close,
                &e,
            );
            dialog.run();
            dialog.close();
            window.close();
            return None;
        }
    };

    let pages = styled(gtk::Stack::new(), "surface");
    pages.set_border_width(18);
    window.add(&pages);
    let header = gtk::HeaderBar::new();
    header.set_spacing(10);
    header.set_show_close_button(true);
    let tabs = gtk::StackSwitcher::new();
    tabs.set_stack(Some(&pages));
    header.set_custom_title(Some(&tabs));
    header.pack_start(&styled(label("局域网传输"), "title-text"));
    let pin = gtk::ToggleButton::with_label("置顶");
    pin.connect_toggled(
        glib::clone!(@weak window => move |pin| window.set_keep_above(pin.is_active())),
    );
    header.pack_start(&pin);
    let addresses = gtk::ComboBoxText::new();
    addresses.set_tooltip_text(Some("选择要展示和复制的本机 IPv4 地址"));
    let copy_ip = button("复制 IP");
    copy_ip.connect_clicked(glib::clone!(@weak addresses => move |_| {
        if let Some(ip) = addresses.active_id() {
            clipboard().set_text(&ip);
        }
    }));
    header.pack_end(&copy_ip);
    header.pack_end(&addresses);
    window.set_titlebar(Some(&header));

    let sending = gtk::Box::new(Vertical, 14);
    pages.add_titled(&sending, "send", "   发送   ");
    let columns = gtk::Box::new(Horizontal, 14);
    sending.pack_start(&columns, true, true, 0);
    let input = styled(gtk::Box::new(Vertical, 12), "panel");
    columns.pack_start(&input, true, true, 0);
    let caption = gtk::Box::new(Horizontal, 10);
    caption.add(&styled(label("发送内容"), "title-text"));
    let summary = styled(line(""), "muted");
    caption.pack_end(&summary, true, true, 0);
    input.add(&caption);
    let actions = gtk::Box::new(Horizontal, 7);
    let add = button("添加文件");
    let folder = button("文件夹");
    let paste = button("粘贴");
    paste.set_tooltip_text(Some("Ctrl+V 追加文件、图片或文本"));
    let compose = button("输入文字");
    for action in [&add, &folder, &paste, &compose] {
        actions.add(action);
    }
    input.add(&actions);

    let model = gtk::ListStore::new(&[
        bool::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
        String::static_type(),
    ]);
    let tree = gtk::TreeView::with_model(&model);
    tree.set_enable_search(false);
    tree.set_tooltip_column(4);
    let toggle = gtk::CellRendererToggle::new();
    let mark = gtk::TreeViewColumn::new();
    gtk::prelude::TreeViewColumnExt::pack_start(&mark, &toggle, false);
    gtk::prelude::TreeViewColumnExt::add_attribute(&mark, &toggle, "active", 0);
    tree.append_column(&mark);
    for (number, title, width, expand) in [
        (5, "类型", 64, false),
        (1, "名称", 115, true),
        (3, "来源 / 预览", 115, true),
        (2, "大小", 85, false),
    ] {
        let cell = gtk::CellRendererText::new();
        cell.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let col = gtk::TreeViewColumn::new();
        col.set_title(title);
        col.set_min_width(width);
        if number == 2 {
            cell.set_xalign(1.0);
            col.set_alignment(1.0);
        }
        if number == 5 {
            cell.set_weight(600);
        }
        col.set_expand(expand);
        gtk::prelude::TreeViewColumnExt::pack_start(&col, &cell, true);
        gtk::prelude::TreeViewColumnExt::add_attribute(&col, &cell, "text", number);
        tree.append_column(&col);
    }
    let files = gtk::Stack::new();
    let placeholder = styled(gtk::Box::new(Vertical, 10), "drop");
    placeholder.set_valign(gtk::Align::Fill);
    let empty_text = gtk::Label::new(Some(
        "拖入文件或文件夹\n\n也可按 Ctrl+V 粘贴文件、图片或文字",
    ));
    empty_text.set_justify(gtk::Justification::Center);
    placeholder.pack_start(&empty_text, true, true, 0);
    files.add_named(&placeholder, "empty");
    files.add_named(&scroll(&tree), "list");
    input.pack_start(&files, true, true, 0);
    let edits = gtk::Box::new(Horizontal, 8);
    let select = button("全选");
    let remove = button("移除已选");
    edits.add(&select);
    edits.pack_end(&remove, false, false, 0);
    input.add(&edits);

    let destinations = styled(gtk::Box::new(Vertical, 12), "panel");
    destinations.set_width_request(274);
    columns.pack_start(&destinations, false, false, 0);
    let peer_title = gtk::Box::new(Horizontal, 6);
    peer_title.add(&styled(label("目标 IP"), "title-text"));
    let scheme = styled(label(protocol(cfg.https)), "muted");
    peer_title.pack_end(&scheme, false, false, 0);
    destinations.add(&peer_title);
    let address = gtk::Entry::new();
    address.set_placeholder_text(Some("192.168.1.20 或 IP:端口"));
    destinations.add(&address);
    destinations.add(&styled(
        label(&format!("未填端口时使用 {}", cfg.port)),
        "muted",
    ));
    destinations.add(&gtk::Separator::new(Horizontal));
    let found = gtk::Box::new(Horizontal, 8);
    found.add(&styled(label("附近设备"), "title-text"));
    let refresh = button("刷新");
    found.pack_end(&refresh, false, false, 0);
    destinations.add(&found);
    let peers = gtk::Box::new(Vertical, 8);
    let empty = styled(label("未发现设备，可直接输入 IP"), "muted");
    destinations.add(&empty);
    destinations.pack_start(&scroll(&peers), true, true, 0);

    let bar = gtk::Box::new(Horizontal, 12);
    let note = styled(line("请确认目标 IP，短文本预览会随请求发出"), "muted");
    bar.pack_start(&note, true, true, 0);
    let cancel = button("取消传输");
    let send = styled(button("发送已选"), "primary");
    send.set_width_request(142);
    bar.add(&cancel);
    bar.add(&send);
    sending.add(&bar);

    let receiving = styled(gtk::Box::new(Vertical, 12), "panel");
    pages.add_titled(&receiving, "receive", "   接收   ");
    let top = gtk::Box::new(Horizontal, 12);
    let service = styled(line("接收已关闭"), "title-text");
    let listen = styled(button("开启接收"), "primary");
    top.pack_start(&service, true, true, 0);
    top.add(&listen);
    receiving.add(&top);
    let dir = line("");
    status(
        &dir,
        &format!(
            "{}  ·  端口 {}  ·  保存至 {}",
            protocol(cfg.https),
            cfg.port,
            cfg.dir.display()
        ),
    );
    dir.set_selectable(true);
    receiving.add(&styled(dir, "muted"));
    let request = styled(gtk::Box::new(Vertical, 8), "waiting");
    let origin = styled(line(""), "notice");
    request.add(&origin);
    let preview = text_area(false);
    let details = scroll(&preview);
    details.set_min_content_height(90);
    request.pack_start(&details, true, true, 0);
    let answer = gtk::Box::new(Horizontal, 8);
    let reject = button("拒绝");
    let accept = styled(button("接收"), "primary");
    let copy = button("接收并复制");
    answer.pack_end(&accept, false, false, 0);
    answer.pack_end(&copy, false, false, 0);
    answer.pack_end(&reject, false, false, 0);
    request.add(&answer);
    receiving.pack_start(&request, true, true, 0);
    receiving.add(&gtk::Separator::new(Horizontal));
    receiving.add(&styled(label("接收记录"), "title-text"));
    let activity = styled(
        line("开启后，每次请求都需要你确认。关闭窗口会停止接收。"),
        "muted",
    );
    receiving.add(&activity);
    let history = text_area(false);
    receiving.pack_start(&scroll(&history), true, true, 0);

    let ui = Rc::new(Panel {
        window,
        cfg,
        pages,
        addresses,
        outgoing,
        input,
        files,
        model,
        summary,
        select,
        remove,
        batch: RefCell::default(),
        adding: Cell::new(false),
        destinations,
        address,
        peers,
        empty,
        discovered: RefCell::default(),
        chosen: RefCell::default(),
        scheme,
        send,
        cancel,
        job: RefCell::default(),
        note,
        incoming: RefCell::default(),
        listen,
        service,
        request,
        origin,
        preview: text_buffer(&preview),
        offer: RefCell::default(),
        copy,
        activity,
        history: text_buffer(&history),
        history_lengths: RefCell::default(),
        active_files: RefCell::default(),
    });
    add.connect_clicked(glib::clone!(@weak ui => move |_| ui.choose(false)));
    folder.connect_clicked(glib::clone!(@weak ui => move |_| ui.choose(true)));
    paste.connect_clicked(glib::clone!(@weak ui => move |_| ui.paste()));
    compose.connect_clicked(glib::clone!(@weak ui => move |_| ui.compose()));
    ui.window.connect_key_press_event(glib::clone!(@weak ui => @default-return glib::Propagation::Proceed, move |_, key| {
        if key.state().contains(gdk::ModifierType::CONTROL_MASK)
            && key.keyval() == gdk::keys::constants::v
            && !ui.address.has_focus() && ui.pages.visible_child_name().as_deref() == Some("send")
        {
            ui.paste();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }));
    ui.input.drag_dest_set(
        gtk::DestDefaults::ALL,
        &[gtk::TargetEntry::new(
            "text/uri-list",
            gtk::TargetFlags::empty(),
            0,
        )],
        gdk::DragAction::COPY,
    );
    ui.input
        .connect_drag_data_received(glib::clone!(@weak ui => move |_, _, _, _, data, _, _| {
            let result = file_input(&data.uris());
            ui.append(move || result);
        }));
    toggle.connect_toggled(glib::clone!(@weak ui => move |_, path| {
        let Some(&index) = path.indices().first() else { return };
        let mut batch = ui.batch.borrow_mut();
        let Some(item) = Arc::make_mut(&mut batch).items.get_mut(index as usize) else {return};
        item.checked = !item.checked;
        if let Some(iter) = ui.model.iter(&path) {
            ui.model.set(&iter, &[(0, &item.checked)]);
        }
        drop(batch);
        ui.controls();
    }));
    ui.select
        .connect_clicked(glib::clone!(@weak ui => move |_| {
            let mut batch = ui.batch.borrow_mut();
            let checked = batch.items.iter().any(|i| !i.checked);
            for i in &mut Arc::make_mut(&mut batch).items { i.checked = checked; }
            drop(batch);
            ui.rebuild();
        }));
    ui.remove
        .connect_clicked(glib::clone!(@weak ui => move |_| {
            Arc::make_mut(&mut ui.batch.borrow_mut()).remove(None);
            ui.rebuild();
        }));
    ui.address
        .connect_changed(glib::clone!(@weak ui => move |_| {
            ui.chosen.take();
            ui.scheme.set_text(protocol(ui.cfg.https));
            ui.controls();
        }));
    refresh.connect_clicked(glib::clone!(@weak ui => move |_| {
        ui.discovered.borrow_mut().clear();
        for child in ui.peers.children() { ui.peers.remove(&child); }
        ui.empty.set_text("正在查找附近的设备…");
        ui.empty.show();
        ui.outgoing.refresh();
        glib::timeout_add_local_once(Duration::from_secs(4), glib::clone!(@weak ui => move || {
            ui.empty.set_text("未发现设备，可直接输入 IP");
        }));
    }));
    ui.send
        .connect_clicked(glib::clone!(@weak ui => move |_| ui.start()));
    ui.cancel
        .connect_clicked(glib::clone!(@weak ui => move |_| {
            if let Some(job) = ui.job.borrow().as_ref() {
                job.cancel();
                status(&ui.note, "正在取消…");
                ui.cancel.set_sensitive(false);
            }
        }));
    ui.listen
        .connect_clicked(glib::clone!(@weak ui => move |_| ui.switch_service()));
    accept.connect_clicked(glib::clone!(@weak ui => move |_| ui.answer(Decision::Accept)));
    reject.connect_clicked(glib::clone!(@weak ui => move |_| ui.answer(Decision::Reject)));
    ui.copy
        .connect_clicked(glib::clone!(@weak ui => move |_| ui.answer(Decision::Copy)));

    ACTIVE.replace(Rc::downgrade(&ui));
    ui.window.show_all();
    ui.request.hide();
    ui.controls();
    // 定时器持有面板，信号回调只保留弱引用。销毁窗口时立即释放定时器及两个服务。
    let window = ui.window.clone();
    let keep_alive = ui.clone();
    let source = Cell::new(Some(glib::timeout_add_local(
        Duration::from_millis(80),
        move || {
            keep_alive.poll();
            glib::ControlFlow::Continue
        },
    )));
    window.connect_destroy(move |_| {
        if let Some(id) = source.take() {
            id.remove();
        }
    });
    Some(ui)
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel();
        }
        if let Some(mut worker) = self.incoming.take() {
            worker.retire();
        }
        self.outgoing.retire();
    }
}

impl Panel {
    fn locked(&self) -> bool {
        self.adding.get() || self.job.borrow().is_some()
    }

    fn controls(&self) {
        let batch = self.batch.borrow();
        let (n, size) = batch.selection();
        let all = batch.items.len();
        self.summary
            .set_text(&format!("已选 {n} / {all} 项  ·  {}", files::size(size)));
        self.files
            .set_visible_child_name(if all == 0 { "empty" } else { "list" });
        self.select.set_label(if n == all && all > 0 {
            "取消全选"
        } else {
            "全选"
        });
        self.select.set_sensitive(all > 0);
        self.remove.set_sensitive(n > 0);
        self.input.set_sensitive(!self.locked());
        self.destinations.set_sensitive(!self.locked());
        self.cancel.set_visible(self.job.borrow().is_some());
        self.cancel.set_sensitive(true);
        self.send
            .set_sensitive(!self.locked() && n > 0 && !self.address.text().trim().is_empty());
    }

    fn rebuild(&self) {
        self.model.clear();
        for item in &self.batch.borrow().items {
            let size = files::size(item.meta.size);
            let tip =
                glib::markup_escape_text(&format!("{}\n{}", item.meta.file_name, item.detail));
            self.model.insert_with_values(
                None,
                &[
                    (0, &item.checked),
                    (1, &item.meta.file_name),
                    (2, &size),
                    (3, &item.detail),
                    (4, &tip),
                    (5, &item.category()),
                ],
            );
        }
        self.controls();
    }

    fn choose(self: &Rc<Self>, folder: bool) {
        let (title, action) = if folder {
            ("选择文件夹", gtk::FileChooserAction::SelectFolder)
        } else {
            ("选择文件", gtk::FileChooserAction::Open)
        };
        let picker = gtk::FileChooserNative::new(
            Some(title),
            Some(&self.window),
            action,
            Some("添加"),
            Some("取消"),
        );
        picker.set_select_multiple(true);
        picker.set_local_only(true);
        if picker.run() == gtk::ResponseType::Accept {
            let files = picker.filenames();
            self.append(move || Ok(Input::Files(files)));
        }
    }

    fn compose(&self) {
        let dialog = gtk::Dialog::with_buttons(
            Some("输入文字"),
            Some(&self.window),
            gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT,
            &[
                ("取消", gtk::ResponseType::Cancel),
                ("添加", gtk::ResponseType::Accept),
            ],
        );
        dialog.set_default_size(460, 260);
        let view = text_area(true);
        let area = dialog.content_area();
        area.set_border_width(14);
        area.pack_start(&scroll(&view), true, true, 0);
        dialog.show_all();
        if dialog.run() == gtk::ResponseType::Accept {
            let buffer = text_buffer(&view);
            let (start, end) = buffer.bounds();
            let text = buffer
                .text(&start, &end, false)
                .unwrap_or_default()
                .to_string();
            self.append(move || Ok(Input::Text(text)));
        }
        dialog.close();
    }

    fn append_image(&self, pixbuf: &gdk_pixbuf::Pixbuf) {
        let (width, height, stride, alpha) = (
            pixbuf.width(),
            pixbuf.height(),
            pixbuf.rowstride(),
            pixbuf.has_alpha(),
        );
        let bytes = pixbuf.read_pixel_bytes();
        self.append(move || {
            let pixbuf = gdk_pixbuf::Pixbuf::from_bytes(
                &bytes,
                gdk_pixbuf::Colorspace::Rgb,
                alpha,
                8,
                width,
                height,
                stride,
            );
            pixbuf
                .save_to_bufferv("png", &[])
                .map(Input::Png)
                .map_err(|e| e.to_string())
        });
    }

    fn paste(self: &Rc<Self>) {
        if self.locked() {
            return;
        }
        clipboard().request_contents(&gdk::Atom::intern("TARGETS"), glib::clone!(@weak self as ui => move |clip, targets| {
            if crate::clipboard_history::excluded(targets) {
                status(&ui.note, "已跳过标记为密码的剪贴板内容");
            } else if targets.targets_include_uri() {
                clip.request_uris(glib::clone!(@weak ui => move |_,uris| {
                    let result = file_input(&uris);
                    ui.append(move || result);
                }));
            } else if targets.targets_include_image(false) {
                clip.request_image(glib::clone!(@weak ui => move |_,picture| {
                    if let Some(pixbuf) = picture {
                        ui.append_image(pixbuf);
                    } else {
                        status(&ui.note, "无法读取剪贴板图片");
                    }
                }));
            } else if targets.targets_include_text() {
                clip.request_text(glib::clone!(@weak ui => move |_, text| {
                    let value = text.map(|s| Input::Text(s.to_string())).ok_or_else(|| "剪贴板没有可发送的内容".into());
                    ui.append(move || value);
                }));
            } else {
                status(&ui.note, "剪贴板没有可发送的内容");
            }
        }));
    }

    fn append(&self, read: impl FnOnce() -> Result<Input, String> + Send + 'static) {
        if self.locked() {
            return;
        }
        self.adding.set(true);
        self.controls();
        status(&self.note, "正在读取内容…");
        let mut batch = self.batch.borrow().clone();
        let stop = self.outgoing.stop.clone();
        let tx = self.outgoing.tx.clone();
        self.outgoing.handle.spawn_blocking(move || {
            if stop.is_cancelled() {
                return;
            }
            let result = read()
                .and_then(|input| Arc::make_mut(&mut batch).append_until(input, &stop))
                .map(|_| Arc::unwrap_or_clone(batch));
            let _ = tx.send(Event::Added(result));
        });
    }

    fn discover(self: &Rc<Self>, peer: Target) {
        let addr = peer.addr;
        let mut peers = self.discovered.borrow_mut();
        if let Some(previous) = peers.get(&addr) {
            if previous.https && !peer.https {
                return;
            }
            if previous.pin == peer.pin && previous.https == peer.https {
                return;
            }
        } else if peers.len() >= 256 {
            return;
        }
        // 刷新清空的是设备列表，已选设备仍持有原指纹，不能静默换成新设备。
        let changed = self
            .chosen
            .borrow()
            .as_ref()
            .is_some_and(|t| t.addr == addr && (t.pin != peer.pin || t.https != peer.https));
        if changed {
            self.address.set_text("");
            status(&self.note, "设备证书已变更，请核实后重新选择");
        }
        peers.insert(addr, peer);
        self.empty.hide();
        for child in self.peers.children() {
            self.peers.remove(&child);
        }
        for target in peers.values() {
            let target = target.clone();
            let peer = button(&format!("{}   ·   {}", target.addr, protocol(target.https)));
            peer.connect_clicked(glib::clone!(@weak self as ui => move |_| {
                ui.address.set_text(&target.addr.to_string());
                ui.scheme.set_text(protocol(target.https));
                ui.chosen.replace(Some(target.clone()));
            }));
            self.peers.add(&peer);
        }
        self.peers.show_all();
    }

    fn start(&self) {
        if self.locked() {
            return;
        }
        let Some(batch) = self.batch.borrow().selected_batch() else {
            return;
        };
        let target = match self.chosen.borrow().clone().map(Ok).unwrap_or_else(|| {
            super::parse_target(self.address.text().trim(), self.cfg.port, self.cfg.https)
        }) {
            Ok(target) => target,
            Err(error) => return status(&self.note, &error),
        };
        status(&self.note, &format!("正在连接 {}", target.addr));
        let token = self.outgoing.start_transfer(target, batch);
        self.job.replace(Some(token));
        self.controls();
    }

    fn switch_service(&self) {
        if self.incoming.borrow().is_some() {
            self.stop_service("接收已关闭");
            return;
        }
        match Worker::start(self.cfg.clone(), true, net::ips()) {
            Ok(worker) => {
                self.incoming.replace(Some(worker));
                self.listen.set_label("停止接收");
                status(&self.service, "正在开启接收…");
                status(&self.activity, "等待对方发送请求");
            }
            Err(error) => status(&self.service, &error),
        }
    }

    fn stop_service(&self, message: &str) {
        if let Some(mut worker) = self.incoming.take() {
            worker.retire();
        }
        self.clear_request();
        self.active_files.borrow_mut().clear();
        self.listen.set_label("开启接收");
        status(&self.service, message);
        status(&self.activity, "关闭接收后，已保存的文件会保留");
    }

    fn clear_request(&self) {
        self.offer.take();
        self.request.hide();
        self.preview.set_text("");
        self.window.set_urgency_hint(false);
    }

    fn answer(&self, decision: Decision) {
        let Some(offer) = self.offer.take() else {
            return;
        };
        self.clear_request();
        let reply = if decision == Decision::Reject {
            "已拒绝请求"
        } else {
            "已同意，等待对方发送…"
        };
        status(
            &self.activity,
            if offer.answer.send(decision).is_ok() {
                reply
            } else {
                "请求已失效"
            },
        );
    }

    fn record(&self, message: &str) {
        let entry = format!("{message}\n");
        self.history.insert(&mut self.history.start_iter(), &entry);
        // 按完整记录淘汰，不能截断只在内存中保存的多行消息。
        let mut lengths = self.history_lengths.borrow_mut();
        lengths.push_front(entry.chars().count() as i32);
        while lengths.len() > 256 || self.history.char_count() > 512 * 1024 {
            let Some(chars) = lengths.pop_back() else {
                break;
            };
            let mut tail = self
                .history
                .iter_at_offset(self.history.char_count() - chars);
            self.history.delete(&mut tail, &mut self.history.end_iter());
        }
    }

    fn poll(self: &Rc<Self>) {
        // 限制每轮处理的数量，批量传输时仍让 GTK 响应键盘和鼠标。
        for event in self.outgoing.events.try_iter().take(96) {
            self.handle(event, false);
        }
        for _ in 0..96 {
            let event = self
                .incoming
                .borrow()
                .as_ref()
                .and_then(|w| w.events.try_recv().ok());
            let Some(event) = event else { break };
            self.handle(event, true);
        }
    }

    fn handle(self: &Rc<Self>, event: Event, receiving: bool) {
        match event {
            Event::Ready(port) => {
                if receiving {
                    status(&self.service, &format!("正在接收  ·  本机端口 {port}"));
                }
            }
            Event::Interfaces(ips) => {
                let previous = self.addresses.active_id();
                self.addresses.remove_all();
                if ips.is_empty() {
                    self.addresses.append_text("无局域网 IPv4");
                }
                for ip in ips {
                    let addr = format!("{}:{}", ip, self.cfg.port);
                    self.addresses.append(Some(&addr), &addr);
                }
                if previous.is_none() || !self.addresses.set_active_id(previous.as_deref()) {
                    self.addresses.set_active(Some(0));
                }
            }
            Event::Warning(error) => {
                if receiving {
                    status(&self.activity, &error);
                } else if !self.locked() {
                    status(&self.note, &error);
                }
            }
            Event::Failed(error) => {
                if receiving {
                    self.stop_service(&error);
                } else {
                    self.send.set_sensitive(false);
                    self.input.set_sensitive(false);
                    self.destinations.set_sensitive(false);
                    status(&self.note, &error);
                }
            }
            Event::Found(peer) => self.discover(peer),
            Event::Verified(peer) => {
                self.chosen.replace(Some(peer));
            }
            Event::Added(result) => {
                self.adding.set(false);
                match result {
                    Ok(batch) => {
                        self.batch.replace(Arc::new(batch));
                        self.rebuild();
                        status(&self.note, "请确认目标 IP，短文本预览会随请求发出");
                    }
                    Err(error) => {
                        status(&self.note, &error);
                        self.controls();
                    }
                }
            }
            Event::Sending(addr, progress) => {
                if !self
                    .job
                    .borrow()
                    .as_ref()
                    .is_some_and(|token| token.is_cancelled())
                {
                    status(&self.note, &format!("{addr}  ·  {progress}"));
                }
            }
            Event::Sent(addr, result) => {
                self.job.take();
                self.controls();
                let message = result.unwrap_or_else(|e| e);
                status(&self.note, &format!("{addr}  ·  {message}"));
            }
            Event::Offer(offer) => {
                self.active_files.borrow_mut().clear();
                status(
                    &self.origin,
                    &format!(
                        "{} 请求发送 {} 项  ·  {}",
                        offer.ip,
                        offer.files.len(),
                        files::size(offer.total)
                    ),
                );
                let mut preview = offer.files.join("\n");
                if let Some(text) = &offer.text {
                    preview.push_str("\n\n");
                    preview.push_str(text);
                }
                self.preview.set_text(&preview);
                self.copy.set_visible(offer.text.is_some());
                self.offer.replace(Some(offer));
                self.request.show();
                self.pages.set_visible_child_name("receive");
                self.window.set_urgency_hint(true);
                status(&self.activity, "请核实来源和内容后再接收");
            }
            Event::Dismiss(id) => {
                if self.offer.borrow().as_ref().is_some_and(|o| o.id == id) {
                    self.clear_request();
                    status(&self.activity, "请求已撤回或超时");
                }
            }
            Event::Progress(key, ip, message) => {
                let mut active = self.active_files.borrow_mut();
                if !key.contains('/') {
                    active.clear();
                } else if message.starts_with("接收失败") {
                    active.remove(&key);
                } else {
                    active.insert(key);
                }
                status(&self.activity, &format!("{ip}  ·  {message}"));
            }
            Event::Received(key, ip, path) => {
                let mut active = self.active_files.borrow_mut();
                active.remove(&key);
                if active.is_empty() {
                    status(&self.activity, &format!("已保存至 {}", path.display()));
                } else {
                    status(
                        &self.activity,
                        &format!("还有 {} 个文件正在接收", active.len()),
                    );
                }
                self.record(&format!("{ip}  ·  {}", path.display()));
            }
            Event::Message(ip, text, copy, path) => {
                if copy {
                    clipboard().set_text(&text);
                }
                status(
                    &self.activity,
                    if copy {
                        "已接收并复制到剪贴板"
                    } else {
                        "已收到文字，可在记录中选中复制"
                    },
                );
                self.record(&format!("{ip}  ·  {text}"));
                if let Some(path) = path {
                    self.record(&path.display().to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, time::Instant};

    fn wait_until(ready: impl Fn() -> bool) {
        let start = Instant::now();
        while !ready() {
            gtk::glib::MainContext::default().iteration(false);
            assert!(start.elapsed() < Duration::from_secs(8), "GTK 事件等待超时");
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    #[test]
    #[ignore = "需要 GTK 显示服务，可在独立 Broadway 会话运行"]
    fn desktop_send_receive_and_shutdown() {
        gtk::init().unwrap();
        let app = gtk::Application::new(None, gio::ApplicationFlags::NON_UNIQUE);
        app.register(gio::Cancellable::NONE).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let cfg = Settings {
            port,
            https: true,
            auto: false,
            dir: std::env::current_exe()
                .unwrap()
                .parent()
                .unwrap()
                .to_owned(),
        };
        let ui = build_panel(&app, cfg.clone()).unwrap();
        wait_until(|| ui.window.is_mapped() && ui.addresses.active().is_some());
        open(&app, cfg);
        assert_eq!(app.windows().len(), 1);
        ui.listen.emit_clicked();
        wait_until(|| ui.service.text().contains("正在接收"));
        ui.address.set_text("127.0.0.1");
        let message = "一\n".repeat(1001) + "尾行";
        ui.append(move || Ok(Input::Text(message)));
        wait_until(|| ui.send.is_sensitive());
        assert_eq!(ui.batch.borrow().selection().0, 1);
        ui.select.emit_clicked();
        assert!(!ui.send.is_sensitive());
        ui.select.emit_clicked();
        ui.send.emit_clicked();
        wait_until(|| ui.offer.borrow().is_some());
        assert!(ui.request.is_visible());
        ui.answer(Decision::Reject);
        wait_until(|| ui.job.borrow().is_none());
        assert!(ui.note.text().contains("拒绝"));
        assert_eq!(ui.history.char_count(), 0);
        ui.send.emit_clicked();
        wait_until(|| ui.offer.borrow().is_some());
        ui.answer(Decision::Accept);
        wait_until(|| ui.job.borrow().is_none() && ui.history.char_count() > 0);
        let (begin, end) = ui.history.bounds();
        assert!(
            ui.history
                .text(&begin, &end, false)
                .unwrap()
                .contains("尾行")
        );
        assert_eq!(ui.preview.char_count(), 0);
        ui.remove.emit_clicked();
        assert!(ui.batch.borrow().items.is_empty());
        // 其他工具送来的文字、图片和文件应依次追加到同一面板。
        crate::lan_transfer::text(&app, "新消息");
        wait_until(|| ui.batch.borrow().items.len() == 1);
        let img = gdk_pixbuf::Pixbuf::new(gdk_pixbuf::Colorspace::Rgb, false, 8, 32, 16).unwrap();
        img.fill(0x1933ffff);
        crate::lan_transfer::image(&app, &img);
        wait_until(|| ui.batch.borrow().items.len() == 2);
        crate::lan_transfer::files(
            &app,
            vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")],
        );
        wait_until(|| ui.batch.borrow().items.len() == 3);
        assert_eq!(
            ui.batch
                .borrow()
                .items
                .iter()
                .map(|i| i.category())
                .collect::<Vec<_>>(),
            ["文字", "图片", "文件"]
        );
        assert_eq!(app.windows().len(), 1);
        ui.remove.emit_clicked();
        assert!(ui.batch.borrow().items.is_empty());
        ui.listen.emit_clicked();
        assert!(ui.incoming.borrow().is_none());
        ui.window.close();
        wait_until(|| app.windows().is_empty());
        drop(ui);
        net::finish_shutdown();
        TcpListener::bind(("127.0.0.1", port)).unwrap();
    }
}
