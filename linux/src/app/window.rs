use super::{CONFIG, RUNTIME, TOOLS, Tool, launch};
use gtk::{gdk, glib, prelude::*};

fn matches(tool: &Tool, query: &str) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        tool.name, tool.keywords, tool.detail, tool.id
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

pub(super) fn refresh(app: &gtk::Application) {
    for name in ["home", "quick"] {
        if let Some(w) = super::existing(app, name) {
            w.close();
        }
    }
    let hold = app.hold();
    let app = app.clone();
    glib::idle_add_local_once(move || {
        show(&app, false);
        drop(hold);
    });
}

fn label(text: &str, style: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.style_context().add_class(style);
    l.set_xalign(0.);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l
}
fn pill(text: &str) -> gtk::Label {
    let l = label(text, "keycap");
    l.set_valign(gtk::Align::Center);
    l
}

pub(super) fn show(app: &gtk::Application, quick: bool) {
    let id = if quick { "quick" } else { "home" };
    if let Some(win) = super::existing(app, id) {
        if quick && win.is_active() {
            win.close()
        } else {
            win.present()
        }
        return;
    }
    let cfg = CONFIG.with_borrow(Clone::clone);
    let win = gtk::ApplicationWindow::new(app);
    win.set_widget_name(id);
    win.set_title("PanTools");
    win.set_default_size(if quick { 486 } else { 558 }, if quick { 485 } else { 665 });
    win.set_position(if quick {
        gtk::WindowPosition::Mouse
    } else {
        gtk::WindowPosition::Center
    });
    win.style_context().add_class("pan-window");
    win.style_context().add_class("dashboard");
    if quick {
        win.set_decorated(false);
        win.set_skip_taskbar_hint(true);
        win.set_keep_above(true);
        win.connect_focus_out_event(|w, _| {
            w.close();
            glib::Propagation::Proceed
        });
    } else {
        let header = gtk::HeaderBar::new();
        header.set_show_close_button(true);
        header.set_title(Some("PanTools"));
        let settings =
            gtk::Button::from_icon_name(Some("emblem-system-symbolic"), gtk::IconSize::Button);
        settings.set_tooltip_text(Some("设置  ·  Ctrl+,"));
        settings.connect_clicked(glib::clone!(@weak app=>move |_|launch(&app,"settings")));
        header.pack_start(&settings);
        let key = cfg.key("quick");
        let quick_btn = gtk::Button::with_label("快捷启动");
        if !key.is_empty() {
            quick_btn.set_tooltip_text(Some(&format!("快捷启动  ·  {key}")));
        }
        quick_btn.connect_clicked(glib::clone!(@weak app=>move |_|launch(&app,"quick")));
        header.pack_end(&quick_btn);
        win.set_titlebar(Some(&header));
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.set_border_width(if quick { 10 } else { 16 });
    win.add(&body);
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("搜索工具、功能或拼音首字母"));
    body.add(&search);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.set_activate_on_single_click(true);
    let placeholder = label("没有匹配的工具", "muted");
    placeholder.set_margin_top(20);
    placeholder.show();
    list.set_placeholder(Some(&placeholder));
    scroll.add(&list);
    body.pack_start(&scroll, true, true, 0);
    for tool in TOOLS {
        let enabled = cfg.enabled(tool.id);
        if quick && (!enabled || cfg.hidden.contains(tool.id)) {
            continue;
        }
        let row = gtk::ListBoxRow::new();
        row.set_widget_name(tool.id);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 13);
        content.set_border_width(9);
        let image = gtk::Image::from_icon_name(Some(tool.icon), gtk::IconSize::LargeToolbar);
        image.set_pixel_size(22);
        image.set_size_request(38, 38);
        image.set_valign(gtk::Align::Center);
        image.style_context().add_class("tool-icon");
        image.style_context().add_class(tool.color);
        content.add(&image);
        let title = gtk::Box::new(gtk::Orientation::Vertical, 3);
        title.add(&label(tool.name, "tool-name"));
        title.add(&label(tool.detail, "tool-detail"));
        content.pack_start(&title, true, true, 0);
        let key = cfg.key(tool.id);
        if !enabled {
            content.add(&pill("已停用"));
            title.set_sensitive(false);
            image.set_sensitive(false);
        } else if !key.is_empty() {
            content.add(&pill(key));
        } else if tool.id == "mouse_actions" && cfg.mouse_button != 0 && super::hotkeys::x11() {
            content.add(&pill(if cfg.mouse_button == 9 {
                "侧键 2"
            } else {
                "侧键 1"
            }));
        }
        let arrow = gtk::Image::from_icon_name(Some("go-next-symbolic"), gtk::IconSize::Menu);
        arrow.style_context().add_class("muted");
        content.add(&arrow);
        row.add(&content);
        list.add(&row);
    }
    let footer = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let hint = if quick {
        "↑ ↓ 选择    Enter 打开    Esc 关闭".to_string()
    } else {
        RUNTIME.with_borrow(|rt| {
            if !rt.status.is_empty() {
                rt.status.clone()
            } else if rt.tray.is_some() {
                "关闭窗口后仍在托盘运行".into()
            } else {
                "关闭全部窗口后退出".into()
            }
        })
    };
    let info = label(&hint, "tool-detail");
    info.set_tooltip_text(Some(&hint));
    footer.pack_start(&info, true, true, 0);
    if !quick {
        for (text, action) in [("本体设置", "settings"), ("退出", "quit")] {
            let b = gtk::Button::with_label(text);
            b.connect_clicked(glib::clone!(@weak app=>move |_|launch(&app,action)));
            footer.add(&b);
        }
    }
    body.add(&footer);
    list.set_filter_func(Some(Box::new(glib::clone!(@weak search=> @default-return false,move |row:&gtk::ListBoxRow|{
        TOOLS.iter().find(|t|t.id==row.widget_name()).is_some_and(|tool|matches(tool,&search.text()))
    }))));
    let select = |list: &gtk::ListBox, delta: i32| {
        let visible: Vec<_> = list
            .children()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::ListBoxRow>().ok())
            .filter(|r| r.is_child_visible())
            .collect();
        if visible.is_empty() {
            list.unselect_all();
            return;
        }
        let current = list
            .selected_row()
            .and_then(|row| visible.iter().position(|r| r == &row))
            .unwrap_or(0);
        let next = if delta == 0 {
            0
        } else {
            (current as i32 + delta).rem_euclid(visible.len() as i32) as usize
        };
        list.select_row(Some(&visible[next]));
        if let Some(adj) = list.adjustment() {
            let pos = visible[next].allocation();
            adj.clamp_page(pos.y() as f64, (pos.y() + pos.height()) as f64);
        }
    };
    search.connect_changed(
        glib::clone!(@weak list=>move |_|{list.invalidate_filter();select(&list,0);}),
    );
    search.connect_key_press_event(
        glib::clone!(@weak list=>@default-return glib::Propagation::Proceed,move |_,event|{
            use gdk::keys::constants as k;
            match event.keyval(){
                k::Up=>select(&list,-1),
                k::Down=>select(&list,1),
                _=>return glib::Propagation::Proceed
            }
            glib::Propagation::Stop
        }),
    );
    search.connect_activate(glib::clone!(@weak list=>move |_|{
        if let Some(row)=list.selected_row(){row.emit_activate();}
    }));
    search.connect_stop_search(glib::clone!(@weak win=>move |_|win.close()));
    list.connect_row_activated(glib::clone!(@weak app,@weak win=>move |_,row|{
        let id=row.widget_name();
        if quick{win.close();}
        if !super::enabled(&id){launch(&app,"settings");return}
        if matches!(id.as_str(),"screenshot"|"mouse_actions"){win.hide();}
        launch(&app,&id);
        if !quick && !win.is_visible(){win.close();}
    }));
    win.show_all();
    select(&list, 0);
    search.grab_focus();
}

#[test]
fn module_search_finds_every_public_entry() {
    assert_eq!(TOOLS.len(), 8);
    for (i, t) in TOOLS.iter().enumerate() {
        assert!(matches(t, t.name));
        assert!(!TOOLS[..i].iter().any(|other| other.id == t.id));
    }
    assert!(
        TOOLS
            .iter()
            .any(|t| matches(t, "jyw") && matches(t, "LocalSend"))
    );
}
