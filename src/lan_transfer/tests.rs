use super::*;
use crate::lan_transfer::{
    Input, Settings, files,
    net::{self, Event},
    receive::Decision,
};
use std::{fs, path::PathBuf, sync::mpsc};
use tokio::net::TcpListener;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let dir = PathBuf::from(env!("OUT_DIR")).join(format!("lan-{}", tls::token()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}

async fn pair(
    dir: PathBuf,
    https: bool,
    auto: bool,
) -> (Arc<Local>, Target, mpsc::Receiver<Event>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = Settings {
        port: addr.port(),
        https,
        auto,
        dir,
    };
    let (tx, rx) = mpsc::channel();
    let server = Local::new(&cfg, addr.port(), true, tx.clone()).unwrap();
    let tls = https.then(|| server.key.server().unwrap());
    tokio::spawn(net::serve(listener, tls, server));
    (
        Local::new(&cfg, 53317, false, tx).unwrap(),
        Target {
            addr,
            https,
            pin: None,
        },
        rx,
    )
}

async fn next(rx: &mpsc::Receiver<Event>) -> Event {
    timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(e) = rx.try_recv() {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("未收到预期事件")
}
#[tokio::test(flavor = "current_thread")]
async fn pinned_tls_streams_directory_without_overwrite() {
    let tmp = Temp::new();
    let src = tmp.0.join("资料");
    let dst = tmp.0.join("接收");
    fs::create_dir(&src).unwrap();
    fs::create_dir_all(dst.join("资料")).unwrap();
    let data = vec![42; 1024 * 1024 + 27];
    fs::write(src.join("中文.bin"), &data).unwrap();
    fs::write(src.join("空白.txt"), []).unwrap();
    fs::write(dst.join("资料/中文.bin"), b"old").unwrap();
    let (sender, t, rx) = pair(dst.clone(), true, true).await;
    let mut wrong = t.clone();
    wrong.pin = Some("0".repeat(64));
    assert!(register(&sender, wrong).await.is_err());
    let t = register(&sender, t).await.unwrap();
    assert_eq!(t.pin.as_ref().unwrap().len(), 64);
    let mut batch = Batch::default();
    batch.append(Input::Files(vec![src])).unwrap();
    for f in &mut batch.items {
        if f.meta.size > 0 {
            f.meta.sha256 = Some(tls::fingerprint(&data))
        }
    }
    transfer(sender, t, Arc::new(batch), CancellationToken::new()).await;
    loop {
        if let Event::Sent(_, r) = next(&rx).await {
            assert_eq!(r.unwrap(), "已完成");
            break;
        }
    }
    assert_eq!(fs::read(dst.join("资料/中文.bin")).unwrap(), b"old");
    assert_eq!(fs::read(dst.join("资料/中文 (1).bin")).unwrap(), data);
    assert_eq!(fs::metadata(dst.join("资料/空白.txt")).unwrap().len(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn manual_message_reject_copy_and_cancel() {
    let tmp = Temp::new();
    let (sender, t, rx) = pair(tmp.0.clone(), false, false).await;
    let mut batch = Batch::default();
    batch.append(Input::Text("你好 😃".into())).unwrap();
    let batch = Arc::new(batch);
    for mode in 0..3 {
        let cancel = CancellationToken::new();
        tokio::spawn(transfer(
            sender.clone(),
            t.clone(),
            batch.clone(),
            cancel.clone(),
        ));
        let mut got_text = false;
        let mut dismissed = false;
        loop {
            match next(&rx).await {
                Event::Offer(o) => {
                    assert_eq!(o.text.as_deref(), Some("你好 😃"));
                    if mode == 0 {
                        cancel.cancel()
                    } else {
                        assert!(
                            o.answer
                                .send(if mode == 1 {
                                    Decision::Reject
                                } else {
                                    Decision::Copy
                                })
                                .is_ok()
                        )
                    }
                }
                Event::Message(_, s, copy) => {
                    assert_eq!(s, "你好 😃");
                    assert!(copy);
                    got_text = true;
                }
                Event::Dismiss(_) => dismissed = true,
                Event::Sent(_, res) => {
                    match mode {
                        0 => assert_eq!(res.unwrap_err(), "已取消"),
                        1 => assert_eq!(res.unwrap_err(), "对方拒绝"),
                        _ => assert_eq!(res.unwrap(), "已完成"),
                    }
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(got_text, mode == 2);
        if !dismissed {
            assert!(matches!(next(&rx).await, Event::Dismiss(_)))
        }
    }
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn raw_wire_rejects_bad_token_checksum_and_replay_after_cancel() {
    let tmp = Temp::new();
    let (sender, t, _) = pair(tmp.0.clone(), false, true).await;
    let req = json!({"info":{"alias":"Mobile","version":"2.2","fingerprint":"test","protocol":"http","port":53317,"deviceType":"mobile"},
    "files":{"abc":{"fileName":"a.txt","fileType":"text/plain","size":3,"id":"abc","sha256":"0".repeat(64)}}});
    let (res, _) = metadata(&sender, &t, "prepare-upload", req, 5)
        .await
        .unwrap();
    let sid = res["sessionId"].as_str().unwrap();
    let key = res["files"]["abc"].as_str().unwrap();
    let path = format!("upload?fileId=abc&sessionId={sid}&token=");
    let upload = |token: &str| {
        let url = format!("{path}{token}");
        let (s, t) = (sender.clone(), t.clone());
        async move {
            post(&s, &t, &url, full(Bytes::from_static(b"abc")), 3)
                .await
                .unwrap_err()
        }
    };
    assert_eq!(upload("fake").await, status(403));
    assert_eq!(upload(key).await, status(422));
    post(
        &sender,
        &t,
        &format!("cancel?sessionId={sid}"),
        full(Bytes::new()),
        0,
    )
    .await
    .unwrap();
    assert_eq!(upload(key).await, status(409));
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 0);
}

#[test]
fn paths_and_inline_message_boundaries() {
    for bad in [
        "",
        "../x",
        "a//b",
        "C:/file",
        "a\\..\\z",
        "//server/share",
        "abc:stream",
        "NUL.txt",
        "COM1",
        "prn .log",
        "a. /x",
        "x\u{202e}gpj.exe",
    ] {
        assert!(!files::safe_name(bad), "{bad}")
    }
    assert!(files::safe_name("目录/报告 1.txt"));
    let mut batch = Batch::default();
    batch
        .append(Input::Text("a".repeat(files::INLINE + 1)))
        .unwrap();
    assert!(batch.items[0].meta.preview.is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn target_failure_is_isolated_and_auto_message_is_saved() {
    let tmp = Temp::new();
    let (sender, target, events) = pair(tmp.0.clone(), true, true).await;
    let mut wrong = target.clone();
    wrong.pin = Some("F".repeat(64));
    let mut batch = Batch::default();
    batch.append(Input::Text("一条消息".into())).unwrap();
    let batch = Arc::new(batch);
    tokio::join!(
        transfer(
            sender.clone(),
            wrong,
            batch.clone(),
            CancellationToken::new()
        ),
        transfer(sender, target, batch, CancellationToken::new())
    );
    let results: Vec<_> = events
        .try_iter()
        .filter_map(|event| {
            if let Event::Sent(_, result) = event {
                Some(result)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        fs::read_to_string(tmp.0.join("消息.txt")).unwrap(),
        "一条消息"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn registration_callback_reports_ip_but_sender_cannot_receive() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = Settings {
        port: 53317,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let (tx, events) = mpsc::channel();
    let sender = Local::new(&cfg, addr.port(), false, tx.clone()).unwrap();
    let receiver = Local::new(&cfg, 53317, true, tx).unwrap();
    let api = Target {
        addr,
        https: true,
        pin: Some(sender.key.id.clone()),
    };
    let mut announcement = sender.info.clone();
    announcement.announce = true;
    let wire = json!(announcement);
    assert_eq!(wire["announce"], true);
    assert_eq!(wire["version"], "2.2");
    assert_eq!(wire["protocol"], "https");
    tokio::spawn(net::serve(
        listener,
        Some(sender.key.server().unwrap()),
        sender,
    ));
    register(&receiver, api.clone()).await.unwrap();
    let Event::Found(found) = next(&events).await else {
        panic!("没有注册回调")
    };
    assert_eq!(found.addr, "127.0.0.1:53317".parse().unwrap());
    assert_eq!(found.pin, Some(receiver.key.id.clone()));
    assert_eq!(
        metadata(&receiver, &api, "prepare-upload", json!({}), 5)
            .await
            .unwrap_err(),
        status(404)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn only_checked_files_reach_the_receiver_after_removal_and_append() {
    let tmp = Temp::new();
    let dst = tmp.0.join("接收");
    let (sender, target, events) = pair(dst.clone(), true, true).await;
    let paths = ["a.txt", "b.txt", "c.txt", "d.txt"].map(|name| tmp.0.join(name));
    for (i, path) in paths.iter().enumerate() {
        fs::write(path, vec![42; i + 1]).unwrap();
    }
    let mut batch = Batch::default();
    batch.append(Input::Files(paths[..3].to_vec())).unwrap();
    batch.remove(Some(1));
    batch.items[0].checked = false;
    batch.append(Input::Files(vec![paths[3].clone()])).unwrap();
    assert_eq!(batch.selection(), (2, 7));
    let selected = Arc::new(batch).selected_batch().unwrap();
    assert_ne!(selected.items[0].meta.id, selected.items[1].meta.id);
    transfer(sender, target, selected, CancellationToken::new()).await;
    assert!(
        events
            .try_iter()
            .any(|e| matches!(e, Event::Sent(_, Ok(_))))
    );
    assert!(!dst.join("a.txt").exists() && !dst.join("b.txt").exists());
    assert_eq!(fs::read(dst.join("c.txt")).unwrap(), vec![42; 3]);
    assert_eq!(fs::read(dst.join("d.txt")).unwrap(), vec![42; 4]);
    assert!(paths.iter().all(|path| path.exists()));
}
