use super::*;
use std::time::{Duration, Instant};

fn wait_until(ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        glib::MainContext::default().iteration(false);
        assert!(start.elapsed() < Duration::from_secs(8), "桌面事件超时");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn find<T: IsA<gtk::Widget>>(w: &gtk::Widget) -> Option<T> {
    if let Ok(v) = w.clone().downcast::<T>() {
        return Some(v);
    }
    w.downcast_ref::<gtk::Container>()?
        .children()
        .iter()
        .find_map(find::<T>)
}

#[test]
fn settings_validate_before_applying_changes() {
    let mut cfg = Config::default();
    cfg.keys.insert("todo".into(), "alt+ctrl+space".into());
    assert!(cfg.validate().is_err());
    cfg.keys.insert("todo".into(), "Ctrl+T".into());
    assert!(cfg.validate().is_ok());
    cfg.clipboard_limit = 101;
    assert!(cfg.validate().is_err());
    cfg.clipboard_limit = 0;
    cfg.port = 0;
    assert!(cfg.validate().is_err());
    cfg.port = 53317;
    cfg.search_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/..");
    assert!(cfg.validate().is_err());
    cfg.search_root = "relative".into();
    assert!(cfg.validate().is_err());
}

// 只给未显示的测试窗传入 GTK 按键事件，不向用户的桌面发送按键。
#[test]
#[ignore = "需要正在运行的 Wayland 桌面和物理键盘映射"]
fn wayland_application_shortcut() {
    gtk::init().unwrap();
    let display = gdk::Display::default().unwrap();
    assert!(display.backend().is_wayland());
    let app = gtk::Application::new(None, gio::ApplicationFlags::NON_UNIQUE);
    app.register(gio::Cancellable::NONE).unwrap();
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let quick = gio::SimpleAction::new("quick", None);
    quick.connect_activate(glib::clone!(@strong count=>move |_,_|count.set(count.get()+1)));
    app.add_action(&quick);
    let window = gtk::ApplicationWindow::new(&app);
    let mut cfg = Config::default();
    hotkeys::register(&app, &cfg);
    let (keyval, modifiers) = gtk::accelerator_parse("<Control><Alt>space");
    let map = gdk::Keymap::for_display(&display).unwrap();
    let key = map.entries_for_keyval(keyval).into_iter().next().unwrap();
    let mut event = gdk::Event::new(gdk::EventType::KeyPress)
        .downcast::<gdk::EventKey>()
        .unwrap();
    event.as_mut().keyval = keyval;
    event.as_mut().hardware_keycode = key.keycode() as u16;
    event.as_mut().group = key.group() as u8;
    event.as_mut().state = modifiers.bits();
    assert!(window.activate_key(&event));
    assert_eq!(count.get(), 1);
    cfg.keys.clear();
    hotkeys::register(&app, &cfg);
    assert!(!window.activate_key(&event));
    assert_eq!(count.get(), 1);
    window.close();
}

#[test]
#[ignore = "需要独立 GTK 会话。通过 linux/dev.sh ui-test 运行"]
fn desktop_toolbox_workflow() {
    gtk::init().unwrap();
    assert_eq!(std::env::var("GDK_BACKEND").as_deref(), Ok("broadway"));
    config::init().unwrap();
    let mut cfg = Config {
        tray: false,
        search_root: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/file_search"),
        ..Config::default()
    };
    cfg.keys
        .insert("memory_cleaner".into(), "Ctrl+Shift+M".into());
    cfg.validate().unwrap();
    CONFIG.replace(cfg.clone());
    let app = gtk::Application::new(None, gio::ApplicationFlags::NON_UNIQUE);
    app.connect_startup(setup);
    app.register(gio::Cancellable::NONE).unwrap();
    let single = |id: &str| {
        launch(&app, id);
        wait_until(|| existing(&app, id).is_some_and(|w| w.is_mapped()));
        let win = existing(&app, id).unwrap();
        launch(&app, id);
        assert_eq!(existing(&app, id), Some(win.clone()));
        assert_eq!(
            app.windows()
                .iter()
                .filter(|w| w.widget_name() == id)
                .count(),
            1
        );
        win
    };
    let home = single("home");
    let search = find::<gtk::SearchEntry>(home.upcast_ref()).unwrap();
    let list = find::<gtk::ListBox>(home.upcast_ref()).unwrap();
    assert_eq!(list.children().len(), TOOLS.len());
    search.set_text("dbgl");
    assert_eq!(list.selected_row().unwrap().widget_name(), "todo");
    search.emit_activate();
    wait_until(|| existing(&app, "todo").is_some());
    search.set_text("");
    single("settings");
    let assigned = app.actions_for_accel("<Control><Alt>space");
    assert_eq!(assigned, ["app.quick"]);
    assert_eq!(
        app.actions_for_accel("<Control><Shift>m"),
        ["app.memory-cleaner"]
    );
    gio::prelude::ActionGroupExt::activate_action(
        &app,
        assigned[0].strip_prefix("app.").unwrap(),
        None,
    );
    let command = config::system_command("quick").unwrap();
    let argv = glib::shell_parse_argv(&command).unwrap();
    assert_eq!(argv.last().unwrap(), "quick");
    if option_env!("PANTOOLS_DEV_ROOT").is_some() {
        assert_eq!(argv.len(), 4);
        assert_eq!(argv[0], "/bin/bash");
        assert_eq!(
            argv[1],
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("dev.sh")
        );
        assert_eq!(argv[2], "run");
    }
    wait_until(|| existing(&app, "quick").is_some());
    existing(&app, "quick").unwrap().close();
    for tool in TOOLS.iter().filter(|t| t.id != "mouse_actions") {
        single(tool.id);
    }
    existing(&app, "screenshot").unwrap().close();
    wait_until(|| existing(&app, "screenshot").is_none());
    crate::screenshot::exercise_editor(&app);
    for id in ["todo", "ai", "lan_transfer"] {
        existing(&app, id).unwrap().close();
        wait_until(|| existing(&app, id).is_none());
    }
    crate::mouse_actions::exercise_panel(&app);
    crate::mouse_actions::exercise_actions(&app);
    crate::todo::exercise_save();
    let history = existing(&app, "clipboard_history").unwrap();
    let filter = find::<gtk::SearchEntry>(history.upcast_ref()).unwrap();
    crate::clipboard_history::exercise_history(&filter);
    crate::ai::settings(&app);
    assert!(existing(&app, "ai-settings").is_some());
    crate::ai::organize(&app, "检查跨工具传递");
    let tree = existing(&app, "file_search").unwrap();
    let results = find::<gtk::TreeView>(tree.upcast_ref()).unwrap();
    wait_until(|| results.model().is_some_and(|m| m.iter_n_children(None) > 0));
    // Broadway 不连接真实桌面。让应用窗口收到完整的焦点与鼠标事件。
    exercise_side_buttons(&app, &home);
    cfg.disabled.insert("memory_cleaner".into());
    cfg.keys.insert("quick".into(), "F8".into());
    apply(&app, cfg.clone());
    assert!(app.actions_for_accel("<Control><Shift>m").is_empty());
    assert!(app.actions_for_accel("<Control><Alt>space").is_empty());
    assert_eq!(app.actions_for_accel("F8"), ["app.quick"]);
    wait_until(|| existing(&app, "mouse_actions").is_none());
    wait_until(|| existing(&app, "memory_cleaner").is_none());
    launch(&app, "memory_cleaner");
    assert!(existing(&app, "memory_cleaner").is_none());
    let path = data_dir().join("config.json");
    save_json(&path, &cfg).unwrap();
    config::init().unwrap();
    assert!(!enabled("memory_cleaner"));
    std::fs::remove_file(path).unwrap();
    for window in app.windows() {
        window.close();
    }
    wait_until(|| app.windows().is_empty());
    crate::clipboard_history::configure(0);
    crate::lan_transfer::shutdown();
    std::fs::remove_dir(data_dir()).unwrap();
}

fn exercise_side_buttons(app: &gtk::Application, window: &gtk::Window) {
    use glib::translate::ToGlibPtr;
    let surface = window.window().unwrap();
    let seat = window.display().default_seat().unwrap();
    let pointer = seat.pointer().unwrap();
    let mut focus = gdk::Event::new(gdk::EventType::FocusChange)
        .downcast::<gdk::EventFocus>()
        .unwrap();
    focus.set_device(seat.keyboard().as_ref());
    focus.as_mut().window = surface.to_glib_full();
    focus.as_mut().in_ = 1;
    gtk::main_do_event(&mut focus);
    assert!(window.is_active());
    for button in [8, 9] {
        for kind in [gdk::EventType::ButtonPress, gdk::EventType::ButtonRelease] {
            let mut event = gdk::Event::new(kind)
                .downcast::<gdk::EventButton>()
                .unwrap();
            event.set_device(Some(&pointer));
            event.set_source_device(Some(&pointer));
            event.as_mut().window = surface.to_glib_full();
            event.as_mut().button = button;
            gtk::main_do_event(&mut event);
        }
        assert_eq!(existing(app, "mouse_actions").is_some(), button == 9);
    }
}
