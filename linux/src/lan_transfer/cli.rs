//! 无图形桌面时复用同一传输引擎，接收仍需逐批确认。
use super::{
    Settings,
    files::{self, Batch, Input},
    net::{self, Event, Worker},
    parse_target,
    receive::{Decision, Offer},
};
use std::{
    ffi::OsString,
    io,
    sync::{Arc, mpsc},
    time::Duration,
};

const HELP: &str = "PanTools · 局域网传输（HTTPS）
  PanTools receive [端口]                开始接收，输入 y 接收、n 拒绝、q 停止
  PanTools send IP[:端口] 文件或目录...    发送一个或多个文件、目录
  PanTools text IP[:端口] '消息内容'       发送文字
默认端口 53317。短消息在终端显示，文件保存在工程目录的 target/received/。";

pub(super) fn run(mut cfg: Settings, args: Vec<OsString>) -> Result<(), String> {
    let cmd = args[0].to_str().unwrap_or("");
    match cmd {
        "--help" | "-h" | "help" if args.len() == 1 => {
            println!("{HELP}");
            Ok(())
        }
        "receive" if args.len() <= 2 => {
            if let Some(value) = args.get(1) {
                cfg.port = value
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .filter(|p| *p != 0)
                    .ok_or("端口应为 1 至 65535")?;
            }
            listen(cfg)
        }
        "text" if args.len() == 3 => {
            let text = args[2].to_str().ok_or("请提供 UTF-8 文本")?.to_owned();
            send(cfg, &args[1], Input::Text(text))
        }
        "send" if args.len() >= 3 => send(
            cfg,
            &args[1],
            Input::Files(args[2..].iter().map(Into::into).collect()),
        ),
        _ => Err(HELP.into()),
    }
}

fn send(cfg: Settings, addr: &std::ffi::OsStr, input: Input) -> Result<(), String> {
    let peer = parse_target(addr.to_str().ok_or("目标 IP 无效")?, cfg.port, cfg.https)?;
    let mut batch = Batch::default();
    batch.append_until(input, &tokio_util::sync::CancellationToken::new())?;
    let (count, bytes) = batch.selection();
    println!("发送 {count} 项 · {} → {}", files::size(bytes), peer.addr);
    let worker = Worker::start(cfg, false, net::ips())?;
    worker.start_transfer(peer, Arc::new(batch));
    for event in &worker.events {
        match event {
            Event::Failed(e) => return Err(e),
            Event::Sending(_, progress) => println!("{progress}"),
            Event::Sent(_, result) => return result.map(|status| println!("{status}")),
            _ => {}
        }
    }
    Err("传输服务已退出".into())
}

fn listen(cfg: Settings) -> Result<(), String> {
    let dir = cfg.dir.clone();
    let worker = Worker::start(cfg, true, net::ips())?;
    let (tx, keys) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for key in io::stdin().lines() {
            let Ok(key) = key else { break };
            if tx.send(key).is_err() {
                break;
            }
        }
    });
    let mut pending: Option<Offer> = None;
    loop {
        match keys.try_recv() {
            Ok(key) if key.trim().eq_ignore_ascii_case("q") => break,
            Ok(key) if pending.is_some() => {
                let decision = match key.trim() {
                    "y" | "Y" => Decision::Accept,
                    "n" | "N" => Decision::Reject,
                    _ => {
                        println!("请用 y 接收或 n 拒绝");
                        continue;
                    }
                };
                if let Some(offer) = pending.take() {
                    let _ = offer.answer.send(decision);
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            _ => {}
        }
        match worker.events.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Ready(port)) => {
                println!("正在接收 · HTTPS {port} · {} · 输入 q 停止", dir.display())
            }
            Ok(Event::Interfaces(ips)) => println!("本机地址 {ips:?}"),
            Ok(Event::Failed(e)) => return Err(e),
            Ok(Event::Warning(message)) => eprintln!("{message}"),
            Ok(Event::Offer(offer)) => {
                println!(
                    "来自 {} · {} 项 · {}",
                    offer.ip,
                    offer.files.len(),
                    files::size(offer.total)
                );
                for name in offer.files.iter().take(10) {
                    println!("  {name}")
                }
                println!("是否接收？[y/n]");
                pending = Some(offer);
            }
            Ok(Event::Dismiss(id)) if pending.as_ref().is_some_and(|o| o.id == id) => {
                pending = None;
                println!("请求已撤回");
            }
            Ok(Event::Progress(_, ip, progress)) => println!("{ip} · {progress}"),
            Ok(Event::Message(ip, text, _, _)) => println!("{ip} · {text:?}"),
            Ok(Event::Received(_, ip, path)) => println!("{ip} · 已保存 {}", path.display()),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("接收服务已退出".into()),
            _ => {}
        }
    }
    Ok(())
}
