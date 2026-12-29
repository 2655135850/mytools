//! 收发窗口的地址校验、端口占用、固定窗口、多 DPI 绘制和关闭流程测试。
use super::paint::category;
use super::*;

#[test]
fn manual_addresses_validate_the_whole_batch() {
    let result = addresses("192.168.1.1, 10.0.0.2:12;\r\n192.168.1.1 172.20.1.9", 53317).unwrap();
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].port(), 53317);
    assert_eq!(result[1].port(), 12);
    for input in [
        "",
        "10.1.1.1;example.org",
        "10.1.1.1:0",
        "10.1.1.1:65536",
        "0.0.0.0",
        "224.0.0.167",
    ] {
        assert!(addresses(input, 53317).is_err());
    }
}

#[test]
fn conflicting_port_is_reported_and_stopping_releases_the_listener() {
    let blocker = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = blocker.local_addr().unwrap().port();
    let cfg = Settings {
        port,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let recv = Worker::start(cfg.clone(), true, vec![]).unwrap();
    let wait = std::time::Duration::from_secs(3);
    assert!(
        matches!(recv.events.recv_timeout(wait).unwrap(),Event::Failed(s) if s.contains("占用"))
    );
    drop(recv);
    drop(blocker);
    let recv = Worker::start(cfg, true, vec![]).unwrap();
    assert!(matches!(recv.events.recv_timeout(wait).unwrap(),Event::Ready(p) if p==port));
    drop(recv);
    std::net::TcpListener::bind(("0.0.0.0", port)).unwrap();
}

#[test]
fn pins_and_repeated_launches_preserve_each_window() {
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let recv = create(cfg.clone(), None, vec![]).unwrap();
    let sender = create(cfg.clone(), Some(Input::Empty), vec![]).unwrap();
    let style = |hwnd| unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
    let dismiss = |hwnd| unsafe { SendMessageW(hwnd, DISMISS, 0, 0) };
    let mut batch = Batch::default();
    batch.append(Input::Text("保留此项".into())).unwrap();
    with(sender, |w| {
        w.batch = Arc::new(batch);
        w.action(Action::ToggleItem(0)).unwrap();
    });

    invoke(sender, Action::Pin);
    super::super::capture_selection().unwrap();
    dismiss(sender);
    assert_eq!(find(false), sender);
    assert!(super::super::PENDING.with_borrow(Option::is_none));
    assert_ne!(unsafe { IsWindowVisible(sender) }, 0);
    with(sender, |w| {
        assert!(w.pinned && !w.adding);
        assert_eq!(w.batch.items.len(), 1);
        assert_eq!(w.batch.selection().0, 0);
    });
    with(recv, |w| assert!(!w.pinned));
    open(cfg.clone(), None).unwrap();
    invoke(recv, Action::Pin);
    dismiss(recv);
    for hwnd in [sender, recv] {
        assert_ne!(unsafe { IsWindowVisible(hwnd) }, 0);
        assert_ne!(style(hwnd) & WS_EX_TOPMOST, 0);
        assert_ne!(style(hwnd) & WS_EX_TOOLWINDOW, 0);
    }
    let port = WINDOWS.with_borrow(|v| v.iter().find(|w| w.receive).unwrap().port);
    invoke(recv, Action::Hide);
    assert_eq!(unsafe { IsWindowVisible(recv) }, 0);
    open(cfg, None).unwrap();
    assert_eq!(find(true), recv);
    assert_ne!(unsafe { IsWindowVisible(recv) }, 0);
    with(recv, |w| {
        assert_eq!(w.port, port);
        assert!(w.pinned);
    });

    invoke(recv, Action::Pin);
    assert_eq!(style(recv) & WS_EX_TOPMOST, 0);
    dismiss(recv);
    assert_eq!(unsafe { IsWindowVisible(recv) }, 0);
    assert!(receiving());
    invoke(sender, Action::Pin);
    dismiss(sender);
    assert!(find(false).is_null());
    stop_receiving();
    assert!(!receiving());
}

#[test]
fn native_windows_render_at_multiple_dpis_and_honor_dismissal() {
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let recv = create(cfg.clone(), None, vec![]).unwrap();
    let sender = create(cfg, Some(Input::Empty), vec![]).unwrap();
    assert!(receiving());
    let (answer, mut decision) = tokio::sync::oneshot::channel();
    with(recv, |w| {
        w.offer = Some(Offer {
            id: "1".into(),
            ip: Ipv4Addr::LOCALHOST.into(),
            files: vec![],
            total: 3,
            text: Some("abc".into()),
            answer,
        });
    });
    with(sender, |w| {
        ui::set_window_text(w.edit, "192.168.1.1:53317; 10.0.0.2:53317");
        w.action(Action::Add).unwrap();
        assert_eq!(w.rows.len(), 2);
        let mut batch = Batch::default();
        batch
            .append(Input::Files(vec![PathBuf::from("Cargo.toml")]))
            .unwrap();
        batch
            .append(Input::Image(crate::screenshot::recognition::Image {
                width: 2,
                height: 2,
                pixels: vec![255; 16],
            }))
            .unwrap();
        batch
            .append(Input::Text("请核对一下这些资料，明天一起处理。".into()))
            .unwrap();
        batch.append(Input::Text("第四项".into())).unwrap();
        assert_eq!(category(&batch.items[0]).0, "文件");
        assert_eq!(category(&batch.items[1]).0, "图片");
        assert_eq!(category(&batch.items[2]).0, "文字");
        w.batch = Arc::new(batch);
        w.batch_changed();
        w.rows[1].checked = false;
        w.insert(
            Target {
                addr: "192.168.1.2:53317".parse().unwrap(),
                https: true,
                pin: None,
            },
            false,
        );
    });
    for hwnd in [sender, recv] {
        with(hwnd, |w| {
            for dpi in [96, 120, 144, 192] {
                w.resize(dpi, None);
                let screen = unsafe { GetDC(hwnd) };
                let canvas = DoubleBuffer::new(screen, scale(W, dpi), scale(H, dpi)).unwrap();
                unsafe {
                    ReleaseDC(hwnd, screen);
                }
                w.paint(canvas.hdc);
                let pin = w
                    .hits
                    .iter()
                    .find(|(_, a)| matches!(a, Action::Pin))
                    .unwrap()
                    .0;
                let close = w
                    .hits
                    .iter()
                    .find(|(_, a)| matches!(a, Action::Close))
                    .unwrap()
                    .0;
                assert!(
                    pin.right < close.left && pin.top == close.top && pin.bottom == close.bottom
                );
                assert!(w.hits.iter().any(|(_, a)| matches!(a, Action::CopyIp)));
                assert!(w.hits.iter().any(|(_, a)| if w.receive {
                    matches!(a, Action::Answer(_, true, true))
                } else {
                    matches!(a, Action::ToggleItem(0))
                }));
                for (r, _) in &w.hits {
                    assert!(
                        r.left >= 0
                            && r.top >= 0
                            && r.right <= scale(W, dpi)
                            && r.bottom <= scale(H, dpi)
                    );
                }
            }
        });
        if hwnd == sender {
            with(sender, |w| {
                assert_eq!(w.target_capacity(), 2);
                w.action(Action::Next).unwrap();
                w.action(Action::FilePage(true)).unwrap();
                w.action(Action::ToggleItem(1)).unwrap();
                assert_eq!((w.page, w.file_page), (1, 1));
                w.action(Action::Expand).unwrap();
                assert!(w.expanded);
                assert_eq!(w.batch.selection().0, 3);
                assert_eq!(w.batch.selected_batch().unwrap().items.len(), 3);
                assert!(w.rows[0].checked && !w.rows[1].checked);
                w.action(Action::Remove(None)).unwrap();
                assert!(!w.expanded);
                assert_eq!(w.page, 0);
                assert_eq!(w.batch.items[0].meta.file_name, "剪贴板.png");
                assert!(w.batch.selected_batch().is_none());
                w.action(Action::ToggleAllItems).unwrap();
                assert_eq!(w.batch.selection().0, 1);
                w.rows[0].cancel = Some(CancellationToken::new());
                assert!(w.action(Action::Remove(Some(0))).is_err());
                assert!(w.action(Action::ToggleItem(0)).is_err());
                assert_eq!(w.batch.selection().0, 1);
            });
        }
        unsafe {
            SendMessageW(hwnd, DISMISS, 0, 0);
        }
        assert_ne!(unsafe { IsWindow(hwnd) }, 0);
    }
    invoke(recv, Action::Answer("1".into(), true, true));
    assert!(matches!(decision.try_recv(), Ok(Decision::Copy)));
    with(sender, |w| {
        w.rows[0].cancel = None;
        w.action(Action::Remove(Some(0))).unwrap();
        assert_eq!(w.batch.selection(), (0, 0));
        assert!(w.batch.items.is_empty());
    });
    unsafe {
        SendMessageW(sender, DISMISS, 0, 0);
    }
    assert_eq!(unsafe { IsWindow(sender) }, 0);
    stop_receiving();
    assert!(!receiving());
}

#[test]
fn fit_scaled_window_with_negative_monitor_origin() {
    let work = RECT {
        left: -1920,
        right: 0,
        top: 0,
        bottom: 1030,
    };
    let suggested = RECT {
        left: -810,
        right: 233,
        top: 210,
        bottom: 1120,
    };
    for request in [96, 144, 168, 192, 240] {
        let (dpi, x, y) = fit_window(request, suggested, work);
        assert!(dpi <= request && x >= work.left && y >= work.top);
        assert!(x + scale(W, dpi) <= work.right && y + scale(H, dpi) <= work.bottom);
    }
}

#[test]
fn blank_enter_does_not_send_and_new_certificate_needs_confirmation() {
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let hwnd = create(cfg, Some(Input::Empty), vec![]).unwrap();
    let mut key: MSG = unsafe { std::mem::zeroed() };
    key.message = WM_KEYDOWN;
    key.wParam = VK_RETURN as usize;
    let addr = "127.0.0.1:53317".parse().unwrap();
    let peer = |id: &str| Target {
        addr,
        https: true,
        pin: Some(id.repeat(64)),
    };
    with(hwnd, |w| {
        Arc::make_mut(&mut w.batch)
            .append(Input::Text("test".into()))
            .unwrap();
        w.insert(peer("A"), false);
        w.action(Action::Select(true)).unwrap();
        key.hwnd = w.edit;
        ui::set_window_text(w.edit, "  ");
    });
    handle_key(&key);
    key.hwnd = hwnd;
    key.lParam = 1 << 30;
    handle_key(&key);
    with(hwnd, |w| {
        assert!(!w.busy());
        w.rows[0].retry = true;
        w.insert(peer("a"), false);
        assert!(w.rows[0].checked && w.rows[0].retry);
        w.insert(peer("B"), false);
        assert!(!w.rows[0].checked && !w.rows[0].retry);
        assert!(w.run(Some(0)).is_err());
        w.batch_changed();
        assert!(w.rows[0].status.contains("指纹已变"));
        w.action(Action::Scan).unwrap();
        w.action(Action::Select(true)).unwrap();
        assert!(!w.rows[0].checked);
        w.action(Action::Check(0)).unwrap();
        assert!(w.rows[0].checked);
        assert_eq!(w.rows[0].peer.pin, peer("B").pin);
        w.insert(
            Target {
                addr,
                https: false,
                pin: None,
            },
            false,
        );
        assert!(w.rows[0].peer.https);
        w.insert(
            Target {
                addr,
                https: true,
                pin: None,
            },
            true,
        );
        assert!(w.rows[0].checked && w.rows[0].peer.pin.is_none());
    });
    close(hwnd);
}

#[test]
fn closing_does_not_join_a_blocked_import_on_the_ui_thread() {
    use std::{sync::mpsc, time::Duration};
    let cfg = Settings {
        port: 0,
        https: true,
        auto: false,
        dir: PathBuf::from(env!("OUT_DIR")),
    };
    let hwnd = create(cfg, Some(Input::Empty), vec![]).unwrap();
    let (start, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    with(hwnd, |w| {
        w.add_with(move || {
            start.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(3));
            Ok(Input::Empty)
        })
    });
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    close(hwnd);
    assert!(release.send(()).is_ok());
    net::finish_shutdown();
}
