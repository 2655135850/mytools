//! X11 下只请求窗口管理器切换 ABOVE 状态，不直接重排窗口。
use x11rb::{connection::Connection, protocol::xproto::*, rust_connection::RustConnection};

pub(super) struct Target {
    pub title: String,
    pub above: bool,
    id: Window,
    pid: u32,
}

fn atom(conn: &RustConnection, name: &str) -> Option<Atom> {
    let id = conn
        .intern_atom(true, name.as_bytes())
        .ok()?
        .reply()
        .ok()?
        .atom;
    (id != 0).then_some(id)
}

fn numbers(conn: &RustConnection, id: Window, key: &str, kind: AtomEnum) -> Option<Vec<u32>> {
    let prop = conn
        .get_property(false, id, atom(conn, key)?, kind, 0, 8192)
        .ok()?
        .reply()
        .ok()?;
    Some(prop.value32()?.collect())
}

fn get_pid(conn: &RustConnection, id: Window) -> Option<u32> {
    numbers(conn, id, "_NET_WM_PID", AtomEnum::CARDINAL)?
        .first()
        .copied()
}

impl Target {
    pub fn at_pointer() -> Option<Self> {
        let (conn, idx) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[idx].root;
        let clients = numbers(&conn, root, "_NET_CLIENT_LIST_STACKING", AtomEnum::WINDOW)?;
        let mut id = root;
        // 窗口管理器可能在客户窗口外面套一层标题栏。
        for _ in 0..12 {
            let child = conn.query_pointer(id).ok()?.reply().ok()?.child;
            if child == 0 {
                break;
            }
            id = child;
            if clients.contains(&id) {
                break;
            }
        }
        if !clients.contains(&id) {
            if id == root {
                return None;
            }
            id = conn
                .query_tree(id)
                .ok()?
                .reply()
                .ok()?
                .children
                .into_iter()
                .find(|id| clients.contains(id))?;
        }
        let pid = get_pid(&conn, id)?;
        if pid == std::process::id() {
            return None;
        }
        let kind = numbers(&conn, id, "_NET_WM_WINDOW_TYPE", AtomEnum::ATOM).unwrap_or_default();
        if !kind.is_empty()
            && !["_NET_WM_WINDOW_TYPE_NORMAL", "_NET_WM_WINDOW_TYPE_DIALOG"]
                .iter()
                .filter_map(|n| atom(&conn, n))
                .any(|a| kind.contains(&a))
        {
            return None;
        }
        let title = conn
            .get_property(
                false,
                id,
                atom(&conn, "_NET_WM_NAME")?,
                AtomEnum::ANY,
                0,
                256,
            )
            .ok()?
            .reply()
            .ok()?
            .value;
        let title = String::from_utf8_lossy(&title)
            .chars()
            .filter(|ch| !ch.is_control())
            .take(34)
            .collect::<String>();
        if title.is_empty() {
            return None;
        }
        let above = numbers(&conn, id, "_NET_WM_STATE", AtomEnum::ATOM)
            .unwrap_or_default()
            .contains(&atom(&conn, "_NET_WM_STATE_ABOVE")?);
        Some(Self {
            id,
            pid,
            title,
            above,
        })
    }
    pub fn toggle(&self) -> Option<()> {
        let (conn, idx) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[idx].root;
        if get_pid(&conn, self.id)? != self.pid {
            return None;
        }
        let state = atom(&conn, "_NET_WM_STATE")?;
        let above = atom(&conn, "_NET_WM_STATE_ABOVE")?;
        let event =
            ClientMessageEvent::new(32, self.id, state, [u32::from(!self.above), above, 0, 2, 0]);
        conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )
        .ok()?
        .check()
        .ok()?;
        Some(())
    }
}
