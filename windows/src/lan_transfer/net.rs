use super::{
    Settings,
    files::Batch,
    receive::{self, Offer, Receiver},
    send,
    tls::{self, Identity},
};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, UdpSocket},
    sync::Semaphore,
    time::{sleep, timeout},
};
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;

pub(super) const API: &str = "/api/localsend/v2/";
pub(super) const MAX_JSON: usize = 8 * 1024 * 1024;
const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 167);
pub(super) type Events = mpsc::Sender<Event>;
pub(super) enum Event {
    Ready(u16),
    Warning(String),
    Interfaces(Vec<Ipv4Addr>),
    Failed(String),
    Found(Target),
    Verified(Target),
    Added(Result<Batch, String>),
    Sending(SocketAddr, String),
    Sent(SocketAddr, Result<String, String>),
    Offer(Offer),
    Dismiss(String),
    Progress(String, IpAddr, String),
    Received(String, IpAddr, PathBuf),
    Message(IpAddr, String, bool, Option<PathBuf>),
}
#[derive(Clone, Debug)]
pub(super) struct Target {
    pub addr: SocketAddr,
    pub https: bool,
    pub pin: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Info {
    pub alias: String,
    pub version: String,
    #[serde(rename = "deviceType", default)]
    pub device_type: Option<String>,
    pub fingerprint: String,
    pub port: u16,
    pub protocol: String,
    #[serde(default)]
    pub download: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub announce: bool,
    // LocalSend v2 没有区分发现回调与接收端口的字段，PanTools 之间跳过仅发送的窗口。
    #[serde(
        rename = "panToolsSendOnly",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub send_only: bool,
}
impl Info {
    fn target(&self, ip: IpAddr) -> Option<Target> {
        if self.port == 0
            || self.fingerprint.is_empty()
            || !matches!(self.protocol.as_str(), "http" | "https")
        {
            return None;
        }
        let https = self.protocol == "https";
        Some(Target {
            addr: SocketAddr::new(ip, self.port),
            https,
            pin: https.then(|| self.fingerprint.clone()),
        })
    }
}
pub(super) struct Local {
    pub info: Info,
    pub key: Identity,
    pub events: Events,
    pub receiver: Option<Receiver>,
}
impl Local {
    pub fn new(
        cfg: &Settings,
        port: u16,
        receive: bool,
        events: Events,
    ) -> Result<Arc<Self>, String> {
        let key = Identity::new()?;
        let info = Info {
            alias: "PanTools".into(),
            version: "2.2".into(),
            device_type: Some("desktop".into()),
            fingerprint: key.id.clone(),
            send_only: !receive,
            port,
            protocol: if cfg.https { "https" } else { "http" }.into(),
            download: false,
            announce: false,
        };
        Ok(Arc::new(Self {
            info,
            key,
            events,
            receiver: receive.then(|| Receiver::new(cfg.clone())),
        }))
    }
    fn found(&self, t: Target) {
        if self.receiver.is_none() {
            let _ = self.events.send(Event::Found(t));
        }
    }
}

thread_local! {
    static RETIRED: std::cell::RefCell<Vec<thread::JoinHandle<()>>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn finish_shutdown() {
    for worker in RETIRED.take() {
        let _ = worker.join();
    }
}

pub(super) struct Worker {
    pub events: mpsc::Receiver<Event>,
    pub tx: Events,
    pub handle: tokio::runtime::Handle,
    pub local: Arc<Local>,
    refresh: Arc<tokio::sync::Notify>,
    pub transfers: tokio_util::task::TaskTracker,
    pub stop: CancellationToken,
    released: mpsc::Receiver<()>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Worker {
    pub fn start(cfg: Settings, receive: bool, ips: Vec<Ipv4Addr>) -> Result<Self, String> {
        let (tx, events) = mpsc::channel();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let handle = rt.handle().clone();
        // 发送窗只接收注册回调，使用临时 TCP 端口，避免与同时打开的接收窗争用。
        let tcp = std::net::TcpListener::bind((
            Ipv4Addr::UNSPECIFIED,
            if receive { cfg.port } else { 0 },
        ));
        let port = tcp
            .as_ref()
            .ok()
            .and_then(|s| s.local_addr().ok())
            .map_or(cfg.port, |a| a.port());
        let local = Local::new(&cfg, port, receive, tx.clone())?;
        let stop = CancellationToken::new();
        let transfers = tokio_util::task::TaskTracker::new();
        let pending = transfers.clone();
        let refresh = Arc::new(tokio::sync::Notify::new());
        let (done, scan, node) = (stop.clone(), refresh.clone(), local.clone());
        let (release, released) = mpsc::channel();
        let thread = thread::Builder::new().name("lan-transfer".into()).spawn(move || {
            rt.block_on(async move {
                let run = async {
                    let tcp = tcp.map_err(|_| format!(
                        "端口 {} 被占用或不可用，请退出 LocalSend 或在局域网传输设置中更换端口", cfg.port
                    ))?;
                    tcp.set_nonblocking(true).map_err(|e| e.to_string())?;
                    let listener = TcpListener::from_std(tcp).map_err(|e| e.to_string())?;
                    let acceptor = cfg.https.then(|| node.key.server()).transpose().map_err(|e| e.to_string())?;
                    let _ = node.events.send(Event::Ready(port));
                    tokio::spawn(discover(node.clone(), cfg.port, ips, scan));
                    serve(listener, acceptor, node.clone()).await.map_err(|e| e.to_string())
                };
                tokio::select! {
                    result = run => {
                        if let Err(e) = result {
                            let _ = node.events.send(Event::Failed(e));
                        }
                    }
                    _ = done.cancelled() => {
                        // 发送窗关闭时，已取得会话 ID 的任务可先通知对端取消。
                        pending.close();
                        let _ = timeout(Duration::from_millis(350), pending.wait()).await;
                    }
                }
            });
            // 监听器已释放。Runtime 仍可能等待磁盘读写或 PNG 编码完成。
            let _ = release.send(());
        }).map_err(|e| e.to_string())?;
        Ok(Self {
            released,
            events,
            tx,
            handle,
            local,
            refresh,
            transfers,
            stop,
            thread: Some(thread),
        })
    }
    pub fn retire(&mut self) {
        self.stop.cancel();
        if let Some(worker) = self.thread.take() {
            if self.local.receiver.is_some() {
                // 允许立即重开同一接收端口，慢盘任务不会无限阻塞消息线程。
                let _ = self.released.recv_timeout(Duration::from_millis(40));
            }
            RETIRED.with_borrow_mut(|workers| {
                workers.retain(|w| !w.is_finished());
                workers.push(worker);
            });
        }
    }

    pub fn start_transfer(&self, target: Target, batch: Arc<Batch>) -> CancellationToken {
        let token = self.stop.child_token();
        self.transfers.spawn_on(
            send::transfer(self.local.clone(), target, batch, token.clone()),
            &self.handle,
        );
        token
    }

    pub fn refresh(&self) {
        self.refresh.notify_one()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(super) fn ips() -> Vec<Ipv4Addr> {
    let mut list: Vec<_> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| {
            let IpAddr::V4(ip) = i.ip() else { return None };
            if !i.is_oper_up() || ip.is_loopback() || !lan(ip.into()) {
                return None;
            }
            let name = i.name.to_ascii_lowercase();
            let virtual_nic = [
                "virtual",
                "vmware",
                "vethernet",
                "vpn",
                "wsl",
                "hyper-v",
                "tap-",
            ]
            .iter()
            .any(|s| name.contains(s));
            Some((ip.is_link_local(), virtual_nic, !ip.is_private(), ip))
        })
        .collect();
    list.sort();
    let mut out = vec![];
    for (_, _, _, ip) in list {
        if !out.contains(&ip) {
            out.push(ip)
        }
    }
    out
}

pub(super) fn lan(ip: IpAddr) -> bool {
    matches!(ip,IpAddr::V4(ip) if ip.is_private()||ip.is_link_local()||ip.is_loopback())
}

pub(super) fn addresses(text: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let mut out = vec![];
    for s in text
        .split(|c: char| c.is_whitespace() || ",;，；".contains(c))
        .filter(|s| !s.is_empty())
    {
        let addr = s
            .parse::<SocketAddr>()
            .or_else(|_| {
                s.parse::<Ipv4Addr>()
                    .map(|ip| SocketAddr::new(ip.into(), port))
            })
            .map_err(|_| "请输入 IPv4 或 IPv4:端口")?;
        if !lan(addr.ip()) || addr.port() == 0 {
            return Err("请输入有效的局域网 IPv4 和端口".into());
        }
        if !out.contains(&addr) {
            out.push(addr)
        }
        if out.len() > 256 {
            return Err("最多添加 256 个目标".into());
        }
    }
    if out.is_empty() {
        return Err("请先输入目标 IP".into());
    }
    Ok(out)
}

async fn discover(
    local: Arc<Local>,
    port: u16,
    mut interfaces: Vec<Ipv4Addr>,
    refresh: Arc<tokio::sync::Notify>,
) {
    loop {
        let _ = local.events.send(Event::Interfaces(interfaces.clone()));
        {
            let listen = listen_multicast(&local, port, &interfaces);
            tokio::pin!(listen);
            loop {
                tokio::select! {
                    _ = refresh.notified() => break,
                    _ = &mut listen => break,
                    _ = sleep(Duration::from_secs(10)) => {
                        if interfaces != ips() {break}
                    }
                }
            }
        }
        interfaces = ips();
    }
}

async fn multicast(udp: &UdpSocket, ips: &[Ipv4Addr], port: u16, data: &[u8]) {
    for ip in ips {
        // 同一线程的多个发现任务共用套接字，切换网卡与发送之间不让出执行权。
        if udp.writable().await.is_ok()
            && socket2::SockRef::from(udp).set_multicast_if_v4(ip).is_ok()
        {
            let _ = udp.try_send_to(data, (GROUP, port).into());
        }
    }
}

async fn discovery_fallback(local: &Local, target: &Target) -> Option<Vec<u8>> {
    if local.receiver.is_none() || send::register(local, target).await.is_ok() {
        return None;
    }
    // 回退公告必须显式关闭 announce，避免其他设备再次尝试反向注册。
    let mut reply = serde_json::json!(local.info);
    reply["announce"] = false.into();
    Some(reply.to_string().into_bytes())
}

async fn listen_multicast(local: &Arc<Local>, port: u16, ips: &[Ipv4Addr]) {
    let udp = (|| -> std::io::Result<_> {
        use socket2::*;
        let s = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
        s.set_reuse_address(true)?;
        s.bind(&SocketAddr::from(([0, 0, 0, 0], port)).into())?;
        s.set_nonblocking(true)?;
        let joined = ips
            .iter()
            .filter(|ip| s.join_multicast_v4(&GROUP, ip).is_ok())
            .count();
        if joined == 0 {
            return Err(std::io::Error::other("没有可用的组播网卡"));
        }
        UdpSocket::from_std(s.into())
    })();
    let Ok(udp) = udp else {
        let _ = local.events.send(Event::Warning(format!(
            "UDP {port} 组播不可用，请手动输入 IP 或更换端口"
        )));
        sleep(Duration::from_secs(10)).await;
        return;
    };
    let udp = Arc::new(udp);
    let interfaces: Arc<[Ipv4Addr]> = ips.into();
    let mut info = local.info.clone();
    info.announce = true;
    let data = serde_json::to_vec(&info).unwrap();
    let mut buffer = [0; 8192];
    let permits = Arc::new(Semaphore::new(12));
    let mut delays = [100, 500, 2000].into_iter();
    let next = sleep(Duration::from_millis(delays.next().unwrap()));
    tokio::pin!(next);
    let mut armed = true;
    loop {
        let packet = tokio::select! {
            _ = &mut next, if armed => {
                multicast(&udp, ips, port, &data).await;
                if let Some(ms) = delays.next() {
                    next.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(ms));
                } else {
                    armed = false;
                }
                continue;
            }
            packet = udp.recv_from(&mut buffer) => packet,
        };
        let Ok((n, src)) = packet else {
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        if !lan(src.ip()) || ips.iter().any(|ip| *ip == src.ip()) {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<Info>(&buffer[..n]) else {
            continue;
        };
        if msg
            .fingerprint
            .eq_ignore_ascii_case(&local.info.fingerprint)
        {
            continue;
        }
        let Some(target) = msg.target(src.ip()) else {
            continue;
        };
        if local.receiver.is_none() {
            if !msg.send_only {
                local.found(target);
            }
            continue;
        }
        if !msg.announce {
            continue;
        }
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            continue;
        };
        let local = local.clone();
        let (udp, interfaces) = (udp.clone(), interfaces.clone());
        tokio::spawn(async move {
            let _permit = permit;
            if let Some(reply) = discovery_fallback(&local, &target).await {
                multicast(&udp, &interfaces, port, &reply).await;
            }
        });
    }
}

pub(super) async fn serve(
    listener: TcpListener,
    tls: Option<TlsAcceptor>,
    local: Arc<Local>,
) -> std::io::Result<()> {
    let permits = Arc::new(Semaphore::new(32));
    loop {
        let (stream, addr) = listener.accept().await?;
        let ip = addr.ip();
        if !lan(ip) {
            continue;
        }
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            continue;
        };
        let (node, tls) = (local.clone(), tls.clone());
        tokio::spawn(async move {
            let _permit = permit;
            if let Some(tls) = tls {
                if let Ok(Ok(conn)) = timeout(Duration::from_secs(5), tls.accept(stream)).await {
                    let cert = conn
                        .get_ref()
                        .1
                        .peer_certificates()
                        .and_then(|c| c.first())
                        .map(|c| tls::fingerprint(c));
                    if cert.is_some() {
                        connection(conn, node, ip, cert).await
                    }
                }
            } else {
                connection(stream, node, ip, None).await
            }
        });
    }
}
type Reply = Response<Full<Bytes>>;
pub(super) fn reply(status: u16, obj: serde_json::Value) -> Reply {
    let body = if obj.is_null() {
        Bytes::new()
    } else {
        Bytes::from(obj.to_string())
    };
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(body))
        .unwrap()
}
pub(super) async fn json<T: serde::de::DeserializeOwned>(body: Incoming) -> Result<T, u16> {
    let buf = timeout(
        Duration::from_secs(10),
        Limited::new(body, MAX_JSON).collect(),
    )
    .await
    .map_err(|_| 408u16)?
    .map_err(|_| 400u16)?;
    serde_json::from_slice(&buf.to_bytes()).map_err(|_| 400)
}
async fn connection<S: AsyncRead + AsyncWrite + Unpin>(
    io: S,
    local: Arc<Local>,
    ip: IpAddr,
    cert: Option<String>,
) {
    let service = service_fn(move |req| {
        let local = local.clone();
        let cert = cert.clone();
        async move {
            let response = route(req, local, ip, cert).await.unwrap_or_else(|code| {
                reply(code, serde_json::json!({"message":send::status(code)}))
            });
            Ok::<_, std::convert::Infallible>(response)
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .keep_alive(false)
        .timer(hyper_util::rt::TokioTimer::new())
        .header_read_timeout(Duration::from_secs(10))
        .serve_connection(TokioIo::new(io), service)
        .await;
}
async fn route(
    req: Request<Incoming>,
    local: Arc<Local>,
    ip: IpAddr,
    cert: Option<String>,
) -> Result<Reply, u16> {
    let path = req.uri().path().strip_prefix(API).ok_or(404u16)?;
    match (req.method().as_str(), path) {
        ("GET", "info") if local.receiver.is_some() => {}
        ("POST", "register") => {
            let info: Info = json(req.into_body()).await?;
            if cert.is_some_and(|s| !s.eq_ignore_ascii_case(&info.fingerprint)) {
                return Err(403);
            }
            if local.receiver.is_none() {
                if !info.send_only
                    && info.fingerprint != local.info.fingerprint
                    && let Some(t) = info.target(ip)
                {
                    local.found(t)
                }
                // LocalSend 1.19 只把 200 和设备信息视为注册成功。发送窗只收录对端，
                // 返回空回执，避免对方将本机临时回调端口当作接收端口。
                return Ok(reply(204, serde_json::Value::Null));
            }
        }
        ("POST", "prepare-upload" | "upload" | "cancel") if local.receiver.is_some() => {
            return receive::request(req, local, ip, cert).await;
        }
        _ => return Err(404),
    }
    Ok(reply(200, serde_json::json!(local.info)))
}

#[tokio::test(flavor = "current_thread")]
async fn only_receiver_falls_back_when_tcp_registration_fails() {
    let cfg = Settings {
        port: 53317,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let (tx, _) = mpsc::channel();
    let sender = Local::new(&cfg, 60123, false, tx.clone()).unwrap();
    let receiver = Local::new(&cfg, cfg.port, true, tx).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = Target {
        addr: listener.local_addr().unwrap(),
        https: false,
        pin: None,
    };
    assert!(discovery_fallback(&sender, &target).await.is_none());
    let (reply, _) = tokio::join!(discovery_fallback(&receiver, &target), async {
        let (socket, _) = listener.accept().await.unwrap();
        drop(socket);
    });
    let json: serde_json::Value = serde_json::from_slice(&reply.unwrap()).unwrap();
    assert_eq!(json["announce"], false);
    assert_eq!(json["port"], cfg.port);
    assert_eq!(json["fingerprint"], receiver.key.id);
    assert!(json.get("panToolsSendOnly").is_none());
}
