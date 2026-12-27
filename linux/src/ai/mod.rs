//! 入口只填充对照窗口。只有「发送」和设置里的「刷新模型」会发起网络请求。
mod client;
mod sensitive;
mod settings;

use crate::app;
use client::{Client, Pixels};
use gtk::{
    Orientation::{Horizontal, Vertical},
    gdk,
    gdk_pixbuf::Pixbuf,
    glib,
    prelude::*,
};
pub(crate) use sensitive::sensitive_text;
use settings::Session;
use std::{cell::RefCell, rc::Rc};
use tokio_util::sync::CancellationToken;

thread_local! {
    static PANEL:RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
    static SESSION:RefCell<Session> = RefCell::new(Session::load());
}

fn background<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
    done: impl FnOnce(Result<T, String>) + 'static,
) {
    let (send, recv) = tokio::sync::oneshot::channel();
    let _ = std::thread::Builder::new()
        .name("ai".into())
        .spawn(move || {
            let _ = send.send(run());
        });
    glib::MainContext::default().spawn_local(async move {
        done(
            recv.await
                .unwrap_or_else(|_| Err("AI 工作线程未完成，请重试".into())),
        );
    });
}

#[derive(Clone, Copy)]
enum Action {
    Translate,
    Extract,
    Organize,
}

pub(crate) fn settings(app: &gtk::Application) {
    settings::show(app);
}

pub(crate) fn translate(app: &gtk::Application, text: &str) {
    fill(app, Action::Translate, text, None);
}

pub(crate) fn image(app: &gtk::Application, image: &Pixbuf) {
    fill(app, Action::Extract, "", Some(image));
}

pub(crate) fn organize(app: &gtk::Application, text: &str) {
    fill(app, Action::Organize, text, None);
}

pub(crate) fn organize_image(app: &gtk::Application, text: &str, image: &Pixbuf) {
    fill(app, Action::Organize, text, Some(image));
}

fn fill(app: &gtk::Application, action: Action, text: &str, image: Option<&Pixbuf>) {
    if !app::enabled("ai") {
        return;
    }
    open(app);
    if let Some(p) = PANEL.with_borrow(Clone::clone) {
        p.stop();
        p.collapse.set_active(false);
        p.source.set_text(text);
        p.action.set_active(Some(action as u32));
        p.output.set_text("");
        p.refresh();
        p.set_image(image);
    }
}

struct Panel {
    action: gtk::ComboBoxText,
    target: gtk::ComboBoxText,
    service: gtk::Label,
    source: gtk::TextBuffer,
    source_area: gtk::ScrolledWindow,
    output: gtk::TextBuffer,
    picture: RefCell<Option<Pixbuf>>,
    preview: gtk::Image,
    viewport: gtk::ScrolledWindow,
    remove: gtk::Button,
    zoom: gtk::ToggleButton,
    collapse: gtk::ToggleButton,
    copy: gtk::Button,
    draft: gtk::Button,
    send: gtk::Button,
    inputs: gtk::Box,
    status: gtk::Label,
    job: RefCell<Option<CancellationToken>>,
}

fn text(buffer: &gtk::TextBuffer) -> String {
    let (start, end) = buffer.bounds();
    buffer
        .text(&start, &end, false)
        .unwrap_or_default()
        .to_string()
}

fn editor(editable: bool) -> (gtk::ScrolledWindow, gtk::TextBuffer) {
    let view = gtk::TextView::new();
    view.set_editable(editable);
    view.set_wrap_mode(gtk::WrapMode::WordChar);
    view.set_pixels_below_lines(4);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.add(&view);
    (scroll, view.buffer().expect("GTK TextView 自带缓冲区"))
}

fn panel(body: &gtk::Box, caption: &str) -> (gtk::Box, gtk::Box) {
    let panel = gtk::Box::new(Vertical, 10);
    panel.style_context().add_class("panel");
    let header = gtk::Box::new(Horizontal, 6);
    let title = gtk::Label::new(Some(caption));
    title.style_context().add_class("title-text");
    title.set_xalign(0.);
    header.pack_start(&title, true, true, 0);
    panel.pack_start(&header, false, false, 0);
    body.pack_start(&panel, true, true, 0);
    (panel, header)
}

pub(crate) fn open(app: &gtk::Application) {
    if !app::enabled("ai") {
        return;
    }
    let Some((window, body)) = app::tool_window(app, "ai", "AI 助手", 880, 538) else {
        return;
    };
    let bar = gtk::Box::new(Horizontal, 10);
    let action = gtk::ComboBoxText::new();
    for name in ["翻译", "提取图片文字", "整理待办"] {
        action.append_text(name);
    }
    action.set_active(Some(0));
    let target = settings::language("auto");
    target.set_tooltip_text(Some(
        "智能互译将中文译成英语，其他语言译成简体中文。切换后点击发送才会重新翻译。",
    ));
    bar.add(&action);
    bar.add(&target);
    let service = gtk::Label::new(None);
    service.set_ellipsize(gtk::pango::EllipsizeMode::End);
    service.set_xalign(1.);
    service.style_context().add_class("muted");
    bar.pack_start(&service, true, true, 0);
    let config = gtk::Button::with_label("AI 设置");
    config.connect_clicked(glib::clone!(@weak app =>move |_|settings(&app)));
    bar.add(&config);
    let send = gtk::Button::with_label("发送");
    send.style_context().add_class("primary");
    bar.add(&send);
    body.pack_start(&bar, false, false, 0);

    let columns = gtk::Box::new(Horizontal, 12);
    columns.set_homogeneous(true);
    let (inputs, inbar) = panel(&columns, "原文");
    let paste = gtk::Button::with_label("粘贴图片");
    let zoom = gtk::ToggleButton::with_label("原尺寸");
    let remove = gtk::Button::with_label("移除图片");
    inbar.add(&paste);
    inbar.add(&zoom);
    inbar.add(&remove);
    let preview = gtk::Image::new();
    let viewport = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    viewport.add(&preview);
    inputs.pack_start(&viewport, true, true, 0);
    let (source_area, source) = editor(true);
    inputs.pack_start(&source_area, true, true, 0);
    let (out, outbar) = panel(&columns, "结果");
    let draft = gtk::Button::with_label("转为待办");
    let copy = gtk::Button::with_label("复制结果");
    draft.set_sensitive(false);
    copy.set_sensitive(false);
    outbar.add(&draft);
    outbar.add(&copy);
    let (result_area, output) = editor(false);
    out.pack_start(&result_area, true, true, 0);
    body.pack_start(&columns, true, true, 0);
    let footer = gtk::Box::new(Horizontal, 10);
    let status = gtk::Label::new(None);
    status.set_xalign(0.);
    status.set_line_wrap(true);
    status.style_context().add_class("muted");
    footer.pack_start(&status, true, true, 0);
    let collapse = gtk::ToggleButton::with_label("收起对照");
    footer.add(&collapse);
    body.pack_end(&footer, false, false, 0);

    let ui = Rc::new(Panel {
        action,
        target,
        service,
        source,
        source_area,
        output,
        picture: RefCell::new(None),
        preview,
        viewport,
        remove,
        zoom,
        collapse,
        copy,
        draft,
        send,
        inputs,
        status,
        job: RefCell::new(None),
    });
    ui.collapse
        .connect_toggled(glib::clone!(@weak ui =>move |toggle|{
            ui.inputs.set_visible(!toggle.is_active());
            toggle.set_label(if toggle.is_active(){"展开对照"}else{"收起对照"});
        }));
    ui.zoom
        .connect_toggled(glib::clone!(@weak ui =>move |_|ui.draw()));
    ui.remove
        .connect_clicked(glib::clone!(@weak ui =>move |_|ui.set_image(None)));
    ui.action.connect_changed(glib::clone!(@weak ui =>move |_|{
        ui.collapse.set_active(false);
        ui.controls();
    }));
    paste.connect_clicked(glib::clone!(@weak ui =>move |_|{
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).request_image(glib::clone!(@weak ui =>move |_,img|{
            if ui.job.borrow().is_some() {return;}
            if let Some(img)=img {ui.set_image(Some(img));}
            else {ui.status.set_text("剪贴板没有图片");}
        }));
    }));
    ui.output
        .connect_changed(glib::clone!(@weak ui =>move |buffer|{
            ui.copy.set_sensitive(buffer.char_count()>0);
            ui.draft.set_sensitive(buffer.char_count()>0 && app::enabled("todo"));
        }));
    ui.copy.connect_clicked(glib::clone!(@weak ui =>move |_|{
        gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text(&ui.output));
        ui.status.set_text("已复制结果");
    }));
    ui.draft
        .connect_clicked(glib::clone!(@weak app,@weak ui =>move |_|{
            if app::enabled("todo"){crate::todo::draft(&app,&text(&ui.output));}
            else {ui.status.set_text("请先启用待办管理");}
        }));
    ui.send
        .connect_clicked(glib::clone!(@weak ui =>move |_|ui.submit()));
    window.connect_key_press_event(glib::clone!(@weak ui => @default-return glib::Propagation::Proceed,move |window,event|{
        if event.keyval()==gdk::keys::constants::Escape {
            window.close();
            return glib::Propagation::Stop;
        }
        if event.state().contains(gdk::ModifierType::CONTROL_MASK)
            && event.keyval()==gdk::keys::constants::c && ui.copy.is_sensitive()
            && ui.source.selection_bounds().is_none() && ui.output.selection_bounds().is_none() {
            ui.copy.emit_clicked();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }));
    window.connect_destroy(move |_| {
        if let Some(ui) = PANEL.take()
            && let Some(job) = ui.job.take()
        {
            job.cancel();
        }
    });
    PANEL.replace(Some(ui.clone()));
    window.show_all();
    ui.refresh();
    ui.controls();
}

impl Panel {
    fn refresh(&self) {
        self.stop();
        SESSION.with_borrow(|s| {
            let provider = s.cfg.provider;
            let model = &s.cfg.models[provider as usize];
            let hint = if s.keys[provider as usize].is_empty() {
                "  ·  未设置密钥"
            } else {
                ""
            };
            self.service
                .set_text(&format!("{}  ·  {model}{hint}", provider.name()));
            if !self.target.set_active_id(Some(&s.cfg.language)) {
                self.target.set_active(Some(0));
            }
        });
        self.status
            .set_text("点击发送才会把左侧内容交给所选服务商，可能产生费用。");
    }

    fn set_image(&self, image: Option<&Pixbuf>) {
        self.picture.replace(image.cloned());
        self.zoom.set_active(false);
        self.draw();
        self.controls();
    }

    fn draw(&self) {
        let picture = self.picture.borrow();
        let Some(img) = picture.as_ref() else {
            self.preview.clear();
            return;
        };
        let scale = (355. / img.width() as f64).min(290. / img.height() as f64);
        if self.zoom.is_active() || scale >= 1. {
            self.preview.set_from_pixbuf(Some(img));
        } else {
            let size = |n| ((n as f64 * scale) as i32).max(1);
            let thumb = img.scale_simple(
                size(img.width()),
                size(img.height()),
                gtk::gdk_pixbuf::InterpType::Bilinear,
            );
            self.preview.set_from_pixbuf(thumb.as_ref());
        }
    }

    fn action(&self) -> Action {
        match self.action.active() {
            Some(1) => Action::Extract,
            Some(2) => Action::Organize,
            _ => Action::Translate,
        }
    }

    fn controls(&self) {
        let busy = self.job.borrow().is_some();
        let has_image = self.picture.borrow().is_some();
        self.action.set_sensitive(!busy);
        self.inputs.set_sensitive(!busy);
        self.target
            .set_sensitive(!busy && matches!(self.action(), Action::Translate));
        self.viewport.set_visible(has_image);
        self.zoom.set_visible(has_image);
        self.remove.set_visible(has_image);
        self.source_area
            .set_visible(!has_image || matches!(self.action(), Action::Organize));
        self.send.set_label(if busy { "取消" } else { "发送" });
    }

    fn stop(&self) {
        if let Some(job) = self.job.take() {
            job.cancel();
            self.status.set_text("已取消。已发出的请求仍可能计费。");
        }
        self.controls();
    }

    fn submit(self: &Rc<Self>) {
        if self.job.borrow().is_some() {
            self.stop();
            return;
        }
        if !app::enabled("ai") {
            self.status.set_text("请先启用 AI 助手");
            return;
        }
        if self.collapse.is_active() {
            self.collapse.set_active(false);
            self.status.set_text("已经展开原文，请确认内容后再发送。");
            return;
        }
        let (provider, model, key) = SESSION.with_borrow(|s| {
            let p = s.cfg.provider;
            (
                p,
                s.cfg.models[p as usize].clone(),
                s.keys[p as usize].clone(),
            )
        });
        if !client::valid_key(&key) {
            self.status
                .set_text("请先在 AI 设置中填写所选服务商的 API Key");
            return;
        }
        let image = match self
            .picture
            .borrow()
            .as_ref()
            .map(Pixels::from_image)
            .transpose()
        {
            Ok(image) => image,
            Err(e) => {
                self.status.set_text(&e);
                return;
            }
        };
        let mut input = if image.is_none() || matches!(self.action(), Action::Organize) {
            text(&self.source)
        } else {
            String::new()
        };
        let instruction = match self.action() {
            Action::Translate => {
                settings::instruction(&self.target.active_id().unwrap_or_default())
            }
            Action::Extract => {
                if image.is_none() {
                    self.status.set_text("请先粘贴图片或从截图工具导入选区");
                    return;
                }
                "准确提取图片中可见原文，保留段落和换行，不翻译，不补写。".into()
            }
            Action::Organize => {
                let now = glib::DateTime::now_local()
                    .and_then(|d| d.format("%Y-%m-%d %H:%M"))
                    .unwrap_or_default();
                format!(
                    "本地时间为 {now}。根据资料只生成一条待办草稿。首行仅写简短标题；如有明确期限，下一行按「到期：YYYY-MM-DD HH:MM」填写本地时间；如有明确来源，下一行按「来源：姓名」填写。其余为备注。缺少的字段直接省略，不猜测。"
                )
            }
        };
        if image.is_some() && input.trim().is_empty() {
            input = "请处理这张图片。".into();
        }
        if input.trim().is_empty() {
            self.status.set_text("请先输入文字或添加图片");
            return;
        }
        if SESSION.with_borrow(|s| {
            s.keys
                .iter()
                .any(|key| !key.is_empty() && input.contains(key))
        }) {
            self.status.set_text("原文包含 API Key，请移除后再发送");
            return;
        }
        let stop = CancellationToken::new();
        let client = Client {
            provider,
            key,
            stop: stop.clone(),
        };
        self.job.replace(Some(stop.clone()));
        self.output.set_text("");
        self.controls();
        self.status
            .set_text(&format!("正在请求 {}，请稍候…", provider.name()));
        background(
            move || client.generate(&model, &instruction, input, image),
            glib::clone!(@weak self as ui =>move |result:Result<String,String>|{
                if stop.is_cancelled(){return;}
                ui.job.take();
                ui.controls();
                match result {
                    Ok(output)=>{
                        ui.output.set_text(&output);
                        ui.status.set_text("处理完成，请核对结果后再使用。");
                    }
                    Err(e)=>ui.status.set_text(&e),
                }
            }),
        );
    }
}
