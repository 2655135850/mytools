//! X11 通过独立连接注册全局键。Wayland 通过 GTK 的应用动作处理窗口内快捷键。
use super::{Config, TOOLS};
use gtk::{gdk, glib, prelude::*};
use std::{collections::BTreeMap, os::fd::AsRawFd};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xproto::{ConnectionExt, EventMask, GrabMode},
    },
};

const SHIFT: u16 = 1;
const CTRL: u16 = 4;
const ALT: u16 = 8;
const SUPER: u16 = 64;
const MASK: u16 = SHIFT | CTRL | ALT | SUPER;
pub(super) const DEFAULT_QUICK: &str = "Ctrl+Alt+Space";

pub(super) fn x11() -> bool {
    gdk::Display::default().is_some_and(|display| display.backend().is_x11())
        && std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland")
}

pub(super) fn action_name(id: &str) -> String {
    id.replace('_', "-")
}

fn bind_local(app: &gtk::Application, cfg: &Config) {
    use gdk::ModifierType as M;
    for id in TOOLS.iter().map(|t| t.id).chain(["home", "quick"]) {
        let name = format!("app.{}", action_name(id));
        if cfg.enabled(id)
            && let Ok((mask, key)) = parse(cfg.key(id))
        {
            let mut modifiers = M::empty();
            for (bit, flag) in [
                (SHIFT, M::SHIFT_MASK),
                (CTRL, M::CONTROL_MASK),
                (ALT, M::MOD1_MASK),
                (SUPER, M::SUPER_MASK),
            ] {
                if mask & bit != 0 {
                    modifiers |= flag;
                }
            }
            if let Some(accel) = gtk::accelerator_name(key, modifiers) {
                app.set_accels_for_action(&name, &[accel.as_str()]);
                continue;
            }
        }
        // 清除停用、删除或无法解析的旧绑定。
        app.set_accels_for_action(&name, &[]);
    }
}
pub(super) fn parse(value: &str) -> Result<(u16, u32), String> {
    let invalid = || format!("快捷键 {value} 无效，请使用组合键或 F1–F12");
    let mut mods = 0;
    let mut key = None;
    for word in value.split('+') {
        let s = word.trim().to_ascii_lowercase();
        let mask = match s.as_str() {
            "ctrl" => CTRL,
            "alt" => ALT,
            "shift" => SHIFT,
            "super" => SUPER,
            _ => 0,
        };
        if key.is_some() || mods & mask != 0 {
            return Err(invalid());
        }
        if mask != 0 {
            mods |= mask;
            continue;
        }
        let sym = match s.as_str() {
            "space" => 32,
            _ if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => s.as_bytes()[0] as u32,
            _ => s
                .strip_prefix('f')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=12).contains(n))
                .map(|n| 0xffbd + n)
                .ok_or_else(invalid)?,
        };
        if sym < 128 && mods & (ALT | CTRL | SUPER) == 0 {
            return Err(invalid());
        }
        key = Some(sym);
    }
    let key = key.ok_or_else(invalid)?;
    if mods == CTRL && key == u32::from(b'q') {
        return Err("Ctrl+Q 已用于退出 PanTools".into());
    }
    Ok((mods, key))
}

pub(super) fn record(key: gdk::keys::Key, mods: gdk::ModifierType) -> Option<String> {
    use gdk::ModifierType as M;
    let mut text = String::new();
    for (mask, name) in [
        (M::CONTROL_MASK, "Ctrl+"),
        (M::MOD1_MASK, "Alt+"),
        (M::SHIFT_MASK, "Shift+"),
        (M::SUPER_MASK | M::MOD4_MASK, "Super+"),
    ] {
        if mods.intersects(mask) {
            text.push_str(name)
        }
    }
    let name = key.name()?;
    text.push_str(&if name == "space" {
        "Space".to_string()
    } else {
        name.to_uppercase()
    });
    parse(&text).ok().map(|_| text)
}
pub(super) struct Keys(glib::SourceId);
impl Drop for Keys {
    fn drop(&mut self) {
        if let Some(s) = glib::MainContext::default().find_source_by_id(&self.0) {
            s.destroy();
        }
    }
}

pub(super) fn register(app: &gtk::Application, cfg: &Config) -> (Option<Keys>, Vec<String>) {
    if !x11() {
        bind_local(app, cfg);
        return (
            None,
            vec!["快捷键在窗口内生效，跨应用请看「系统快捷键」".into()],
        );
    }
    match connect(app, cfg) {
        Ok((keys, errors)) => (Some(keys), errors),
        Err(e) => {
            bind_local(app, cfg);
            (
                None,
                vec![format!("快捷键仅在窗口内生效，X11 连接失败：{e}")],
            )
        }
    }
}

fn connect(
    app: &gtk::Application,
    cfg: &Config,
) -> Result<(Keys, Vec<String>), Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let setup = conn.setup();
    let root = setup.roots[screen].root;
    let min = setup.min_keycode;
    let layout = conn
        .get_keyboard_mapping(min, setup.max_keycode - min + 1)?
        .reply()?;
    let mut errors = vec![];
    let mut actions = BTreeMap::new();
    // 同时覆盖大写锁定和数字锁定。
    let locks = [0u16, 2, 16, 18];
    for id in TOOLS.iter().map(|t| t.id).chain(["home", "quick"]) {
        let text = cfg.key(id);
        if !cfg.enabled(id) || text.is_empty() {
            continue;
        }
        let Ok((mask, sym)) = parse(text) else {
            errors.push(format!("{text} 无效"));
            continue;
        };
        let Some(index) = layout
            .keysyms
            .chunks(layout.keysyms_per_keycode as usize)
            .position(|keys| keys.first() == Some(&sym))
        else {
            errors.push(format!("找不到按键 {text}"));
            continue;
        };
        let code = min + index as u8;
        let mut ok = true;
        for lock in locks {
            if conn
                .grab_key(
                    false,
                    root,
                    (mask | lock).into(),
                    code,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )?
                .check()
                .is_err()
            {
                ok = false;
                break;
            }
        }
        if ok {
            actions.insert((mask, code), id);
        } else {
            for lock in locks {
                let _ = conn.ungrab_key(code, root, (mask | lock).into())?.check();
            }
            errors.push(format!("{text} 已被占用，请在设置中更换"));
        }
    }
    let button = cfg.mouse_button;
    if matches!(button, 8 | 9) && cfg.enabled("mouse_actions") {
        for lock in locks {
            if conn
                .grab_button(
                    false,
                    root,
                    EventMask::BUTTON_RELEASE,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    0u32,
                    0u32,
                    button.into(),
                    lock.into(),
                )?
                .check()
                .is_err()
            {
                for lock in locks {
                    let _ = conn
                        .ungrab_button(button.into(), root, lock.into())?
                        .check();
                }
                errors.push("鼠标侧键已被占用".into());
                break;
            }
        }
    }
    conn.flush()?;
    let app = app.downgrade();
    let source = glib::source::unix_fd_add_local(
        conn.stream().as_raw_fd(),
        glib::IOCondition::IN | glib::IOCondition::HUP,
        move |_, condition| {
            if condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) {
                return glib::ControlFlow::Break;
            }
            let Some(app) = app.upgrade() else {
                return glib::ControlFlow::Break;
            };
            loop {
                let event = match conn.poll_for_event() {
                    Ok(Some(e)) => e,
                    Ok(None) => break,
                    Err(_) => return glib::ControlFlow::Break,
                };
                let id = match event {
                    Event::KeyPress(k) => {
                        actions.get(&(u16::from(k.state) & MASK, k.detail)).copied()
                    }
                    Event::ButtonRelease(b) if b.detail == button => Some("mouse_actions"),
                    _ => None,
                };
                if let Some(id) = id
                    && !super::existing(&app, "settings").is_some_and(|w| w.is_active())
                {
                    super::launch(&app, id);
                }
            }
            glib::ControlFlow::Continue
        },
    );
    Ok((Keys(source), errors))
}

#[test]
fn shortcuts_require_an_explicit_modifier_for_normal_keys() {
    assert_eq!(
        parse("Ctrl+Shift+F").unwrap(),
        parse("Shift+Ctrl+f").unwrap()
    );
    assert_eq!(parse("Alt+Space").unwrap(), (8, 32));
    for s in ["", "Ctrl+", "A", "Shift+S", "Ctrl+Ctrl+A", "Ctrl+q", "F13"] {
        assert!(parse(s).is_err());
    }
}
