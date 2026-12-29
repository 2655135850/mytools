//! 侧栏的隐藏窗口测试：动画时钟、命中测试、滚动和绘制。
use super::*;
#[test]
fn handoff_waits_for_stable_bounds_and_fades_only_once() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let a = RECT {
        left: 8,
        top: 8,
        right: 800,
        bottom: 600,
    };
    let b = RECT { left: 40, ..a };
    let mut h = Handoff::new(start);
    assert_eq!(h.opacity(at(0), None, a), 255);
    assert_eq!(h.opacity(at(16), Some(b), a), 255);
    assert_eq!(h.opacity(at(32), Some(a), a), 255);
    assert_eq!(h.opacity(at(48), Some(a), a), 255);
    assert_eq!(h.opacity(at(64), Some(a), a), 255);
    let mid = h.opacity(at(104), Some(a), a);
    assert!((1..255).contains(&mid));
    assert!(h.opacity(at(124), None, a) < mid);
    assert_eq!(h.opacity(at(144), Some(b), a), 0);

    let mut constrained = Handoff::new(start);
    assert_eq!(constrained.opacity(at(45), Some(b), a), 255);
    assert_eq!(constrained.opacity(at(120), Some(b), a), 255);
    assert_eq!(constrained.opacity(at(140), Some(b), a), 255);
    assert!(constrained.opacity(at(180), Some(b), a) < 255);

    let mut stalled = Handoff::new(start);
    assert_eq!(stalled.opacity(at(300), None, a), 255);
    assert_eq!(stalled.opacity(at(500), None, a), 0);

    let mut fallback = Handoff::begin(start, Id::get(ptr::null_mut()));
    assert_eq!(fallback.opacity(at(16), Some(a), a), 255);
    assert_eq!(fallback.opacity(at(64), Some(a), a), 255);
    assert_eq!(fallback.opacity(at(160), Some(a), a), 255);
    assert_eq!(fallback.opacity(at(196), Some(a), a), 255);
    assert_eq!(fallback.opacity(at(276), Some(a), a), 0);
}
#[test]
fn hidden_animation_clock_only_requests_frames_while_moving() {
    for fps in [30, 60, 120, 240] {
        let mut panel = Panel::new(false).unwrap();
        panel.set_timing(fps, 650);
        assert_eq!(panel.switch_time, Duration::from_millis(650));
        panel.area = RECT {
            left: 0,
            top: 0,
            right: 180,
            bottom: 900,
        };
        panel.extent = panel.s(GRIP);
        panel.expanded = false;
        let mut msg: MSG = unsafe { zeroed() };
        let receive =
            |msg: &mut MSG, h| unsafe { PeekMessageW(msg, h, FRAME, FRAME, PM_REMOVE) != 0 };
        let started = Instant::now();
        panel.set_expanded(true);
        let mut count = 0;
        while panel.frames.as_ref().unwrap().running() {
            assert!(started.elapsed() < Duration::from_secs(3));
            if receive(&mut msg, panel.hwnd) {
                assert!(!receive(&mut msg, panel.hwnd));
                panel.tick();
                count += 1;
            } else {
                std::thread::sleep(Duration::from_micros(300));
            }
        }
        assert!(count > 0);
        assert!(started.elapsed() >= OPEN_TIME * 9 / 10);
        assert_eq!(panel.extent, width(panel.area));
        assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
        assert!(!receive(&mut msg, panel.hwnd));
    }
}
#[test]
fn edge_reopens_hidden_previews_without_mouse_messages() {
    let mut panel = Panel::new(false).unwrap();
    let source = Panel::new(false).unwrap();
    let id = Id::get(source.hwnd);
    let src = RECT {
        left: 0,
        top: 0,
        right: 640,
        bottom: 480,
    };
    place(source.hwnd, ptr::null_mut(), src, SWP_NOZORDER);
    panel.pinned = false;
    panel.expanded = false;
    for dpi in [96, 120, 144, 192] {
        panel.dpi = dpi;
        panel.area = RECT {
            left: 2,
            top: 20,
            right: 2 + panel.s(180),
            bottom: 20 + panel.s(900),
        };
        panel.extent = panel.target_width();
        panel.position(0);
        panel.update_cards(vec![id]);
        assert!(panel.cards[0].thumb.is_none());
        let tab = panel.return_target(id).unwrap();
        assert_eq!(width(tab), panel.s(GRIP));
        let start = Instant::now();
        // 左侧副屏、底部任务栏都不能唤出主屏侧栏。
        panel.pointer_at(-1, 120, start);
        panel.pointer_at(0, panel.area.bottom, start);
        assert!(!panel.expanded);
        panel.pointer_at(0, 120, start);
        assert!(panel.expanded);
        let opening = panel.slide.as_ref().unwrap().start;
        panel.tick_at(opening + OPEN_TIME / 2);
        let middle = panel.extent;
        assert!(middle > panel.s(GRIP) && middle < width(panel.area));
        panel.pointer_at(panel.area.right - 1, 120, opening + OPEN_TIME / 2);
        assert!(panel.hide_at.is_none());
        let open = opening + OPEN_TIME;
        panel.tick_at(open);
        assert_eq!(panel.extent, width(panel.area));
        assert_eq!(width(rect(panel.hwnd)), panel.extent);
        assert!(panel.cards[0].thumb.is_some());
        assert!(width(panel.return_target(id).unwrap()) > width(tab));
        // 短暂离开再回来，旧的收起期限必须作废。
        panel.pointer_at(1000, 120, open);
        panel.pointer_at(50, 120, open + LEAVE_DELAY / 2);
        panel.pointer_at(1000, 120, open + LEAVE_DELAY);
        assert!(panel.expanded);
        panel.pointer_at(1000, 120, open + LEAVE_DELAY * 2);
        assert!(!panel.expanded);
        let closing = panel.slide.as_ref().unwrap().start;
        panel.tick_at(closing + CLOSE_TIME);
        assert_eq!(panel.extent, panel.s(GRIP));
        assert!(panel.cards[0].thumb.is_none());
        assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
    }
}
#[test]
fn overlay_shortcut_respects_lock_and_rearms_on_exit_without_motion() {
    let mut panel = Panel::new(true).unwrap();
    panel.set_motion(false);
    panel.pinned = false;
    panel.expanded = false;
    panel.area = RECT {
        left: 0,
        top: 0,
        right: 180,
        bottom: 900,
    };
    panel.extent = panel.target_width();
    let now = Instant::now();
    panel.toggle_overlay();
    panel.pointer_at(600, 120, now);
    panel.pointer_at(600, 120, now + LEAVE_DELAY * 2);
    assert!(panel.locked && panel.expanded);
    assert_eq!(panel.extent, 180);
    panel.toggle_overlay();
    panel.pointer_at(0, 120, now);
    assert!(!panel.expanded);
    panel.pointer_at(600, 120, now);
    panel.pointer_at(8, 120, now);
    assert!(panel.expanded && !panel.locked);
    assert!(panel.slide.is_none());
    assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
}
#[test]
fn hidden_sidebar_paints_both_palettes_and_hover_controls() {
    let source = Panel::new(false).unwrap();
    let mut panel = Panel::new(false).unwrap();
    panel.area = RECT {
        left: 0,
        top: 0,
        right: 180,
        bottom: 650,
    };
    panel.extent = width(panel.area);
    panel.rows = 4;
    place(panel.hwnd, ptr::null_mut(), panel.area, SWP_NOZORDER);
    let src = RECT {
        left: 0,
        top: 0,
        right: 1280,
        bottom: 800,
    };
    place(source.hwnd, ptr::null_mut(), src, SWP_NOZORDER);
    panel.update_cards(vec![Id::get(source.hwnd); 5]);
    for (c, label) in panel.cards.iter_mut().zip([
        "文件资源管理器",
        "PanTools – Visual Studio Code",
        "笔记",
        "浏览器",
        "设置",
    ]) {
        c.text = label.to_string();
    }
    panel.hover = Some(1);
    panel.set_motion(false);
    panel.animate();
    let dc = unsafe { GetDC(panel.hwnd) };
    let buffer = DoubleBuffer::new(dc, 180, 650).unwrap();
    unsafe {
        ReleaseDC(panel.hwnd, dc);
    }
    let pixel = |x, y| unsafe { GetPixel(buffer.hdc, x, y) };
    let close = panel.close_box(panel.row(1));
    for light in [false, true] {
        panel.palette = Palette::new(light);
        panel.paint(panel.hwnd, buffer.hdc);
        let top = pixel(1, 1);
        assert_ne!(top, pixel(1, 648));
        assert_eq!((top & 255) > 128, light);
        assert_eq!(pixel(close.left + 7, close.top + 14), rgb(228, 83, 78));
    }
    assert_eq!(unsafe { IsWindowVisible(panel.hwnd) }, 0);
}
#[test]
fn hidden_panel_scroll_hit_test_and_release() {
    let mut panel = Panel::new(false).unwrap();
    let h = panel.hwnd;
    let sources: Vec<_> = (0..8).map(|_| Panel::new(false).unwrap()).collect();
    let ids: Vec<_> = sources
        .iter()
        .map(|src| {
            unsafe {
                SetWindowPos(
                    src.hwnd,
                    ptr::null_mut(),
                    0,
                    0,
                    640,
                    480,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            Id::get(src.hwnd)
        })
        .collect();
    for dpi in [96, 120, 144, 192] {
        panel.dpi = dpi;
        panel.area = RECT {
            left: 0,
            top: 0,
            right: panel.s(180),
            bottom: panel.s(900),
        };
        panel.extent = width(panel.area);
        panel.reset_scroll();
        panel.update_cards(ids.clone());
        let row = panel.row(0);
        let x = row.left + panel.s(10);
        let y = row.top + panel.s(8);
        assert_eq!(panel.action_at(x, y), Some((ids[0], false)));
        assert!(panel.action_at(x, row.top - 1).is_none());
        panel.hover = Some(0);
        assert_eq!(
            panel.action_at(row.right - 2, row.bottom - 2),
            Some((ids[0], true))
        );
        panel.pressed = panel.action_at(row.right - 2, row.bottom - 2);
        panel.update_cards(ids[1..].to_vec());
        assert!(panel.pressed.is_none());
        panel.wheel(-120);
        panel.tick_at(Instant::now() + SCROLL_TIME);
        assert_eq!(panel.offset, panel.step());
        assert_eq!(panel.action_at(x, y), Some((ids[2], false)));
        assert!(panel.cards[0].thumb.is_none());
        assert_eq!(panel.cards.iter().filter(|c| c.thumb.is_some()).count(), 6);
        let slot = panel.row(4);
        let mut swapped = ids[1..].to_vec();
        swapped[4] = ids[0];
        panel.update_cards(swapped);
        assert!(same(slot, panel.row(4)));
        assert_eq!((panel.offset, panel.goal), (panel.step(), panel.step()));
        assert_eq!(panel.action_at(x, y), Some((ids[2], false)));
        assert_eq!(
            panel.action_at(x, slot.top + panel.s(8)),
            Some((ids[0], false))
        );
        panel.set_motion(false);
        panel.wheel(120);
        assert_eq!((panel.offset, panel.goal), (0, 0));
        panel.motion = true;
        panel.extent = panel.s(2);
        panel.sync();
        assert!(panel.cards.iter().all(|c| c.thumb.is_none()));
        assert!(panel.action_at(x, y).is_none());
    }
    assert_eq!(unsafe { IsWindowVisible(h) }, 0);
    drop(panel);
    assert_eq!(unsafe { IsWindow(h) }, 0);
}
#[test]
fn return_path_eases_into_the_clicked_slot_without_overshoot() {
    let from = RECT {
        left: 180,
        top: 12,
        right: 1908,
        bottom: 1020,
    };
    let to = RECT {
        left: 17,
        top: 225,
        right: 163,
        bottom: 310,
    };
    assert!(same(travel(from, to, 0.), from));
    assert!(same(travel(from, to, 1.2), to));
    assert!(ease(0.1) < 0.06 && ease(0.9) > 0.96);
    assert!((0.5..0.65).contains(&ease(0.5)));
    let mid = travel(from, to, 0.5);
    assert!(width(mid) - width(to) < width(from) - width(mid));
    let mut previous = from;
    for i in 1..=20 {
        let r = travel(from, to, i as f32 / 20.);
        assert!(r.left <= previous.left && r.left >= to.left);
        assert!(r.top >= previous.top && r.top <= to.top);
        assert!(r.right <= previous.right && r.right >= to.right);
        assert!(r.bottom <= previous.bottom && r.bottom >= to.bottom);
        previous = r;
    }
}
#[test]
fn hidden_flight_releases_overlay_when_source_closes() {
    let mut panel = Panel::new(false).unwrap();
    let source = Panel::new(false).unwrap();
    let work = monitor_info().rcWork;
    let from = RECT {
        right: work.left + 360,
        bottom: work.top + 240,
        ..work
    };
    let to = RECT {
        left: 0,
        top: 0,
        right: 144,
        bottom: 96,
    };
    place(source.hwnd, ptr::null_mut(), from, SWP_NOZORDER);
    let id = Id::get(source.hwnd);
    let flight = Flight::new(id, from, to).unwrap();
    let h = flight.hwnd;
    assert_eq!(unsafe { IsWindowVisible(h) }, 0);
    assert!(
        flight
            .thumb
            .as_ref()
            .unwrap()
            .show(to, to, flight.size, 200)
    );
    panel.returning = Some(Transition {
        id,
        start: Instant::now(),
        duration: panel.switch_time,
        flight: Some(flight),
    });
    drop(source);
    panel.tick_at(Instant::now());
    assert!(panel.returning.is_none());
    assert_eq!(unsafe { IsWindow(h) }, 0);
}
#[test]
fn partial_preview_keeps_aspect_and_clips_the_source() {
    let area = RECT {
        left: 10,
        top: -50,
        right: 210,
        bottom: 70,
    };
    let v = RECT { top: 0, ..area };
    let (d, s) = projection(area, v, SIZE { cx: 1000, cy: 500 }).unwrap();
    assert_eq!((d.left, d.top, d.right, d.bottom), (10, 0, 210, 60));
    assert_eq!((s.top, s.bottom), (200, 500));
    let side = RECT { left: 110, ..v };
    let (d, s) = projection(area, side, SIZE { cx: 1000, cy: 500 }).unwrap();
    assert_eq!((d.left, d.right, s.left, s.right), (110, 210, 500, 1000));
    assert!(projection(area, v, SIZE { cx: 0, cy: 500 }).is_none());
}
