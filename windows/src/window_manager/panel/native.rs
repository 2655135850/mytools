//! 需要真实桌面会话的侧栏集成测试，默认忽略，按开发文档手动运行。
use super::super::{Command, command, shutdown, start};
use super::*;
use crate::app::config::ToolConfig;
use std::{
    os::windows::process::CommandExt,
    process::{Child, Command as Process},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{StationsAndDesktops::*, Threading::GetCurrentThreadId};
const TEST: &str = "window_manager::panel::native::desktop_session";
const FIXTURE_COLOR: u32 = rgb(29, 119, 82);
fn pump(ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        unsafe {
            let mut msg = zeroed();
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        thread::sleep(Duration::from_millis(4));
    }
}
#[test]
#[ignore = "需要可见 DWM 桌面，使用测试色块验证侧栏背景"]
fn frosted_sidebar() {
    unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let work = monitor_info().rcWork;
        let (x, y) = (work.left + 32, work.top + 48);
        let r = RECT {
            left: x,
            top: y,
            right: x + 240,
            bottom: y + 360,
        };
        let bg = Panel::new(false).unwrap();
        place(bg.hwnd, HWND_TOPMOST, r, SWP_SHOWWINDOW);
        UpdateWindow(bg.hwnd);
        let dc = GetDC(bg.hwnd);
        let mut area = zeroed();
        GetClientRect(bg.hwnd, &mut area);
        fill_rect(dc, area, rgb(16, 30, 76));
        fill_rect(dc, RECT { top: 180, ..area }, rgb(203, 229, 246));
        ReleaseDC(bg.hwnd, dc);
        pump(80);
        assert!(glass::enabled(), "需要开启 Windows 透明效果并关闭高对比度");
        for light in [false, true] {
            let mut panel = Panel::new(light).unwrap();
            let h = panel.hwnd;
            panel.glass = Some(Glass::new(h).unwrap());
            panel.area = r;
            panel.extent = width(r);
            panel.rows = 2;
            place(h, HWND_TOPMOST, r, SWP_SHOWWINDOW);
            panel.update_cards(vec![Id::get(bg.hwnd); 2]);
            panel.cards[0].text = "文件资源管理器".into();
            panel.cards[1].text = "Visual Studio Code".into();
            panel.hover = Some(0);
            panel.sync();
            UpdateWindow(h);
            let dc = GetDC(h);
            panel.paint(h, dc);
            ReleaseDC(h, dc);
            assert!(panel.glass.is_some());
            pump(240);
            DwmFlush();
            let dc = GetDC(ptr::null_mut());
            let [top, above, below, bottom] =
                [60, 179, 180, 290].map(|v| (GetPixel(dc, x + 20, y + v) & 255) as i32);
            let close = panel.close_box(panel.row(0));
            let red = GetPixel(dc, x + close.left + 7, y + close.top + 14);
            let preview = panel.cards[0].preview;
            let blue = GetPixel(dc, x + 120, y + preview.top + 20);
            ReleaseDC(ptr::null_mut(), dc);
            // 两块底色仍可分辨，分界线已模糊，前景色不随背景淡化。
            assert!(bottom - top > 115 && top < above && below < bottom);
            assert!((above - below).abs() < 8);
            assert!(top < 60 && bottom > 140, "背景透色不足 {top}–{bottom}");
            assert_eq!(red, rgb(228, 83, 78));
            assert_eq!(blue, rgb(16, 30, 76));
        }
    }
}
#[test]
#[ignore = "需要可见的 DWM 桌面，短暂显示两块无焦点测试色块"]
fn transparent_flight() {
    unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let work = monitor_info().rcWork;
        let (x, y) = (work.left + 24, work.top + 24);
        let from = RECT {
            left: x,
            top: y,
            right: x + 176,
            bottom: y + 96,
        };
        let to = RECT {
            right: x + 12,
            bottom: y + 52,
            ..from
        };
        let fixture = Panel::new(false).unwrap();
        let sample = Panel::new(false).unwrap();
        let background = rgb(24, 38, 56);
        let source = rgb(42, 162, 126);
        for (h, color) in [(sample.hwnd, source), (fixture.hwnd, background)] {
            place(h, HWND_TOPMOST, from, SWP_SHOWWINDOW);
            UpdateWindow(h);
            let dc = GetDC(h);
            let mut area = zeroed();
            GetClientRect(h, &mut area);
            fill_rect(dc, area, color);
            if h == sample.hwnd {
                fill_rect(dc, RECT { right: 44, ..area }, rgb(0, 0, 0));
                fill_rect(dc, RECT { left: 132, ..area }, rgb(255, 255, 255));
            }
            ReleaseDC(h, dc);
        }
        let pixel = |x, y| {
            let dc = GetDC(ptr::null_mut());
            let color = GetPixel(dc, x, y);
            ReleaseDC(ptr::null_mut(), dc);
            color
        };
        let settle = || {
            pump(45);
            DwmFlush();
        };
        settle();
        assert_eq!(pixel(x + 8, y + 8), background, "未显示测试底板");
        let flight = Flight::new(Id::get(sample.hwnd), from, to).unwrap();
        assert!(flight.draw(0., false));
        settle();
        assert!((pixel(x + 16, y + 48) & 255) < 12, "预览内的纯黑内容被抠除");
        assert!((pixel(x + 160, y + 48) & 255) > 210, "预览内的白色内容丢失");
        assert!(flight.draw(0.45, false));
        settle();
        let r = travel(from, to, 0.45);
        let cx = (r.left + r.right) / 2;
        let cy = (r.top + r.bottom) / 2;
        let center = pixel(cx, cy);
        let edge = pixel(cx, r.top + 2);
        assert!(
            (center >> 8 & 255) > 100 && (center & 255) < 65,
            "预览内容未正确合成"
        );
        assert_eq!(edge, background, "预览外沿漏出底色");
        assert_eq!(pixel(x + 160, y + 48), background, "缩放后残留上一帧");
        assert!(flight.draw(0.75, false));
        settle();
        let late = travel(from, to, 0.75);
        let green =
            pixel((late.left + late.right) / 2, (late.top + late.bottom) / 2) >> 8 & 255;
        assert!((45..120).contains(&green), "预览未逐渐淡出");
        assert_eq!(pixel(cx, cy), background, "淡出时残留上一帧");
        assert!(flight.draw(1., false));
        settle();
        assert_eq!(pixel(x + 6, y + 26), background, "预览末帧未完全透明");
        drop(flight);
        ShowWindow(sample.hwnd, SW_SHOWMINNOACTIVE);
        settle();
        let incoming = Flight::new(Id::get(sample.hwnd), to, from).unwrap();
        assert!(incoming.draw(0.55, true));
        settle();
        let mid = travel(to, from, 0.55);
        let green = pixel((mid.left + mid.right) / 2, (mid.top + mid.bottom) / 2);
        assert!(
            (green >> 8 & 255) > 110,
            "最小化预览内容丢失 {green:x} {}x{}",
            incoming.size.cx,
            incoming.size.cy
        );
        assert_eq!(pixel(x + 170, y + 8), background, "展开边缘不透明");
        let start = Instant::now();
        let mut expansion = Expansion {
            motion: Transition {
                id: Id::get(sample.hwnd),
                start,
                duration: Duration::from_millis(100),
                flight: Some(incoming),
            },
            handoff: None,
        };
        let last = start + expansion.motion.duration;
        assert!(expansion.advance(last - Duration::from_millis(12)));
        assert!(expansion.handoff.is_none());
        assert!(expansion.advance(last - Duration::from_millis(6)));
        assert!(expansion.handoff.is_none(), "未覆盖目标区域前不得还原实窗");
        assert!(expansion.advance(last));
        assert!(expansion.handoff.as_ref().unwrap().restore.is_some());
        settle();
        assert_eq!(pixel(x + 88, y + 48), source);
        ShowWindow(sample.hwnd, SW_SHOWNOACTIVATE);
        place(
            sample.hwnd,
            expansion.motion.flight.as_ref().unwrap().hwnd,
            from,
            SWP_SHOWWINDOW,
        );
        UpdateWindow(sample.hwnd);
        let dc = GetDC(sample.hwnd);
        let mut area = zeroed();
        GetClientRect(sample.hwnd, &mut area);
        fill_rect(dc, area, source);
        ReleaseDC(sample.hwnd, dc);
        expansion.handoff.as_mut().unwrap().positioned = true;
        for ms in [20, 40, 60, 80, 100, 120, 140] {
            assert_eq!(
                expansion.advance(last + Duration::from_millis(ms)),
                ms < 140
            );
            settle();
            assert_eq!(pixel(x + 88, y + 48), source, "交接时露出底板 {ms}ms");
        }
        assert!(expansion.handoff.as_ref().unwrap().restore.is_none());
        drop(expansion);
        settle();
        assert_eq!(pixel(x + 88, y + 48), source, "移除预览时露出底板");
        ShowWindow(sample.hwnd, SW_HIDE);
        settle();
        assert_eq!(pixel(x + 88, y + 48), background);
    }
}
struct Fixtures(Child);
impl Drop for Fixtures {
    fn drop(&mut self) {
        shutdown();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct TestDesktop(HDESK, HDESK);
impl TestDesktop {
    fn attach(name: &str) -> Self {
        unsafe {
            let original = GetThreadDesktop(GetCurrentThreadId());
            let desktop = CreateDesktopW(
                crate::app::ui::to_wide(name).as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                DESKTOP_CREATEWINDOW
                    | DESKTOP_READOBJECTS
                    | DESKTOP_WRITEOBJECTS
                    | DESKTOP_ENUMERATE
                    | DESKTOP_HOOKCONTROL
                    | DESKTOP_CREATEMENU,
                ptr::null(),
            );
            assert!(!desktop.is_null(), "CreateDesktop {}", GetLastError());
            assert_ne!(
                SetThreadDesktop(desktop),
                0,
                "SetThreadDesktop {}",
                GetLastError()
            );
            Self(original, desktop)
        }
    }
}
impl Drop for TestDesktop {
    fn drop(&mut self) {
        unsafe {
            SetThreadDesktop(self.0);
            CloseDesktop(self.1);
        }
    }
}
#[test]
#[ignore = "在隔离的 Windows 桌面上验证双向动画、最小化、关闭与恢复"]
fn single_stage() {
    let name = format!("PanToolsTest_{}", std::process::id());
    let _desktop = TestDesktop::attach(&name);
    unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let exe = std::env::current_exe().unwrap();
        let fixtures = Fixtures(
            Process::new(&exe)
                .args(["--ignored", "--exact", TEST])
                .env("PANTOOLS_WINDOW_FIXTURE", "1")
                .env("PANTOOLS_TEST_DESKTOP", name)
                .creation_flags(0x08000000)
                .spawn()
                .unwrap(),
        );
        let find = || {
            windows()
                .into_iter()
                .filter(|&h| Id::get(h).pid == fixtures.0.id() && candidate(h).is_some())
                .collect::<Vec<_>>()
        };
        for _ in 0..100 {
            if find().len() == 5 {
                break;
            }
            pump(20);
        }
        let original = find().into_iter().map(|h| (h, rect(h))).collect::<Vec<_>>();
        assert_eq!(original.len(), 5);
        let visible = || {
            find()
                .into_iter()
                .filter(|&h| IsIconic(h) == 0)
                .collect::<Vec<_>>()
        };
        let mut cfg = ToolConfig::default();
        cfg.settings.insert(
            "include".into(),
            exe.file_name().unwrap().to_str().unwrap().into(),
        );
        cfg.settings.insert("auto_hide".into(), true.into());
        cfg.settings.insert("elevated".into(), true.into());
        cfg.settings.insert("switch_ms".into(), "560".into());
        start(&cfg).unwrap();
        pump(300);
        assert_eq!(visible().len(), 1);
        let first = visible()[0];
        let mut second = ptr::null_mut();
        with_session(|s| {
            s.panel.motion = true;
            second = s.panel.cards[1].id.hwnd;
            s.activate(Id::get(second), false);
            assert!(s.panel.returning.is_some() && s.panel.opening());
            assert_eq!(s.panel.cards[1].id.hwnd, first);
        });
        pump(240);
        assert!(visible().is_empty(), "交接期间真实窗口应已收起");
        with_session(|s| assert!(s.panel.opening()));
        let deadline = Instant::now() + Duration::from_secs(1);
        while IsIconic(second) != 0 && Instant::now() < deadline {
            pump(5);
        }
        assert_eq!(visible(), [second]);
        with_session(|s| assert!(s.panel.opening(), "实窗刚还原时必须保留末帧"));
        pump(540);
        with_session(|s| assert!(!s.panel.opening(), "交接完成应释放预览"));
        assert_eq!(visible(), [second]);
        ShowWindowAsync(second, SW_SHOWMINNOACTIVE);
        pump(220);
        with_session(|s| {
            assert_eq!(s.panel.cards.len(), 5);
            assert!(s.panel.returning.is_some());
        });
        pump(480);
        assert!(visible().is_empty(), "最小化后不得补位");
        with_session(|s| s.activate(Id::get(first), false));
        pump(110);
        with_session(|s| s.activate(Id::get(second), false));
        pump(840);
        assert_eq!(visible(), [second], "快速切换只允许最后一次激活");
        // 在还原请求已发出、预览尚未淡出时再次切换。
        with_session(|s| s.activate(Id::get(first), false));
        let deadline = Instant::now() + Duration::from_secs(1);
        while IsIconic(first) != 0 && Instant::now() < deadline {
            pump(4);
        }
        with_session(|s| {
            let expansion = s.panel.opening.as_ref().unwrap();
            assert!(expansion.handoff.is_some());
            let overlay = expansion.motion.flight.as_ref().unwrap().hwnd;
            s.activate(Id::get(second), false);
            assert_eq!(IsWindow(overlay), 0, "中断时应释放旧预览");
        });
        pump(900);
        assert_eq!(visible(), [second], "交接中断后不能再次显示旧窗口");
        // 隔离桌面没有资源管理器，模拟任务栏还原后收到的真实窗口前台通知。
        ShowWindow(first, SW_SHOWNOACTIVATE);
        with_session(|s| {
            s.refresh_for(first, false);
            assert!(s.panel.arrival.is_some());
            assert_eq!(s.panel.returning.as_ref().unwrap().id.hwnd, second);
        });
        pump(700);
        assert_eq!(visible(), [first], "外部切换后只能保留一个主窗口");
        with_session(|s| {
            assert!(s.panel.arrival.is_none());
            s.activate(Id::get(second), false);
        });
        pump(800);
        assert_eq!(visible(), [second]);
        PostMessageW(second, WM_CLOSE, 0, 0);
        pump(300);
        assert_eq!(find().len(), 4);
        assert!(visible().is_empty(), "关闭后不得补位");
        with_session(|s| {
            assert_eq!(s.panel.cards.len(), 4);
            s.panel.set_motion(false);
            s.activate(Id::get(first), false);
            assert!(!s.panel.opening());
        });
        pump(400);
        assert_eq!(visible(), [first]);
        shutdown();
        pump(350);
        assert_eq!(visible().len(), 4);
        for (h, before) in original {
            if h != second {
                assert!(same(rect(h), before), "退出时还原位置和显示状态");
            }
        }
    }
}
// 仅显式运行。进程白名单限制到测试二进制，临时申请并释放主屏工作区。
#[test]
#[ignore = "需要 Explorer、DWM 和交互式桌面"]
fn desktop_session() {
    let _desktop = std::env::var("PANTOOLS_TEST_DESKTOP")
        .ok()
        .map(|name| TestDesktop::attach(&name));
    unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = w!("PanTools.WindowManager.Test");
        if std::env::var_os("PANTOOLS_WINDOW_FIXTURE").is_some() {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hbrBackground: CreateSolidBrush(FIXTURE_COLOR),
                hInstance: module_handle(),
                lpszClassName: class,
                ..zeroed()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            for i in 0..5 {
                let h = CreateWindowExW(
                    0,
                    class,
                    crate::app::ui::to_wide(&format!("测试窗口 {}", i + 1)).as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    240 + i * 20,
                    120 + i * 10,
                    360,
                    280,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    module_handle(),
                    ptr::null(),
                );
                assert!(!h.is_null());
                ShowWindow(h, SW_SHOWNOACTIVATE);
            }
            pump(90000);
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let fixtures = Fixtures(
            Process::new(&exe)
                .args(["--ignored", "--exact", TEST])
                .env("PANTOOLS_WINDOW_FIXTURE", "1")
                .creation_flags(0x08000000)
                .spawn()
                .unwrap(),
        );
        let find = || {
            windows()
                .into_iter()
                .filter(|&h| Id::get(h).pid == fixtures.0.id() && IsWindowVisible(h) != 0)
                .collect::<Vec<_>>()
        };
        for _ in 0..100 {
            if find().len() == 5 {
                break;
            }
            pump(20)
        }
        let original: Vec<_> = find().into_iter().map(|h| (h, rect(h))).collect();
        assert_eq!(original.len(), 5);
        let work = monitor_info().rcWork;
        let mut cfg = ToolConfig::default();
        cfg.settings.insert(
            "include".into(),
            exe.file_name().unwrap().to_str().unwrap().into(),
        );
        cfg.settings.insert("count".into(), "3".into());
        cfg.settings.insert("elevated".into(), true.into());
        start(&cfg).unwrap();
        pump(300);
        let mut click = ptr::null_mut();
        with_session(|s| {
            assert!(
                s.layout.work.left > work.left,
                "registered={}, paused={}, original left={}, current left={}, foreground class={}",
                s.layout.registered,
                s.paused,
                work.left,
                s.layout.work.left,
                super::class(GetForegroundWindow())
            );
            assert_eq!(s.panel.cards.len(), 4);
            assert_eq!(
                s.panel.cards.iter().filter(|c| c.thumb.is_some()).count(),
                3
            );
            assert!(s.panel.cards.iter().all(|card| IsIconic(card.id.hwnd) != 0));
            click = s.panel.cards[0].id.hwnd;
            s.panel.wheel(-120);
        });
        pump(400);
        let mut expected = None;
        with_session(|s| {
            assert_eq!(s.panel.offset, s.panel.step());
            assert!(s.panel.cards[0].thumb.is_none());
            s.panel.reset_scroll();
            s.panel.sync();
            if std::env::var_os("PANTOOLS_INTERACTIVE").is_none() {
                s.activate(Id::get(click), false);
                if let Some(expansion) = &s.panel.opening {
                    expected = Some(expansion.motion.flight.as_ref().unwrap().to);
                }
            }
        });
        if std::env::var_os("PANTOOLS_INTERACTIVE").is_some() {
            for _ in 0..1800 {
                let mut selected = false;
                with_session(|s| selected = !s.panel.cards.iter().any(|c| c.id.hwnd == click));
                if GetForegroundWindow() == click && selected {
                    break;
                }
                pump(20)
            }
        }
        if let Some(r) = expected {
            // 靠近右上角的内容在系统还原过程中最后才到位，中心色块无法发现二次展开。
            let deadline = Instant::now() + Duration::from_secs(1);
            while IsIconic(click) != 0 && Instant::now() < deadline {
                pump(4);
            }
            let start = Instant::now();
            pump(70);
            let mut samples = Vec::new();
            let dc = GetDC(ptr::null_mut());
            while start.elapsed() < Duration::from_millis(260) {
                pump(5);
                let pixel = GetPixel(dc, r.right - 60, r.top + 96);
                samples.push((start.elapsed().as_millis(), pixel == FIXTURE_COLOR));
            }
            ReleaseDC(ptr::null_mut(), dc);
            assert!(
                !samples.is_empty() && samples.iter().all(|&(_, ok)| ok),
                "展开后再次露出底色 {samples:?}"
            );
            pump(100);
        } else {
            pump(750);
        }
        assert_eq!(
            GetForegroundWindow(),
            click,
            "当前前台类名 {}，预期 {}",
            super::class(GetForegroundWindow()),
            title(click)
        );
        with_session(|s| {
            assert!(!s.panel.cards.iter().any(|c| c.id.hwnd == click));
            assert!(frame(click).left >= s.layout.work.left);
            if let Some(expected) = expected {
                assert!(same(frame(click), expected), "展开末帧与实窗可见边界不一致");
                assert!(!s.panel.opening(), "实窗稳定后应释放预览");
            }
        });
        command(Command::Sidebar);
        pump(200);
        assert!(same(work, monitor_info().rcWork));
        command(Command::Sidebar);
        pump(200);
        with_session(|s| s.activate(s.panel.cards[0].id, true));
        pump(200);
        assert_eq!(find().len(), 4);
        shutdown();
        pump(200);
        assert!(same(work, monitor_info().rcWork));
        for (h, r) in original {
            if IsWindow(h) != 0 {
                let actual = rect(h);
                assert!(
                    same(r, actual),
                    "原坐标 {},{}，恢复后 {},{}",
                    r.left,
                    r.top,
                    actual.left,
                    actual.top
                );
            }
        }
    }
}
