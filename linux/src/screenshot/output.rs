use gtk::{gdk, gdk_pixbuf::Pixbuf, glib, prelude::*};
use std::{
    cell::Cell,
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Command, Stdio},
    rc::Rc,
    time::Duration,
};

pub(super) fn write(image: &Pixbuf) -> Result<PathBuf, String> {
    let dir = crate::app::data_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if !dir.is_absolute() || dir.canonicalize().ok().as_ref() != Some(&dir) {
        return Err("截图保存目录校验失败".into());
    }
    let stamp = glib::DateTime::now_local()
        .and_then(|d| d.format("%Y%m%d-%H%M%S-%f"))
        .map_err(|e| e.to_string())?;
    let path = dir.join(format!("PanTools-{stamp}.png"));
    let bytes = image
        .save_to_bufferv("png", &[])
        .map_err(|e| e.to_string())?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    if let Err(error) = file.write_all(&bytes) {
        let _ = fs::remove_file(&path);
        return Err(error.to_string());
    }
    Ok(path)
}

pub(crate) fn notice(app: &gtk::Application, text: &str) {
    let dialog = gtk::MessageDialog::new(
        None::<&gtk::Window>,
        gtk::DialogFlags::empty(),
        gtk::MessageType::Info,
        gtk::ButtonsType::Close,
        text,
    );
    dialog.set_application(Some(app));
    dialog.set_title("PanTools");
    dialog.connect_response(|d, _| d.close());
    dialog.show_all();
}

pub(crate) fn save(app: &gtk::Application, image: &Pixbuf) {
    match write(image) {
        Ok(path) => notice(app, &format!("已保存至 {}", path.display())),
        Err(e) => notice(app, &format!("图片保存失败，{e}")),
    }
}

// 研发机可在工程内缓存离线引擎，仅向识字子进程提供库和语言包路径。
fn engine() -> Command {
    let dir = crate::app::project().join("target/ocr");
    let bin = dir.join("tesseract");
    if bin.is_file() && bin.canonicalize().as_ref().ok() == Some(&bin) {
        let mut cmd = Command::new(&bin);
        cmd.env("LD_LIBRARY_PATH", &dir)
            .env("TESSDATA_PREFIX", &dir);
        return cmd;
    }
    Command::new("tesseract")
}

fn recognize(png: Vec<u8>) -> Result<String, String> {
    let languages = engine()
        .arg("--list-langs")
        .output()
        .map_err(|_| "未找到本机 Tesseract。可使用 AI 助手手动识别图片。")?;
    let list = String::from_utf8_lossy(&languages.stdout);
    let available: Vec<_> = ["chi_sim", "chi_tra", "eng"]
        .into_iter()
        .filter(|name| list.lines().any(|line| line == *name))
        .collect();
    if available.is_empty() {
        return Err("缺少中文或英文 Tesseract 语言包".into());
    }
    let mut child = engine()
        .args(["stdin", "stdout", "-l", &available.join("+")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let sent = child.stdin.take().unwrap().write_all(&png);
    let result = child.wait_with_output().map_err(|e| e.to_string())?;
    if !result.status.success() || sent.is_err() {
        return Err("本机识字失败，原剪贴板已保留".into());
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

#[test]
#[ignore = "需要 GTK、Tesseract 和简体中文、英文语言包"]
fn local_ocr_chinese_and_english() {
    use gtk::cairo;
    gtk::init().unwrap();
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 640, 100).unwrap();
    let cr = cairo::Context::new(&surface).unwrap();
    cr.set_source_rgb(1., 1., 1.);
    cr.paint().unwrap();
    cr.select_font_face(
        "Noto Sans CJK SC",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Normal,
    );
    cr.set_font_size(44.);
    cr.set_source_rgb(0., 0., 0.);
    cr.move_to(30., 65.);
    cr.show_text("中文识别   Hello 2026").unwrap();
    let image = gdk::pixbuf_get_from_surface(&surface, 0, 0, 640, 100).unwrap();
    let text = recognize(image.save_to_bufferv("png", &[]).unwrap()).unwrap();
    let output = text.split_whitespace().collect::<String>();
    assert!(
        output.contains("中文") && output.contains("Hello2026"),
        "{output}"
    );
}

pub(crate) fn ocr(app: &gtk::Application, image: &Pixbuf) {
    let Ok(png) = image.save_to_bufferv("png", &[]) else {
        notice(app, "图片编码失败");
        return;
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    let hold = app.hold();
    std::thread::spawn(move || {
        let _ = sender.send(recognize(png));
    });
    let app = app.clone();
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let _keep = &hold;
        match receiver.try_recv() {
            Ok(Ok(text)) if !text.is_empty() => {
                gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&text);
                notice(&app, "识别文字已复制");
            }
            Ok(Ok(_)) => notice(&app, "未识别到文字，原剪贴板已保留"),
            Ok(Err(e)) => notice(&app, &e),
            Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(_) => notice(&app, "识别任务意外中断"),
        }
        glib::ControlFlow::Break
    });
}

pub(crate) fn pin(app: &gtk::Application, image: &Pixbuf) {
    let w = gtk::ApplicationWindow::new(app);
    w.set_title("PanTools · 贴图");
    w.set_decorated(false);
    w.set_keep_above(true);
    w.set_position(gtk::WindowPosition::Mouse);
    let area = gtk::DrawingArea::new();
    w.add(&area);
    let (iw, ih) = (image.width() as f64, image.height() as f64);
    let scale = Rc::new(Cell::new((950. / iw).min(680. / ih).min(1.)));
    w.set_default_size((iw * scale.get()) as i32, (ih * scale.get()) as i32);
    area.add_events(gdk::EventMask::BUTTON_PRESS_MASK | gdk::EventMask::SCROLL_MASK);
    area.connect_draw(glib::clone!(@strong image,@strong scale=>@default-return glib::Propagation::Proceed,move |_,cr|{
        cr.scale(scale.get(),scale.get());
        cr.set_source_pixbuf(&image,0.,0.);
        let _=cr.paint();
        glib::Propagation::Stop
    }));
    area.connect_scroll_event(glib::clone!(@weak w=>@default-return glib::Propagation::Proceed,move |_,e| {
        if !e.state().contains(gdk::ModifierType::CONTROL_MASK){return glib::Propagation::Proceed;}
        let factor=if e.direction()==gdk::ScrollDirection::Up{1.2}else{1./1.2};
        let value=(scale.get()*factor).clamp(0.01,4.);
        let (x,y)=e.position();
        let (rx,ry)=e.root();
        w.move_((rx-x*value/scale.get()) as i32,(ry-y*value/scale.get()) as i32);
        scale.set(value);
        w.resize((iw*value).max(1.) as i32,(ih*value).max(1.) as i32);
        glib::Propagation::Stop
    }));
    area.connect_button_press_event(glib::clone!(@weak w,@weak app,@strong image=>@default-return glib::Propagation::Proceed,move |_,e|{
        if e.button()==3 {
            let menu=gtk::Menu::new();
            for label in ["编辑","复制","保存","关闭"] {
                let item=gtk::MenuItem::with_label(label);
                item.connect_activate(glib::clone!(@weak w,@weak app,@strong image=>move |_|match label {
                    "编辑"=>super::edit(&app,&image),
                    "复制"=>gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_image(&image),
                    "保存"=>save(&app,&image),
                    _=>w.close(),
                }));
                menu.append(&item);
            }
            menu.show_all();
            menu.popup_easy(e.button(),e.time());
        } else if e.button()==1 {
            if e.event_type()==gdk::EventType::DoubleButtonPress {w.close();}
            else {let (x,y)=e.root(); w.begin_move_drag(1,x as i32,y as i32,e.time());}
        }
        glib::Propagation::Stop
    }));
    w.connect_key_press_event(|w, e| {
        if e.keyval() == gdk::keys::constants::Escape {
            w.close();
        }
        glib::Propagation::Proceed
    });
    w.show_all();
}
