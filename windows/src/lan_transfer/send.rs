#[cfg(test)]
#[path = "tests.rs"]
mod tests;
use super::{
    files::{Batch, Data},
    net::{API, Event, Local, MAX_JSON, Target},
    tls,
};
use futures_util::TryStreamExt;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Request,
    body::{Bytes, Frame},
};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    time::timeout,
};
use tokio_util::{io::ReaderStream, sync::CancellationToken};

type Body = UnsyncBoxBody<Bytes, io::Error>;
fn full(data: Bytes) -> Body {
    Full::new(data).map_err(|e| match e {}).boxed_unsync()
}
pub(super) fn status(code: u16) -> String {
    match code {
        400 => "请求无效",
        401 => "对方要求 PIN 码",
        403 => "对方拒绝",
        404 => "对方未开启接收",
        408 => "连接超时",
        409 => "对方正忙",
        413 => "文件清单过大",
        422 => "校验失败",
        429 => "请求过多",
        500 => "接收端保存失败",
        _ => return format!("HTTP {code}"),
    }
    .into()
}
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

async fn connect(local: &Local, t: &Target) -> Result<(Box<dyn Io>, Option<String>), String> {
    let stream = TcpStream::connect(t.addr)
        .await
        .map_err(|_| "连接失败，请检查端口")?;
    if !t.https {
        return Ok((Box::new(stream), None));
    }
    let tls = local.key.client(t.pin.clone()).map_err(|e| e.to_string())?;
    let conn = tls
        .connect(t.addr.ip().into(), stream)
        .await
        .map_err(|_| "TLS 握手或指纹校验失败")?;
    let pin = conn
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| tls::fingerprint(c))
        .ok_or("未收到证书")?;
    Ok((Box::new(conn), Some(pin)))
}

struct Connection(tokio::task::JoinHandle<()>);
impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn request(
    local: &Local,
    target: &Target,
    path: &str,
    body: Body,
    len: u64,
) -> Result<(Value, Option<String>), String> {
    if target.https && target.pin.is_none() && path != "info" {
        return Err("未验证对方指纹".into());
    }
    let (io, pin) = timeout(Duration::from_secs(5), connect(local, target))
        .await
        .map_err(|_| "连接超时")??;
    let (mut client, conn) = hyper::client::conn::http1::handshake(TokioIo::new(io))
        .await
        .map_err(|e| e.to_string())?;
    let _connection = Connection(tokio::spawn(async move {
        let _ = conn.await;
    }));
    let uri = format!("{API}{path}");
    let req = if path == "info" {
        Request::get(uri)
    } else {
        Request::post(uri)
    }
    .header("Host", target.addr.to_string())
    .header(
        "Content-Type",
        if path.starts_with("upload?") {
            "application/octet-stream"
        } else {
            "application/json"
        },
    )
    .header("Content-Length", len)
    .body(body)
    .map_err(|_| "无效的请求")?;
    let res = client
        .send_request(req)
        .await
        .map_err(|_| "连接中断或文件读取失败")?;
    if !res.status().is_success() {
        return Err(status(res.status().as_u16()));
    }
    let code = res.status().as_u16();
    let data = timeout(
        Duration::from_secs(10),
        Limited::new(res.into_body(), MAX_JSON).collect(),
    )
    .await
    .map_err(|_| "响应超时")?
    .map_err(|_| "响应无效")?
    .to_bytes();
    let obj = if code == 204 || path.starts_with("upload?") || path.starts_with("cancel?") {
        Value::Null
    } else {
        serde_json::from_slice(&data).map_err(|_| "响应格式错误")?
    };
    Ok((obj, pin))
}
async fn metadata(
    local: &Local,
    t: &Target,
    path: &str,
    obj: Value,
    seconds: u64,
) -> Result<(Value, Option<String>), String> {
    let data = Bytes::from(obj.to_string());
    if data.len() > MAX_JSON {
        return Err(status(413));
    }
    let n = data.len() as u64;
    timeout(
        Duration::from_secs(seconds),
        request(local, t, path, full(data), n),
    )
    .await
    .map_err(|_| "连接超时")?
}
pub(super) async fn register(local: &Local, target: &Target) -> Result<(), String> {
    metadata(local, target, "register", json!(local.info), 5).await?;
    Ok(())
}

// 手动输入的地址只查询接收端信息，不把本机发现回调端口注册到对端。
async fn probe(local: &Local, mut target: Target) -> Result<Target, String> {
    let (obj, pin) = timeout(
        Duration::from_secs(5),
        request(local, &target, "info", full(Bytes::new()), 0),
    )
    .await
    .map_err(|_| "连接超时")??;
    let fp = obj["fingerprint"]
        .as_str()
        .ok_or("对方不是 LocalSend 设备")?;
    if pin.as_ref().is_some_and(|s| !s.eq_ignore_ascii_case(fp)) {
        return Err("设备信息与证书指纹不匹配".into());
    }
    target.pin = pin;
    Ok(target)
}

fn field(s: &str) -> Result<&str, String> {
    if s.is_empty()
        || s.len() > 256
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err("会话标识无效".into());
    }
    Ok(s)
}
pub(super) async fn transfer(
    local: Arc<Local>,
    t: Target,
    batch: Arc<Batch>,
    cancel: CancellationToken,
) {
    let addr = t.addr;
    let mut target = t;
    let mut session = None;
    let run = async {
        if target.pin.is_none() {
            target = probe(&local, target.clone()).await?;
            if target.https {
                let _ = local.events.send(Event::Verified(target.clone()));
            }
        }
        let files: BTreeMap<_, _> = batch.items.iter().map(|x| (&x.meta.id, &x.meta)).collect();
        let _ = local
            .events
            .send(Event::Sending(addr, "等待对方确认".into()));
        let (obj, _) = metadata(
            &local,
            &target,
            "prepare-upload",
            json!({"info":local.info,"files":files}),
            300,
        )
        .await?;
        if obj.is_null() {
            return Ok("已完成".into());
        }
        let sid = field(obj["sessionId"].as_str().ok_or("无效会话")?)?;
        session = Some(sid.to_owned());
        let tokens = obj["files"].as_object().ok_or("未返回上传令牌")?;
        let selected: Vec<_> = batch
            .items
            .iter()
            .filter(|f| tokens.contains_key(&f.meta.id))
            .collect();
        if selected.is_empty() {
            return Err("对方未选择文件".into());
        }
        let total = selected.iter().map(|f| f.meta.size).sum::<u64>();
        let counter = Arc::new(AtomicU64::new(0));
        let start = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        for f in &selected {
            let id = &f.meta.id;
            let token = field(tokens[id].as_str().ok_or("无效令牌")?)?;
            let path = format!("upload?sessionId={sid}&fileId={id}&token={token}");
            let len = f.meta.size;
            let reader: Box<dyn AsyncRead + Send + Unpin> = match &f.data {
                Data::Memory(b) => Box::new(io::Cursor::new(b.clone())),
                Data::File(path) => {
                    let file = super::storage::open_source(path)
                        .await
                        .map_err(|_| "文件已不可用")?;
                    if file.metadata().await.map_err(|_| "文件读取失败")?.len() != len {
                        return Err("文件大小已改变".into());
                    }
                    Box::new(file)
                }
            };
            let count = counter.clone();
            let stream = ReaderStream::with_capacity(reader, 128 * 1024).map_ok(move |bytes| {
                count.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                Frame::data(bytes)
            });
            let body = StreamBody::new(stream).boxed_unsync();
            let upload = request(&local, &target, &path, body, len);
            tokio::pin!(upload);
            let mut previous = counter.load(Ordering::Relaxed);
            let mut changed = Instant::now();
            loop {
                tokio::select! {
                    res = &mut upload => {
                        res?;
                        break;
                    }
                    _ = tick.tick() => {
                        let done = counter.load(Ordering::Relaxed);
                        if done != previous {
                            changed = Instant::now();
                            previous = done;
                        }
                        if changed.elapsed().as_secs() > 60 {
                            return Err("传输超时".into());
                        }
                        let speed = done as f64 / 1048576. / start.elapsed().as_secs_f64().max(0.01);
                        let pct = done.saturating_mul(100) / total.max(1);
                        let _ = local.events.send(Event::Sending(addr, format!("传输中 {pct}% · {speed:.1} MB/s")));
                    }
                }
            }
        }
        Ok(if selected.len() == batch.items.len() {
            "已完成".into()
        } else {
            format!("已完成 {}/{} 个", selected.len(), batch.items.len())
        })
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("已取消".into()),
        result = run => result,
    };
    if result.is_err()
        && let Some(sid) = session
    {
        let path = format!("cancel?sessionId={sid}");
        let _ = timeout(
            Duration::from_secs(2),
            request(&local, &target, &path, full(Bytes::new()), 0),
        )
        .await;
    }
    let _ = local.events.send(Event::Sent(addr, result));
}
