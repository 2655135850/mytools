//! X11 冻结桌面、Wayland 授权画面与剪贴板图片使用同一个编辑器。
mod editor;
mod frame;
mod output;
mod portal;
mod scroll;

use editor::{Editor, Rect, Tool};
use gtk::{gdk, gdk_pixbuf::Pixbuf, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use tokio_util::sync::CancellationToken;

pub(crate) use output::{notice, ocr, pin, save};

thread_local! {
    static PENDING:RefCell<Option<CancellationToken>> = const{RefCell::new(None)};
}

pub(crate) fn cancel_pending() {
    if let Some(stop) = PENDING.with_borrow(Clone::clone) {
        stop.cancel();
    }
}

fn wayland(app: &gtk::Application) {
    if PENDING.with_borrow(Option::is_some) {
        return;
    }
    let stop = CancellationToken::new();
    PENDING.replace(Some(stop.clone()));
    let hold = app.hold();
    let app = app.clone();
    glib::MainContext::default().spawn_local(async move {
        let _hold = hold;
        let result = async {
            let bytes = portal::capture(stop.child_token()).await?;
            let stream = gtk::gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
            Pixbuf::from_stream_future(&stream)
                .await
                .map_err(|_| String::from("无法解码共享画面，请重试或选择剪贴板图片"))
        }
        .await;
        PENDING.take();
        if stop.is_cancelled() || !crate::app::enabled("screenshot") {
            return;
        }
        match result {
            Ok(image) => show(&app, image, None, false),
            Err(e) => fallback(&app, &e),
        }
    });
}

fn uses_wayland() -> bool {
    gdk::Display::default().is_some_and(|display| {
        display.backend().is_wayland()
            || (display.backend().is_x11()
                && std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland"))
    })
}

pub(crate) fn open(app: &gtk::Application) {
    if let Some(existing) = crate::app::existing(app, "screenshot") {
        existing.present();
        return;
    }
    if uses_wayland() {
        wayland(app);
    } else if let Some(display) = gdk::Display::default().filter(|_| crate::app::x11()) {
        // 等待桌面合成器移除启动菜单，关闭最后一个窗口时仍保持应用存活。
        display.flush();
        let app = app.clone();
        let hold = app.hold();
        glib::timeout_add_local_once(Duration::from_millis(180), move || {
            if crate::app::enabled("screenshot")
                && crate::app::existing(&app, "screenshot").is_none()
            {
                capture(&app, &display);
            }
            drop(hold);
        });
    } else {
        fallback(app, "当前会话无法直接读取桌面，请先将截图复制到剪贴板。");
    }
}

fn capture(app: &gtk::Application, display: &gdk::Display) {
    let screen = display.default_screen();
    if let Some(root) = screen.root_window() {
        if let Some(image) = root.pixbuf(0, 0, root.width(), root.height()) {
            let k = root.scale_factor();
            let frames = screen
                .window_stack()
                .into_iter()
                .rev()
                .filter(|w| w.is_viewable())
                .filter_map(|window| {
                    let (valid, x, y) = window.origin();
                    let right = ((x + window.width()) * k).min(image.width());
                    let bottom = ((y + window.height()) * k).min(image.height());
                    let (x, y) = ((x * k).max(0), (y * k).max(0));
                    (valid != 0 && right > x && bottom > y).then_some(Rect {
                        x,
                        y,
                        w: right - x,
                        h: bottom - y,
                    })
                })
                .collect();
            show(app, image, Some((root, frames)), false);
            return;
        }
    }
    fallback(app, "桌面读取失败，请先将截图复制到剪贴板。");
}

fn fallback(app: &gtk::Application, reason: &str) {
    let Some((window, body)) = crate::app::tool_window(app, "screenshot", "截图工具", 455, 220)
    else {
        return;
    };
    let info = gtk::Label::new(Some(reason));
    info.set_line_wrap(true);
    info.set_xalign(0.);
    body.add(&info);
    let paste = gtk::Button::with_label("编辑剪贴板图片");
    if uses_wayland() {
        let retry = gtk::Button::with_label("重新选择屏幕或窗口");
        retry.style_context().add_class("primary");
        retry.connect_clicked(glib::clone!(@weak app,@weak window=>move |_|{
            window.hide();
            window.set_widget_name("screenshot-retrying");
            window.close();
            wayland(&app);
        }));
        body.add(&retry);
    } else {
        paste.style_context().add_class("primary");
    }
    paste.connect_clicked(glib::clone!(@weak app,@weak window=>move |_| {
        let clip=gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        clip.request_contents(&gdk::Atom::intern("TARGETS"),glib::clone!(@weak app,@weak window,@weak info=>move |clip,targets|{
            if crate::clipboard_history::excluded(targets) || !targets.targets_include_image(false){
                info.set_text("剪贴板中没有可用图片。请先用系统截图工具复制一张截图。");
                return;
            }
            clip.request_image(glib::clone!(@weak app,@weak window,@weak info=>move |_,image|{
                let Some(image)=image else {
                    info.set_text("图片读取失败，请重新复制。");
                    return;
                };
                edit(&app,image);
                window.close();
            }));
        }));
    }));
    body.add(&paste);
    window.show_all();
}

pub(crate) fn edit(app: &gtk::Application, image: &Pixbuf) {
    show(app, image.clone(), None, true);
}

fn show(
    app: &gtk::Application,
    image: Pixbuf,
    desktop: Option<(gdk::Window, Vec<Rect>)>,
    imported: bool,
) {
    let window = gtk::ApplicationWindow::new(app);
    window.set_title("截图工具 · PanTools");
    window.style_context().add_class("pan-window");
    let full = desktop.is_some();
    if !imported {
        window.set_widget_name("screenshot");
    }
    let (root, frames) = match desktop {
        Some((root, frames)) => {
            window.set_decorated(false);
            window.set_keep_above(true);
            window.set_skip_taskbar_hint(true);
            window.move_(0, 0);
            window.set_default_size(root.width(), root.height());
            window.connect_realize(|w| {
                if let Some(native) = w.window() {
                    native.set_fullscreen_mode(gdk::FullscreenMode::AllMonitors);
                }
                w.fullscreen();
            });
            (Some(root), frames)
        }
        None => {
            window.set_default_size(940, 640);
            (None, vec![])
        }
    };
    let overlay = gtk::Overlay::new();
    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.add_events(
        gdk::EventMask::BUTTON_PRESS_MASK
            | gdk::EventMask::BUTTON_RELEASE_MASK
            | gdk::EventMask::POINTER_MOTION_MASK,
    );
    overlay.add(&area);
    let bar = gtk::Box::new(gtk::Orientation::Vertical, 5);
    bar.style_context().add_class("panel");
    bar.set_halign(gtk::Align::Center);
    bar.set_valign(gtk::Align::End);
    bar.set_margin_bottom(10);
    bar.set_margin_top(10);
    let hint = gtk::Label::new(None);
    bar.add(&hint);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.add(&actions);
    if full {
        overlay.add_overlay(&bar);
        window.add(&overlay);
    } else {
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.add(&overlay);
        body.add(&bar);
        window.add(&body);
    }
    let state = Rc::new(RefCell::new(Editor::new(image, imported)));
    let hover = Rc::new(Cell::new(None));
    let scale = Rc::new(Cell::new(1.0f64));
    let point = {
        let scale = scale.clone();
        move |(x, y): (f64, f64)| {
            (
                (x / scale.get()).round() as i32,
                (y / scale.get()).round() as i32,
            )
        }
    };
    area.connect_draw(glib::clone!(@strong scale,@strong state,@strong hover=>@default-return glib::Propagation::Proceed,move |area,cr| {
        let editor=state.borrow();
        let factor=(area.allocated_width() as f64/editor.full.w as f64).min(area.allocated_height() as f64/editor.full.h as f64);
        scale.set(factor);
        editor.paint(cr,factor,hover.get());
        glib::Propagation::Stop
    }));
    let update = glib::clone!(@weak hint,@weak area,@strong state=> move || {
        let e=state.borrow();
        if let Some(r)=e.selected {
            let tip=match e.tool {
                Tool::Pen=>"画笔 · 按住左键绘制",
                Tool::Box=>"矩形 · 拖动绘制、移动或调整边界",
                Tool::Select if e.clean()=>"拖动调整选区 · 右键重选 · Enter 复制 · 双击贴图",
                Tool::Select=>"Ctrl+Z 撤销 · Enter 复制 · 双击贴图",
            };
            hint.set_text(&format!("{} × {}   ·   {tip}",r.w,r.h));
        } else {
            hint.set_text(if full {"拖动框选 · 单击选窗口 · Esc 退出"}else{"拖动框选 · Esc 退出"});
        }
        area.queue_draw();
    });
    let mut keys = Vec::new();
    for name in [
        "选区",
        "画笔",
        "矩形",
        "撤销",
        "长截图",
        "本机识字",
        "AI 识字 / 翻译",
        "贴图",
        "保存",
        "复制",
        "取消",
    ] {
        if (name == "长截图" && !full) || (name.starts_with("AI") && !crate::app::enabled("ai"))
        {
            continue;
        }
        let button = gtk::Button::with_label(name);
        if name == "复制" {
            button.style_context().add_class("primary");
        }
        actions.add(&button);
        button.connect_clicked(glib::clone!(@weak app,@weak window,@weak hint,@strong state,@strong root,@strong update=>move |_| {
            if name=="取消" {window.close();return;}
            if matches!(name,"选区"|"画笔"|"矩形"|"撤销") {
                let mut e=state.borrow_mut();
                if name=="撤销"{e.undo();}
                else {
                    e.tool=match name {"画笔" if e.tool!=Tool::Pen=>Tool::Pen,"矩形" if e.tool!=Tool::Box=>Tool::Box,_=>Tool::Select};
                    if e.selected.is_none() && e.tool!=Tool::Select { e.selected=Some(e.full); }
                }
                drop(e);
                update();
                return;
            }
            let e=state.borrow();
            if name=="长截图" && !e.clean() {
                hint.set_text("请先撤销标注，拼接结束后再绘制");
                return;
            }
            let image=match e.render() {
                Ok(pic)=>pic,Err(err)=>{hint.set_text(&err);return;}
            };
            match name {
                "复制"=>gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_image(&image),
                "保存"=>match output::write(&image){
                    Ok(path)=>notice(&app,&format!("已保存至 {}",path.display())),
                    Err(err)=>{hint.set_text(&err);return;}
                },
                "贴图"=>pin(&app,&image),
                "本机识字"=>ocr(&app,&image),
                "AI 识字 / 翻译"=>crate::ai::image(&app,&image),
                "长截图"=>scroll::start(&app,root.as_ref().unwrap(),e.selected.unwrap(),image),
                _=>return,
            }
            window.close();
        }));
        keys.push((name, button));
    }
    let keys = Rc::new(keys);
    window.connect_key_press_event(glib::clone!(@strong keys => @default-return glib::Propagation::Proceed,move |_,event| {
        use gdk::keys::constants as k;
        let ctrl=event.state().contains(gdk::ModifierType::CONTROL_MASK);
        let action=match event.keyval(){
            k::Escape=>"取消", k::Return|k::KP_Enter=>"复制",
            k::c if ctrl=>"复制", k::s if ctrl=>"保存", k::z if ctrl=>"撤销",
            _=>return glib::Propagation::Proceed,
        };
        if let Some((_,button))=keys.iter().find(|(name,_)|*name==action){button.emit_clicked();}
        glib::Propagation::Stop
    }));
    area.connect_button_press_event(glib::clone!(@weak window,@weak bar,@strong state,@strong scale,@strong point,@strong update=>@default-return glib::Propagation::Proceed,move |_,ev| {
        let p=point(ev.position());
        let mut e=state.borrow_mut();
        if ev.button()==3 {
            if e.selected.is_none(){ window.close(); }
            else {e.reset(); if full {bar.hide();}}
        } else if ev.button()==1 {
            if ev.event_type()==gdk::EventType::DoubleButtonPress && e.tool==Tool::Select && e.selected.is_some_and(|r|r.contains(p)) {
                drop(e);
                if let Some((_,btn))=keys.iter().find(|(n,_)|*n=="贴图"){btn.emit_clicked();}
                return glib::Propagation::Stop;
            }
            if e.full.contains(p) {
                e.begin(p,(6./scale.get()).ceil() as i32);
                if full {bar.hide();}
            }
        }
        drop(e);
        update();
        glib::Propagation::Stop
    }));
    let frames = Rc::new(frames);
    area.connect_motion_notify_event(glib::clone!(@strong state,@strong frames,@strong point,@strong update=> @default-return glib::Propagation::Proceed,move |_,ev| {
        let p=point(ev.position());
        if state.borrow().selected.is_none() {
            hover.set(frames.iter().copied().find(|r|r.contains(p)));
        }
        state.borrow_mut().motion(p);
        update();
        glib::Propagation::Stop
    }));
    area.connect_button_release_event(glib::clone!(@weak bar,@strong update=> @default-return glib::Propagation::Proceed,move |area,ev| {
        if ev.button()==1 {
            state.borrow_mut().finish(point(ev.position()),&frames);
            if full {
                if let Some(r)=state.borrow().selected {
                    let low=f64::from(r.y+r.h)*scale.get()>f64::from(area.allocated_height()-100);
                    bar.set_valign(if low {gtk::Align::Start}else{gtk::Align::End});
                }
                bar.show();
            }
            update();
        }
        glib::Propagation::Stop
    }));
    window.show_all();
    if full {
        bar.hide();
    }
    update();
}

#[cfg(test)]
pub(crate) fn exercise_editor(app: &gtk::Application) {
    let image = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 128, 96).unwrap();
    image.fill(0xffffffff);
    let mut editor = Editor::new(image, false);
    editor.begin((16, 16), 3);
    editor.finish((112, 80), &[]);
    editor.tool = Tool::Pen;
    editor.begin((28, 35), 3);
    editor.finish((49, 35), &[]);
    let marked = editor.render().unwrap();
    assert_eq!((marked.width(), marked.height()), (96, 64));
    let pixel = 19 * marked.rowstride() as usize + 16 * marked.n_channels() as usize;
    assert!(marked.read_pixel_bytes()[pixel + 1] < 90);
    editor.undo();
    assert_eq!(editor.render().unwrap().read_pixel_bytes()[0], 255);
    let existing = app.windows();
    edit(app, &marked);
    pin(app, &marked);
    assert_eq!(app.windows().len(), existing.len() + 2);
    for window in app.windows().into_iter().filter(|w| !existing.contains(w)) {
        window.close();
    }
}
