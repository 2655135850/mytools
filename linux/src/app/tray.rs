use gtk::{gio, glib, prelude::*};
use std::ffi::{c_char, c_int, c_void};

// Ayatana 是 Ubuntu GNOME 默认的状态指示器。未安装时仍可打开主窗口。
pub(super) struct Tray {
    indicator: glib::Object,
    _menu: gtk::Menu,
    _hold: gio::ApplicationHoldGuard,
    status: unsafe extern "C" fn(*mut c_void, c_int),
}
impl Tray {
    pub fn new(app: &gtk::Application) -> Option<Self> {
        if std::env::var("GDK_BACKEND").as_deref() == Ok("broadway") {
            return None;
        }
        let conn = app.dbus_connection()?;
        let watcher = conn
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                Some(&("org.kde.StatusNotifierWatcher",).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                1000,
                gio::Cancellable::NONE,
            )
            .ok()?;
        if watcher.get::<(bool,)>() != Some((true,)) {
            return None;
        }
        let menu = gtk::Menu::new();
        let add = |title: &str, id: &'static str| {
            let item = gtk::MenuItem::with_label(title);
            item.connect_activate(glib::clone!(@weak app=>move |_|super::launch(&app,id)));
            menu.append(&item);
        };
        add("打开 PanTools", "home");
        add("快捷启动", "quick");
        menu.append(&gtk::SeparatorMenuItem::new());
        for t in super::TOOLS.iter().filter(|t| super::enabled(t.id)) {
            add(t.name, t.id);
        }
        menu.append(&gtk::SeparatorMenuItem::new());
        add("设置", "settings");
        add("退出 PanTools", "quit");
        menu.show_all();
        // GType 注册后必须保持动态库加载，整个进程只打开一次。
        static LIB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        unsafe {
            let lib = *LIB.get_or_init(|| {
                libc::dlopen(
                    c"libayatana-appindicator3.so.1".as_ptr(),
                    libc::RTLD_NOW | libc::RTLD_LOCAL,
                ) as usize
            }) as *mut c_void;
            if lib.is_null() {
                return None;
            }
            let new = libc::dlsym(lib, c"app_indicator_new".as_ptr());
            let status = libc::dlsym(lib, c"app_indicator_set_status".as_ptr());
            let set_menu = libc::dlsym(lib, c"app_indicator_set_menu".as_ptr());
            if new.is_null() || status.is_null() || set_menu.is_null() {
                return None;
            }
            let new: unsafe extern "C" fn(
                *const c_char,
                *const c_char,
                c_int,
            ) -> *mut glib::gobject_ffi::GObject = std::mem::transmute(new);
            let status: unsafe extern "C" fn(*mut c_void, c_int) = std::mem::transmute(status);
            let set_menu: unsafe extern "C" fn(*mut c_void, *mut gtk::ffi::GtkMenu) =
                std::mem::transmute(set_menu);
            let ptr = new(c"pantools".as_ptr(), c"view-grid-symbolic".as_ptr(), 0);
            if ptr.is_null() {
                return None;
            }
            let indicator = glib::translate::from_glib_full(ptr);
            set_menu(ptr.cast(), menu.as_ptr());
            status(ptr.cast(), 1);
            Some(Self {
                indicator,
                _menu: menu,
                _hold: app.hold(),
                status,
            })
        }
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        unsafe { (self.status)(self.indicator.as_ptr().cast(), 0) }
    }
}
