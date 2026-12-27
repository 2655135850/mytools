//! Wayland 只处理本应用窗口收到的按钮事件。命令行和托盘唤回同一个可聚焦的窗口。
use super::{Actions, Snapshot, populate, read_snapshots};
use crate::app;
use gtk::{Orientation, gdk, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

fn accepts_side_button(name: &str, configured: u8, button: u32, state: gdk::ModifierType) -> bool {
    use gdk::ModifierType as M;
    matches!(configured, 8 | 9)
        && button == u32::from(configured)
        && (state - (M::LOCK_MASK | M::MOD2_MASK)).is_empty()
        && matches!(
            name,
            "home"
                | "quick"
                | "ai"
                | "todo"
                | "lan_transfer"
                | "file_search"
                | "clipboard_history"
                | "memory_cleaner"
        )
}

pub(crate) fn install(app: &gtk::Application) {
    if app::x11() {
        return;
    }
    app.connect_window_added(|app, window| {
        if !window.is::<gtk::ApplicationWindow>() { return; }
        // 仅给两个侧键装捕获手势，普通按键、拖动、滚轮和触摸事件继续交给原控件。
        for button in [8, 9] {
            let gesture = gtk::GestureMultiPress::new(window);
            gesture.set_button(button);
            gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
            gesture.connect_pressed(glib::clone!(@weak app, @weak window => move |gesture, n, _, _| {
                if n != 1 || !window.is_active() { return; }
                let Some(event) = gtk::current_event().and_then(|e| e.downcast::<gdk::EventButton>().ok()) else {
                    return;
                };
                if event.event_type() == gdk::EventType::ButtonPress
                    && accepts_side_button(&window.widget_name(), app::mouse_button(), event.button(), event.state())
                    && gesture.set_state(gtk::EventSequenceState::Claimed)
                {
                    app::launch(&app, "mouse_actions");
                }
            }));
            // GTK 3 的事件控制器由调用方持有，与窗口一起释放。
            window.connect_destroy(move |_| gesture.reset());
        }
    });
}

thread_local! {
    static ACTIVE: RefCell<Option<Rc<Panel>>> = const { RefCell::new(None) };
}

struct Panel {
    window: gtk::ApplicationWindow,
    items: gtk::Box,
    status: gtk::Label,
    scroll: gtk::ScrolledWindow,
    serial: Cell<u64>,
    waiting: Cell<bool>,
}

pub(super) fn open(app: &gtk::Application) {
    if let Some(ui) = ACTIVE.with_borrow(Clone::clone) {
        ui.window.present();
        ui.request();
        return;
    }
    let Some((window, body)) = app::tool_window(app, "mouse_actions", "鼠标快捷操作", 404, 438)
    else {
        return;
    };
    let row = gtk::Box::new(Orientation::Horizontal, 8);
    let status = gtk::Label::new(None);
    status.set_xalign(0.);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.style_context().add_class("muted");
    row.pack_start(&status, true, true, 0);
    let refresh = gtk::Button::with_label("刷新");
    refresh.set_tooltip_text(Some("重新读取选区和剪贴板  F5"));
    row.add(&refresh);
    body.add(&row);
    let scroll = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_max_content_height(480);
    let items = gtk::Box::new(Orientation::Vertical, 8);
    items.style_context().add_class("panel");
    scroll.add(&items);
    body.pack_start(&scroll, true, true, 0);
    let ui = Rc::new(Panel {
        window,
        items,
        status,
        scroll,
        serial: Cell::default(),
        waiting: Cell::default(),
    });
    refresh.connect_clicked(glib::clone!(@weak ui => move |_| ui.request()));
    ui.window.connect_key_press_event(
        glib::clone!(@weak ui => @default-return glib::Propagation::Proceed, move |_, key| {
            match key.keyval() {
                gdk::keys::constants::Escape => ui.window.close(),
                gdk::keys::constants::F5 => ui.request(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        }),
    );
    ui.window
        .connect_map(glib::clone!(@weak ui => move |_| ui.read_when_ready()));
    ui.window.connect_notify_local(
        Some("is-active"),
        glib::clone!(@weak ui => move |_, _| ui.read_when_ready()),
    );
    ui.window.connect_destroy(|_| {
        if let Some(ui) = ACTIVE.take() {
            ui.serial.set(ui.serial.get().wrapping_add(1));
            ui.waiting.set(false);
        }
    });
    ACTIVE.replace(Some(ui.clone()));
    ui.window.show_all();
    ui.window.present();
    ui.request();
}

impl Panel {
    fn request(self: &Rc<Self>) {
        self.serial.set(self.serial.get().wrapping_add(1));
        self.waiting.set(true);
        for child in self.items.children() {
            self.items.remove(&child);
        }
        self.status.set_text("激活窗口后读取选区和剪贴板");
        self.read_when_ready();
    }

    fn can_read(&self) -> bool {
        self.window.is_mapped()
            && (!self.window.display().backend().is_wayland() || self.window.is_active())
    }

    fn read_when_ready(self: &Rc<Self>) {
        if !self.waiting.get() || !self.can_read() {
            return;
        }
        self.waiting.set(false);
        self.status.set_text("正在读取选区和剪贴板…");
        let serial = self.serial.get();
        let weak = Rc::downgrade(self);
        glib::MainContext::default().spawn_local(async move {
            let Some(ui) = weak.upgrade() else { return };
            if ui.serial.get() != serial {
                return;
            }
            if !ui.can_read() {
                ui.waiting.set(true);
                return;
            }
            drop(ui);
            let (selected, copied) = read_snapshots().await;
            if let Some(ui) = weak.upgrade() {
                ui.render(serial, selected, copied);
            }
        });
    }

    fn render(&self, serial: u64, selected: Snapshot, copied: Snapshot) {
        if self.serial.get() != serial || !app::enabled("mouse_actions") {
            return;
        }
        if !self.can_read() {
            self.waiting.set(true);
            self.status.set_text("激活窗口后读取选区和剪贴板");
            return;
        }
        let Some(app) = self.window.application() else {
            return;
        };
        populate(
            &app,
            &Actions::Panel(&self.items, &self.window),
            None,
            selected,
            copied,
        );
        self.status.set_text("选区和剪贴板  ·  F5 刷新");
        self.items.show_all();
        self.scroll.vadjustment().set_value(0.);
        if let Some(first) = self.items.children().iter().find(|w| w.is::<gtk::Button>()) {
            first.grab_focus();
        }
    }
}

#[cfg(test)]
pub(crate) fn exercise_panel(app: &gtk::Application) {
    let wait = |ready: &dyn Fn() -> bool| {
        let start = std::time::Instant::now();
        while !ready() {
            assert!(start.elapsed() < std::time::Duration::from_secs(5));
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
    };
    super::open(app);
    let ui = ACTIVE.with_borrow(Clone::clone).unwrap();
    let previous = ui.serial.get();
    super::open(app);
    assert!(ACTIVE.with_borrow(|v| Rc::ptr_eq(v.as_ref().unwrap(), &ui)));
    assert_ne!(ui.serial.get(), previous);
    ui.render(previous, Snapshot::default(), Snapshot::default());
    assert!(ui.items.children().is_empty());
    wait(&|| ui.window.is_mapped() && !ui.items.children().is_empty());
    assert_eq!(ui.window.widget_name(), "mouse_actions");
    assert!(ui.items.children().iter().any(|w| w.is::<gtk::Button>()));
    ui.request();
    ui.window.close();
    wait(&|| ACTIVE.with_borrow(Option::is_none));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_enabled_unmodified_side_button_matches() {
        use gdk::ModifierType as M;
        for configured in [0, 8, 9] {
            for button in 1..=12 {
                assert_eq!(
                    accepts_side_button("home", configured, button, M::empty()),
                    button == u32::from(configured)
                );
            }
        }
        assert!(accepts_side_button(
            "todo",
            9,
            9,
            M::LOCK_MASK | M::MOD2_MASK
        ));
        for state in [
            M::CONTROL_MASK,
            M::MOD1_MASK,
            M::SHIFT_MASK,
            M::SUPER_MASK,
            M::BUTTON1_MASK,
        ] {
            assert!(!accepts_side_button("home", 9, 9, state));
        }
        for name in [
            "settings",
            "ai-settings",
            "mouse_actions",
            "screenshot",
            "GtkDialog",
        ] {
            assert!(!accepts_side_button(name, 9, 9, M::empty()));
        }
    }
}
