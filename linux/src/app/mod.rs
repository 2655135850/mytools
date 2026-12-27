//! Ubuntu 使用同一 GTK Application 管理工具、快捷启动、设置和退出流程。
mod config;
mod hotkeys;
#[cfg(test)]
mod tests;
mod tray;
mod window;
use config::Config;
pub(crate) use config::{data_dir, project, save_json, search_root};
use gtk::{gdk, gio, glib, prelude::*};
pub(crate) use hotkeys::x11;
use std::{cell::RefCell, ffi::OsString};

pub(super) struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub detail: &'static str,
    pub keywords: &'static str,
    pub icon: &'static str,
    pub color: &'static str,
    open: fn(&gtk::Application),
}
const TOOLS: &[Tool] = &[
    Tool {
        id: "screenshot",
        name: "截图工具",
        detail: "框选屏幕、标注、保存与贴图",
        keywords: "screenshot jt jietu capture",
        icon: "camera-photo-symbolic",
        color: "blue",
        open: crate::screenshot::open,
    },
    Tool {
        id: "clipboard_history",
        name: "剪贴板",
        detail: "查找并重新复制文字、图片和文件",
        keywords: "clipboard history jtb jiantieban",
        icon: "edit-paste-symbolic",
        color: "purple",
        open: crate::clipboard_history::open,
    },
    Tool {
        id: "file_search",
        name: "文件搜索",
        detail: "按名称、路径和扩展名搜索本机文件",
        keywords: "file search wjss wenjiansousuo",
        icon: "folder-open-symbolic",
        color: "amber",
        open: crate::file_search::open,
    },
    Tool {
        id: "memory_cleaner",
        name: "内存清理",
        detail: "查看系统内存，释放本进程空闲内存",
        keywords: "memory clean ncql neicunqingli",
        icon: "drive-harddisk-symbolic",
        color: "teal",
        open: crate::memory_cleaner::open,
    },
    Tool {
        id: "todo",
        name: "待办管理",
        detail: "记录任务、设置重复和到期提醒",
        keywords: "todo task dbgl daiban",
        icon: "checkbox-checked-symbolic",
        color: "green",
        open: crate::todo::open,
    },
    Tool {
        id: "lan_transfer",
        name: "局域网传输",
        detail: "发现附近设备，发送和接收文件与文字",
        keywords: "lan localsend transfer jyw juyuwang 发送 接收",
        icon: "network-wired-symbolic",
        color: "teal",
        open: crate::lan_transfer::open,
    },
    Tool {
        id: "mouse_actions",
        name: "鼠标快捷操作",
        detail: "处理选中文字、路径、图片和当前窗口",
        keywords: "mouse actions sbkj shubiao 置顶",
        icon: "input-mouse-symbolic",
        color: "slate",
        open: crate::mouse_actions::open,
    },
    Tool {
        id: "ai",
        name: "AI 助手",
        detail: "翻译、图片识别和待办整理",
        keywords: "ai assistant translate openai deepseek 翻译 识字",
        icon: "accessories-dictionary-symbolic",
        color: "purple",
        open: crate::ai::open,
    },
];

thread_local! {
    static CONFIG: RefCell<Config> = RefCell::new(Config::default());
    static RUNTIME:RefCell<Runtime>=RefCell::new(Runtime::default());
}
#[derive(Default)]
struct Runtime {
    tray: Option<tray::Tray>,
    keys: Option<hotkeys::Keys>,
    status: String,
}
pub(crate) fn enabled(id: &str) -> bool {
    CONFIG.with_borrow(|cfg| cfg.enabled(id))
}
pub(crate) fn mouse_button() -> u8 {
    CONFIG.with_borrow(|cfg| {
        if cfg.enabled("mouse_actions") {
            cfg.mouse_button
        } else {
            0
        }
    })
}
pub(crate) fn clipboard_limit() -> usize {
    CONFIG.with_borrow(|cfg| {
        if cfg.enabled("clipboard_history") {
            cfg.clipboard_limit.min(100)
        } else {
            0
        }
    })
}
pub(crate) fn transfer_options() -> (u16, bool) {
    CONFIG.with_borrow(|cfg| (cfg.port.max(1), cfg.https))
}
pub(crate) fn launch(app: &gtk::Application, id: &str) {
    match id {
        "home" => window::show(app, false),
        "quick" => window::show(app, true),
        "settings" => config::show(app),
        "quit" => app.quit(),
        _ => {
            if let Some(tool) = TOOLS.iter().find(|tool| tool.id == id && enabled(id)) {
                (tool.open)(app)
            }
        }
    }
}
pub(crate) fn existing(app: &gtk::Application, id: &str) -> Option<gtk::Window> {
    app.windows().into_iter().find(|w| w.widget_name() == id)
}

pub(crate) fn tool_window(
    app: &gtk::Application,
    id: &str,
    title: &str,
    w: i32,
    h: i32,
) -> Option<(gtk::ApplicationWindow, gtk::Box)> {
    if let Some(window) = existing(app, id) {
        window.present();
        return None;
    }
    let window = gtk::ApplicationWindow::new(app);
    window.set_title(&format!("PanTools · {title}"));
    window.set_widget_name(id);
    window.set_default_size(w, h);
    window.set_position(gtk::WindowPosition::Center);
    window.style_context().add_class("pan-window");
    let header = gtk::HeaderBar::new();
    header.set_title(Some(title));
    header.set_show_close_button(true);
    let pin = gtk::ToggleButton::with_label("置顶");
    pin.connect_toggled(
        glib::clone!(@weak window => move |b| window.set_keep_above(b.is_active())),
    );
    header.pack_start(&pin);
    if id != "home" {
        let home = gtk::Button::from_icon_name(Some("view-grid-symbolic"), gtk::IconSize::Button);
        home.set_tooltip_text(Some("打开 PanTools 主界面"));
        home.connect_clicked(glib::clone!(@weak app => move |_|launch(&app,"home")));
        header.pack_end(&home);
    }
    window.set_titlebar(Some(&header));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_border_width(16);
    window.add(&body);
    Some((window, body))
}

fn apply(app: &gtk::Application, cfg: Config) {
    let previous = CONFIG.replace(cfg.clone());
    // 快捷操作面板的按钮由打开时的工具列表生成，避免继续执行已停用的动作。
    if previous.disabled != cfg.disabled
        && cfg.enabled("mouse_actions")
        && let Some(panel) = existing(app, "mouse_actions")
    {
        panel.close();
    }
    RUNTIME.with_borrow_mut(|rt| {
        rt.keys.take();
        rt.tray.take();
        let (bindings, errors) = hotkeys::register(app, &cfg);
        rt.keys = bindings;
        if cfg.tray {
            rt.tray = tray::Tray::new(app);
        }
        let mut status = errors;
        if cfg.tray && rt.tray.is_none() {
            status.push("系统托盘不可用，关闭全部窗口后退出".into())
        }
        rt.status = status.join("  ·  ");
    });
    if !cfg.enabled("screenshot") {
        crate::screenshot::cancel_pending();
    }
    crate::clipboard_history::configure(clipboard_limit());
    if !cfg.enabled("ai")
        && let Some(window) = existing(app, "ai-settings")
    {
        window.close();
    }
    for tool in TOOLS.iter().filter(|t| !cfg.enabled(t.id)) {
        if let Some(w) = existing(app, tool.id) {
            w.close();
        }
    }
}

fn setup(app: &gtk::Application) {
    let css = gtk::CssProvider::new();
    css.load_from_data(include_bytes!("style.css"))
        .expect("内置主题");
    if let Some(screen) = gdk::Screen::default() {
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    for id in TOOLS
        .iter()
        .map(|t| t.id)
        .chain(["home", "quick", "settings", "quit"])
    {
        let action = gio::SimpleAction::new(&hotkeys::action_name(id), None);
        action.connect_activate(glib::clone!(@weak app =>move |_,_|launch(&app,id)));
        app.add_action(&action);
    }
    app.set_accels_for_action("app.settings", &["<Primary>comma"]);
    app.set_accels_for_action("app.quit", &["<Primary>q"]);
    crate::mouse_actions::install(app);
    apply(app, CONFIG.with_borrow(Clone::clone));
    crate::todo::start(app);
}

pub(crate) fn run(args: Vec<OsString>) -> Result<(), String> {
    if let Some(cmd) = args.first().and_then(|v| v.to_str()) {
        match cmd {
            "send" | "text" | "receive" => return crate::lan_transfer::cli(args),
            "--help" | "-h" | "help" => {
                println!(
                    "PanTools · Ubuntu 桌面工具箱\n  PanTools                  打开主界面\n  PanTools quick            快捷启动\n  PanTools settings         统一设置\n  PanTools quit             退出驻留实例"
                );
                for t in TOOLS {
                    println!("  PanTools {:<18}{}", t.id, t.name);
                }
                return crate::lan_transfer::cli(vec!["--help".into()]);
            }
            _ if args.len() != 1
                || (!["home", "settings", "quick", "quit"].contains(&cmd)
                    && !TOOLS.iter().any(|t| t.id == cmd)) =>
            {
                return Err("参数无效，请用 --help 查看工具列表".into());
            }
            _ => {}
        }
    }
    gtk::init()
        .map_err(|_| "需要图形桌面。请在 Ubuntu 桌面终端运行，或用 --help 查看命令行操作")?;
    config::init()?;
    glib::set_application_name("PanTools");
    let app = gtk::Application::new(
        Some("io.pantools.Desktop"),
        gio::ApplicationFlags::HANDLES_COMMAND_LINE,
    );
    app.connect_startup(setup);
    app.connect_activate(|app| launch(app, "home"));
    app.connect_command_line(|app, cmd| {
        let argv = cmd.arguments();
        let id = argv.get(1).and_then(|v| v.to_str()).unwrap_or("home");
        if TOOLS.iter().any(|t| t.id == id) && !enabled(id) {
            eprintln!("该工具已停用，请在设置中启用。");
            return 1;
        }
        launch(app, id);
        0
    });
    app.connect_shutdown(|app| {
        crate::screenshot::cancel_pending();
        for win in app.windows() {
            win.close();
        }
        crate::clipboard_history::configure(0);
        RUNTIME.replace(Runtime::default());
        crate::lan_transfer::shutdown();
    });
    let code = app.run();
    if code != glib::ExitCode::SUCCESS {
        return Err("命令未执行，请确认工具已启用".into());
    }
    Ok(())
}
