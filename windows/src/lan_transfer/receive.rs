use super::{
    Settings,
    files::{self, Meta},
    net::{self, Event, Local, reply},
    storage::Partial,
    tls,
};
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, sync::oneshot, time::timeout};
use tokio_util::sync::CancellationToken;

pub(super) struct Offer {
    pub id: String,
    pub ip: IpAddr,
    pub files: Vec<String>,
    pub total: u64,
    pub text: Option<String>,
    pub answer: oneshot::Sender<Decision>,
}
#[derive(PartialEq)]
pub(super) enum Decision {
    Accept,
    Copy,
    Reject,
}
#[derive(Deserialize)]
struct Prepare {
    info: net::Info,
    files: BTreeMap<String, Meta>,
}
struct Session {
    id: String,
    ip: IpAddr,
    cert: Option<String>,
    cancel: CancellationToken,
    waiting: BTreeMap<String, (Meta, String)>,
    active: usize,
    last: Instant,
}
pub(super) struct Receiver {
    pub auto: std::sync::atomic::AtomicBool,
    cfg: Settings,
    busy: tokio::sync::Mutex<()>,
    session: Mutex<Option<Session>>,
}
impl Receiver {
    pub fn new(cfg: Settings) -> Self {
        Self {
            auto: cfg.auto.into(),
            cfg,
            busy: tokio::sync::Mutex::new(()),
            session: Mutex::new(None),
        }
    }
}
type Reply = Result<Response<Full<Bytes>>, u16>;
fn decode_query(value: &str) -> Result<String, u16> {
    let mut data = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        data.push(match b {
            b'%' => {
                let mut digit = || {
                    bytes
                        .next()
                        .and_then(|c| (c as char).to_digit(16))
                        .ok_or(400u16)
                };
                (digit()? * 16 + digit()?) as u8
            }
            b'+' => b' ',
            _ => b,
        });
    }
    String::from_utf8(data).map_err(|_| 400)
}

pub(super) async fn request(
    req: Request<Incoming>,
    local: Arc<Local>,
    ip: IpAddr,
    cert: Option<String>,
) -> Reply {
    let rx = local.receiver.as_ref().unwrap();
    if req.uri().path().ends_with("/prepare-upload") {
        let payload: Prepare = net::json(req.into_body()).await?;
        return prepare(&local, rx, ip, cert, payload).await;
    }
    let mut args = BTreeMap::new();
    for pair in req.uri().query().unwrap_or_default().split('&') {
        let (name, value) = pair.split_once('=').ok_or(400u16)?;
        if args
            .insert(decode_query(name)?, decode_query(value)?)
            .is_some()
        {
            return Err(400);
        }
    }
    let id = args.remove("sessionId").ok_or(400u16)?;
    let (file, cancel) = {
        let mut slot = rx.session.lock().unwrap();
        let session = slot.as_mut().filter(|s| s.id == id).ok_or(409u16)?;
        if session.ip != ip || session.cert != cert {
            return Err(403);
        }
        if req.uri().path().ends_with("/cancel") {
            session.cancel.cancel();
            *slot = None;
            let _ = local
                .events
                .send(Event::Progress(id, ip, "对方已取消".into()));
            return Ok(reply(200, Value::Null));
        }
        let fid = args.get("fileId").ok_or(400u16)?;
        let token = args.get("token").ok_or(400u16)?;
        if !session
            .waiting
            .get(fid)
            .is_some_and(|(_, key)| key == token)
        {
            return Err(403);
        }
        session.active += 1;
        (session.waiting.remove(fid).unwrap(), session.cancel.clone())
    };
    let key = format!("{id}/{}", file.0.id);
    let mut guard = Upload {
        local: &local,
        rx,
        id: &id,
        key: &key,
        ip,
        failed: Some(file),
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(409),
        result = save(&local, &rx.cfg, ip, &key, &guard.failed.as_ref().unwrap().0, req.into_body()) => result,
    };
    match result {
        Ok(path) => {
            guard.failed = None;
            let _ = local.events.send(Event::Received(key.clone(), ip, path));
            Ok(reply(200, Value::Null))
        }
        Err(code) => Err(code),
    }
}

// 请求中断时 Hyper 会直接丢弃 future。恢复可重试的令牌，释放并发计数。
struct Upload<'a> {
    local: &'a Local,
    rx: &'a Receiver,
    id: &'a str,
    key: &'a str,
    ip: IpAddr,
    failed: Option<(Meta, String)>,
}
impl Drop for Upload<'_> {
    fn drop(&mut self) {
        let mut slot = self.rx.session.lock().unwrap();
        if let Some(s) = slot.as_mut().filter(|s| s.id == self.id) {
            s.active -= 1;
            s.last = Instant::now();
            if let Some(file) = self.failed.take() {
                let _ = self.local.events.send(Event::Progress(
                    self.key.into(),
                    self.ip,
                    format!("接收失败 · {}", file.0.file_name),
                ));
                s.waiting.insert(file.0.id.clone(), file);
            }
            if s.active == 0 && s.waiting.is_empty() {
                *slot = None;
            }
        } else {
            let _ = self.local.events.send(Event::Dismiss(self.key.into()));
        }
    }
}
struct Pending<'a>(&'a Local, &'a str);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        let _ = self.0.events.send(Event::Dismiss(self.1.into()));
    }
}

async fn prepare(
    local: &Arc<Local>,
    rx: &Receiver,
    ip: IpAddr,
    cert: Option<String>,
    p: Prepare,
) -> Reply {
    if cert
        .as_ref()
        .is_some_and(|c| !c.eq_ignore_ascii_case(&p.info.fingerprint))
    {
        return Err(403);
    }
    if p.files.is_empty() || p.files.len() > files::MAX_FILES {
        return Err(400);
    }
    let mut total = 0u64;
    let mut names = vec![];
    for (id, f) in &p.files {
        if id != &f.id || id.is_empty() || id.len() > 256 || !files::safe_name(&f.file_name) {
            return Err(400);
        }
        total = total.checked_add(f.size).ok_or(400u16)?;
        names.push(format!("{}  ·  {}", f.file_name, files::size(f.size)));
    }
    let message = if p.files.len() == 1 {
        p.files.values().next().and_then(Meta::message)
    } else {
        None
    };
    let id = tls::token();
    let _busy = rx.busy.try_lock().map_err(|_| 409u16)?;
    if rx.session.lock().unwrap().is_some() {
        return Err(409);
    }
    let auto = rx.auto.load(std::sync::atomic::Ordering::Acquire);
    let decision = if auto {
        Decision::Accept
    } else {
        let (answer, read) = oneshot::channel();
        let _pending = Pending(local, &id);
        let offer = Offer {
            id: id.clone(),
            ip,
            files: names,
            total,
            text: message.map(String::from),
            answer,
        };
        local.events.send(Event::Offer(offer)).map_err(|_| 503u16)?;
        timeout(Duration::from_secs(300), read)
            .await
            .map_err(|_| 408u16)?
            .map_err(|_| 403u16)?
    };
    if decision == Decision::Reject {
        return Err(403);
    }
    if let Some(text) = message {
        let f = p.files.values().next().unwrap();
        if f.sha256
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(&tls::fingerprint(text.as_bytes())))
        {
            return Err(422);
        }
        let saved = if auto {
            let dir = rx.cfg.dir.clone();
            let content = text.to_owned();
            Some(
                tokio::task::spawn_blocking(move || {
                    use std::io::Write;
                    let (part, mut file) = Partial::create(&dir, "消息.txt")?;
                    file.write_all(content.as_bytes())?;
                    drop(file);
                    part.finish()
                })
                .await
                .map_err(|_| 500u16)?
                .map_err(|_| 500u16)?,
            )
        } else {
            None
        };
        let _ = local.events.send(Event::Message(
            ip,
            text.into(),
            decision == Decision::Copy,
            saved,
        ));
        return Ok(reply(204, Value::Null));
    }
    let mut waiting = BTreeMap::new();
    let mut tokens = BTreeMap::new();
    for (fid, file) in p.files {
        let token = tls::token();
        tokens.insert(fid.clone(), token.clone());
        waiting.insert(fid, (file, token));
    }
    *rx.session.lock().unwrap() = Some(Session {
        id: id.clone(),
        ip,
        cert,
        cancel: CancellationToken::new(),
        waiting,
        active: 0,
        last: Instant::now(),
    });
    let weak = Arc::downgrade(local);
    let sid = id.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let Some(local) = weak.upgrade() else { break };
            let mut slot = local.receiver.as_ref().unwrap().session.lock().unwrap();
            let Some(s) = slot.as_ref().filter(|s| s.id == sid) else {
                break;
            };
            if s.active == 0 && s.last.elapsed().as_secs() >= 60 {
                *slot = None;
                let _ = local
                    .events
                    .send(Event::Progress(sid, ip, "等待上传超时".into()));
                break;
            }
        }
    });
    Ok(reply(200, json!({"sessionId":id,"files":tokens})))
}

async fn save(
    local: &Local,
    cfg: &Settings,
    ip: IpAddr,
    key: &str,
    f: &Meta,
    mut body: Incoming,
) -> Result<std::path::PathBuf, u16> {
    let (root, name) = (cfg.dir.clone(), f.file_name.clone());
    let (partial, file) = tokio::task::spawn_blocking(move || Partial::create(&root, &name))
        .await
        .map_err(|_| 500u16)?
        .map_err(|_| 500u16)?;
    let mut file = tokio::fs::File::from_std(file);
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut done = 0u64;
    let mut last = None;
    while let Some(frame) = timeout(Duration::from_secs(60), body.frame())
        .await
        .map_err(|_| 408u16)?
    {
        let Ok(bytes) = frame.map_err(|_| 400u16)?.into_data() else {
            continue;
        };
        done = done
            .checked_add(bytes.len() as u64)
            .filter(|&n| n <= f.size)
            .ok_or(400u16)?;
        if f.sha256.is_some() {
            hash.update(&bytes)
        }
        file.write_all(&bytes).await.map_err(|_| 500u16)?;
        if last.is_none_or(|t: Instant| t.elapsed().as_millis() >= 200) {
            last = Some(Instant::now());
            let pct = done.saturating_mul(100) / f.size.max(1);
            let _ = local.events.send(Event::Progress(
                key.into(),
                ip,
                format!("接收中 {pct}% · {}", f.file_name),
            ));
        }
    }
    if done != f.size {
        return Err(400);
    }
    if let Some(expected) = &f.sha256
        && !expected.eq_ignore_ascii_case(&tls::hex(hash.finish().as_ref()))
    {
        return Err(422);
    }
    file.flush().await.map_err(|_| 500u16)?;
    drop(file);
    partial.finish().map_err(|_| 500)
}
