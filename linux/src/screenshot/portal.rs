//! Wayland 只请求一次屏幕或窗口授权。通过 PipeWire 读图，不让截图服务另存文件。
use gtk::{
    gio,
    glib::{
        self, Variant,
        variant::{Handle, ObjectPath},
    },
    prelude::*,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    os::fd::{FromRawFd, OwnedFd},
    time::Duration,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const OBJECT: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
const NO_PORTAL: &str = "无法连接桌面共享服务，请检查当前图形会话和桌面门户";
type Options = HashMap<String, Variant>;

fn token() -> String {
    format!("pan{}", glib::uuid_string_random().replace('-', ""))
}

fn response(value: &Variant) -> Result<Options, String> {
    match value.get::<(u32, Options)>() {
        Some((0, data)) => Ok(data),
        Some((1, _)) => Err("已取消屏幕选择，未读取画面".into()),
        _ => Err("桌面未授权共享屏幕或窗口".into()),
    }
}

fn stream_id(opts: &Options) -> Result<u32, String> {
    let streams = opts
        .get("streams")
        .and_then(|v| v.get::<Vec<(u32, Options)>>())
        .ok_or("桌面没有返回共享画面")?;
    match streams.as_slice() {
        [(node, _)] if *node != 0 && *node != u32::MAX => Ok(*node),
        _ => Err("请只选择一个屏幕或窗口".into()),
    }
}

// 使用独立的会话总线连接。取消或超时也会断开，门户可由此回收尚未完成的请求。
struct Portal(gio::DBusConnection);
impl Drop for Portal {
    fn drop(&mut self) {
        if !self.0.is_closed() {
            self.0.close(gio::Cancellable::NONE, |_| {});
        }
    }
}

impl Portal {
    async fn connect() -> Result<Self, String> {
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(|_| NO_PORTAL)?;
        let bus = gio::DBusConnection::for_address_future(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
        )
        .await
        .map_err(|_| NO_PORTAL)?;
        bus.set_exit_on_close(false);
        Ok(Self(bus))
    }

    async fn request(
        &self,
        method: &str,
        args: impl FnOnce(Options) -> Variant,
    ) -> Result<Options, String> {
        let name = self.0.unique_name().ok_or(NO_PORTAL)?;
        let sender = name.trim_start_matches(':').replace('.', "_");
        let token = token();
        let expected = format!("{OBJECT}/request/{sender}/{token}");
        let options = Options::from([("handle_token".into(), token.to_variant())]);
        // 注册在方法调用前，避免权限对话框无需交互时漏收同步到达的 Response。
        let (tx, rx) = oneshot::channel();
        let tx = RefCell::new(Some(tx));
        let signal = self.0.signal_subscribe(
            Some(DESKTOP),
            Some("org.freedesktop.portal.Request"),
            Some("Response"),
            Some(&expected),
            None,
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, data| {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(response(data));
                }
            },
        );
        let params = args(options);
        let result = async {
            let reply = self
                .0
                .call_future(
                    Some(DESKTOP),
                    OBJECT,
                    SCREENCAST,
                    method,
                    Some(&params),
                    None,
                    gio::DBusCallFlags::NONE,
                    6000,
                )
                .await
                .map_err(|_| format!("桌面共享请求失败（{method}）"))?;
            let (handle,) = reply.get::<(ObjectPath,)>().ok_or("桌面请求编号缺失")?;
            if handle.as_str() != expected {
                return Err("桌面请求编号不匹配".to_owned());
            }
            rx.await.map_err(|_| "桌面授权连接已断开")?
        }
        .await;
        self.0.signal_unsubscribe(signal);
        result
    }

    async fn create(&self) -> Result<ObjectPath, String> {
        let opts = self
            .request("CreateSession", |mut opts| {
                opts.insert("session_handle_token".into(), token().to_variant());
                (opts,).to_variant()
            })
            .await?;
        let path = opts
            .get("session_handle")
            .and_then(Variant::str)
            .ok_or("桌面会话无效")?;
        if !path.starts_with("/org/freedesktop/portal/desktop/session/") {
            return Err("桌面会话路径无效".into());
        }
        ObjectPath::try_from(path).map_err(|_| "桌面会话路径无效".into())
    }

    async fn select(&self, session: &ObjectPath) -> Result<(), String> {
        self.request("SelectSources", |mut opts| {
            // MONITOR | WINDOW。禁止多选，不申请持久授权。
            opts.insert("types".into(), 3u32.to_variant());
            opts.insert("multiple".into(), false.to_variant());
            (session, opts).to_variant()
        })
        .await?;
        Ok(())
    }

    async fn start(&self, session: &ObjectPath) -> Result<(OwnedFd, u32), String> {
        let opts = self
            .request("Start", |opts| (session, "", opts).to_variant())
            .await?;
        let node = stream_id(&opts)?;
        let (reply, fds) = self
            .0
            .call_with_unix_fd_list_future(
                Some(DESKTOP),
                OBJECT,
                SCREENCAST,
                "OpenPipeWireRemote",
                Some(&(session, Options::new()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                6000,
                None::<&gio::UnixFDList>,
            )
            .await
            .map_err(|_| "无法打开已授权的 PipeWire 连接")?;
        let (Handle(index),) = reply.get::<(Handle,)>().ok_or("无效的屏幕连接")?;
        if !(0..fds.length()).contains(&index) {
            return Err("屏幕连接编号无效".into());
        }
        let raw = fds.get(index).map_err(|_| "无法读取屏幕连接")?;
        // GUnixFDList::get 返回独立的描述符，由接收方关闭。
        Ok((unsafe { OwnedFd::from_raw_fd(raw) }, node))
    }

    async fn close_session(&self, session: &ObjectPath) {
        let _ = self
            .0
            .call_future(
                Some(DESKTOP),
                session.as_str(),
                "org.freedesktop.portal.Session",
                "Close",
                None,
                None,
                gio::DBusCallFlags::NONE,
                1500,
            )
            .await;
    }
}

pub(super) async fn capture(stop: CancellationToken) -> Result<Vec<u8>, String> {
    let task = async {
        let portal = Portal::connect().await?;
        let session = portal.create().await?;
        let result = async {
            portal.select(&session).await?;
            let (fd, node) = portal.start(&session).await?;
            let (tx, rx) = oneshot::channel();
            let cancel = stop.clone();
            std::thread::Builder::new()
                .name("screenshot".into())
                .spawn(move || {
                    let _ = tx.send(super::frame::capture(fd, node, &cancel));
                })
                .map_err(|_| "无法启动截图线程")?;
            rx.await.map_err(|_| "截屏线程已退出")?
        }
        .await;
        portal.close_session(&session).await;
        result
    };
    tokio::select! {
        _=stop.cancelled()=>Err("已取消截图".into()),
        result=glib::future_with_timeout(Duration::from_secs(120),task)=>match result {
            Ok(res)=>res,
            Err(_)=>{stop.cancel(); Err("等待桌面授权超时，请重新截图".into())}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_one_authorized_pipewire_stream() {
        let data = |ids: &[u32]| {
            let list: Vec<_> = ids.iter().map(|id| (*id, Options::new())).collect();
            Options::from([("streams".to_owned(), list.to_variant())])
        };
        let reply = (0u32, data(&[22])).to_variant();
        assert_eq!(reply.type_().as_str(), "(ua{sv})");
        assert_eq!(stream_id(&response(&reply).unwrap()).unwrap(), 22);
        for ids in [vec![], vec![0], vec![u32::MAX], vec![1, 2]] {
            assert!(stream_id(&data(&ids)).is_err());
        }
        for code in [1u32, 2] {
            assert!(response(&(code, data(&[22])).to_variant()).is_err());
        }
    }

    #[test]
    #[ignore = "需要当前 Wayland 桌面会话总线，只检查建会话和来源协商，不启动共享"]
    fn wayland_portal_negotiation() {
        glib::MainContext::default().block_on(async {
            glib::future_with_timeout(Duration::from_secs(12), async {
                let portal = Portal::connect().await.unwrap();
                let session = portal.create().await.unwrap();
                let selected = portal.select(&session).await;
                portal.close_session(&session).await;
                selected.unwrap();
            })
            .await
            .unwrap();
        });
    }
}
