use super::*;
use crate::app::{build_main_window_items, build_registry, config::AppConfig};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, GdiFlush, HGDIOBJ, RestoreDC, SaveDC, SelectObject, SetViewportOrgEx,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PRF_CLIENT, WM_PRINTCLIENT};

struct Frame {
    dc: HDC,
    bitmap: HGDIOBJ,
    previous: HGDIOBJ,
    bits: *const u8,
    w: i32,
    h: i32,
}

impl Frame {
    fn new(w: i32, h: i32) -> Self {
        unsafe {
            let dc = CreateCompatibleDC(ptr::null_mut());
            assert!(!dc.is_null());
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits = ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            assert!(!bitmap.is_null() && !bits.is_null());
            let previous = SelectObject(dc, bitmap);
            Self {
                dc,
                bitmap,
                previous,
                bits: bits.cast(),
                w,
                h,
            }
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.w * self.h * 4) as usize)
        }
    }

    fn pixels(&self, area: RECT) -> Vec<[u8; 3]> {
        let mut rgb = Vec::new();
        let bytes = self.bytes();
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let i = ((y * self.w + x) * 4) as usize;
                rgb.push([bytes[i + 2], bytes[i + 1], bytes[i]]);
            }
        }
        rgb
    }

    fn write(&self, name: &str) {
        let Some(dir) = std::env::var_os("PANTOOLS_UI_CAPTURE") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let header_size = 54u32;
        let pixels = self.bytes();
        let mut bmp = Vec::with_capacity(header_size as usize + pixels.len());
        bmp.extend(b"BM");
        bmp.extend((header_size + pixels.len() as u32).to_le_bytes());
        bmp.extend([0; 4]);
        bmp.extend(header_size.to_le_bytes());
        bmp.extend(40u32.to_le_bytes());
        bmp.extend(self.w.to_le_bytes());
        bmp.extend((-self.h).to_le_bytes());
        bmp.extend(1u16.to_le_bytes());
        bmp.extend(32u16.to_le_bytes());
        bmp.extend([0; 24]);
        bmp.extend(pixels);
        std::fs::write(dir.join(format!("{name}.bmp")), bmp).unwrap();
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}

pub(crate) fn capture_ui(name: &str, w: i32, h: i32, paint: impl FnOnce(HDC)) {
    if std::env::var_os("PANTOOLS_UI_CAPTURE").is_some() {
        let frame = Frame::new(w, h);
        paint(frame.dc);
        frame.write(name);
    }
}

fn fixture() -> MainWindowState {
    let reg = build_registry();
    let mut cfg = AppConfig::default();
    cfg.ensure_tool_defaults(&reg);
    let (items, filtered) = build_main_window_items(&reg, &cfg, "");
    ensure_created(ptr::null_mut()).unwrap();
    let (hwnd, edit) = inspect(|state| (state.hwnd, state.search_edit)).unwrap();
    let mut state = MainWindowState::new(hwnd, edit, 96);
    state.quick_hotkey =
        crate::app::hotkey::format_trigger_for_display(&cfg.app.quick_launch_hotkey);
    state.set_items(Some(items), filtered);
    state
}

fn size(state: &mut MainWindowState, dpi: u32, w: i32, h: i32) -> Layout {
    // 测试画布可以大于 Windows 运行器的工作区，不能用顶层窗口尺寸模拟目标 DPI。
    state.offscreen_client = Some((scale(w, dpi), scale(h, dpi)));
    state.dpi = dpi;
    state.fonts = FontSet::new(dpi);
    state.display = paint::DisplayFont::new(dpi);
    unsafe {
        SendMessageW(state.search_edit, WM_SETFONT, state.fonts.body as WPARAM, 0);
    }
    let edit = state.edit_position();
    unsafe {
        MoveWindow(
            state.search_edit,
            edit.left,
            edit.top,
            width(edit),
            height(edit),
            0,
        )
    };
    state.stop_motion();
    state.relayout();
    state.layout()
}

fn render(state: &mut MainWindowState, now: Instant, file: &str) -> Frame {
    use windows_sys::Win32::Graphics::Gdi::SetBkMode;
    let l = state.layout();
    let frame = Frame::new(l.w, l.h);
    state.paint(frame.dc, now);
    let edit = state.edit_position();
    unsafe {
        let saved = SaveDC(frame.dc);
        SetViewportOrgEx(frame.dc, edit.left, edit.top, ptr::null_mut::<POINT>());
        SetBkMode(frame.dc, 1);
        SendMessageW(
            state.search_edit,
            WM_PRINTCLIENT,
            frame.dc as WPARAM,
            PRF_CLIENT as LPARAM,
        );
        RestoreDC(frame.dc, saved);
    }
    if !file.is_empty() {
        frame.write(file);
    }
    frame
}

#[test]
fn native_frames_retarget_without_a_jump_and_finish_on_the_latest_page() {
    let mut state = fixture();
    let l = size(&mut state, 96, CLIENT_W, CLIENT_H);
    state.animate = true;
    let start = Instant::now();
    let overview = render(&mut state, start, "01-overview");
    state.navigate(Page::Tool(0), start);
    state.sync_timer();
    assert!(state.timer_running);

    let initial = render(&mut state, start, "");
    assert!(initial.pixels(l.pane()) == overview.pixels(l.pane()));
    let mid_time = start + Duration::from_millis(67);
    let mid = render(&mut state, mid_time, "02-opening-frame");
    assert!(mid.pixels(l.pane()) != overview.pixels(l.pane()));

    let todo = state.all_items.iter().position(|i| i.id == "todo").unwrap();
    state.navigate(Page::Tool(todo), mid_time);
    let retarget = render(&mut state, mid_time, "");
    assert!(retarget.pixels(l.pane()) == mid.pixels(l.pane()));

    let reverse_at = mid_time + Duration::from_millis(48);
    state.navigate(Page::Overview, reverse_at);
    assert_eq!(state.transition.as_ref().unwrap().direction, -1);
    render(
        &mut state,
        reverse_at + Duration::from_millis(50),
        "03-return-frame",
    );
    let next_at = reverse_at + Duration::from_millis(71);
    state.navigate(Page::Tool(todo), next_at);

    let end = next_at + PAGE_TIME;
    state.settle(end);
    state.sync_timer();
    assert_eq!(state.item(state.page).unwrap().id, "todo");
    assert!(state.transition.is_none() && !state.timer_running);
    let settled = render(&mut state, end, "04-tool-detail");
    assert!(settled.pixels(l.pane()) != retarget.pixels(l.pane()));
    assert!(settled.pixels(l.pane()).contains(&[97, 76, 197]));

    state.animate = false;
    state.navigate(Page::Overview, end);
    state.sync_timer();
    assert!(state.transition.is_none() && !state.timer_running);
    assert!(render(&mut state, end, "").pixels(l.pane()) == overview.pixels(l.pane()));
    destroy();
}

#[test]
fn tools_keep_real_actions_and_hit_targets_when_filtered_or_resized() {
    let mut state = fixture();
    state.animate = false;
    let now = Instant::now();
    assert_eq!(state.all_items.len(), 8);
    assert_eq!(
        state
            .all_items
            .iter()
            .filter(|item| item.can_launch)
            .count(),
        6
    );
    for (dpi, w, h) in [
        (96, CLIENT_W, CLIENT_H),
        (120, 760, 520),
        (144, MIN_W, MIN_H),
        (192, MIN_W, MIN_H),
    ] {
        let l = size(&mut state, dpi, w, h);
        let search = l.search();
        assert!(l.back().right < search.left && search.right < l.quick().left);
        assert_eq!((l.w, l.h), (scale(w, dpi), scale(h, dpi)));
        assert!(
            width(search) >= scale(120, dpi),
            "DPI {dpi}, client {}",
            l.w
        );
        let mut icons = Vec::new();
        for idx in state.filtered.clone() {
            state.navigate(Page::Overview, now);
            state.ensure_visible(Target::Card(idx));
            let r = state.target_rect(Target::Card(idx), l).unwrap();
            assert!(r.top >= l.pane().top && r.bottom <= l.pane().bottom);
            assert_eq!(state.hit(r.left + 2, r.top + 2), Some(Target::Card(idx)));
            let action = state.target_rect(Target::CardAction(idx), l).unwrap();
            assert_eq!(
                state.hit(action.left + 2, action.top + 2),
                Some(Target::CardAction(idx))
            );
            if state.all_items[idx].can_launch {
                assert!(
                    matches!(state.activate(Target::CardAction(idx), now), Effect::Launch(id) if id == state.all_items[idx].id)
                );
            } else {
                assert!(
                    matches!(state.activate(Target::CardAction(idx), now), Effect::Action(AppAction::OpenToolConfig(id)) if id == state.all_items[idx].id)
                );
            }
            let frame = render(&mut state, now, "");
            let x = r.left + l.s(11);
            let y = r.top + (height(r) - l.s(36)) / 2;
            let pixels = frame.pixels(rect(x, y, x + l.s(36), y + l.s(36)));
            assert!(!icons.contains(&pixels), "{}", state.all_items[idx].id);
            icons.push(pixels);
            assert!(matches!(
                state.activate(Target::Card(idx), now),
                Effect::None
            ));
            assert!(
                matches!(state.activate(Target::Settings, now), Effect::Action(AppAction::OpenToolConfig(id)) if id == state.all_items[idx].id)
            );
            if state.all_items[idx].can_launch {
                assert!(
                    matches!(state.activate(Target::Launch, now), Effect::Launch(id) if id == state.all_items[idx].id)
                );
            } else {
                assert!(state.target_rect(Target::Launch, l).is_none());
            }
        }
    }
    let l = size(&mut state, 144, MIN_W, MIN_H);
    let reg = build_registry();
    let old_data = state.all_items.as_ptr();
    state.query = "待办管理".into();
    state.set_items(None, reg.search(&state.query));
    assert_eq!(state.all_items.as_ptr(), old_data);
    assert!(matches!(
        state.handle_key(VK_RETURN, true, false, now),
        Effect::Focus(_)
    ));
    assert_eq!(state.item(state.page).unwrap().id, "todo");
    state.query.clear();
    state.set_items(None, reg.search(""));
    assert!(matches!(
        state.handle_key(VK_TAB, false, false, now),
        Effect::Focus(_)
    ));
    state.ensure_visible(Target::Settings);
    let settings = state.target_rect(Target::Settings, l).unwrap();
    assert_eq!(
        state.hit(settings.left + 1, settings.top + 1),
        Some(Target::Settings)
    );
    render(&mut state, now, "05-detail-150pct");
    assert!(matches!(
        state.activate(Target::Quick, now),
        Effect::Action(AppAction::ShowWorkspaceQuickLaunch)
    ));
    assert!(matches!(
        state.activate(Target::Core, now),
        Effect::Action(AppAction::OpenAppConfig)
    ));
    state.all_items[6].enabled = false;
    assert!(state.target_rect(Target::Launch, l).is_none());
    assert!(matches!(state.activate(Target::Launch, now), Effect::None));
    state.query = "无此工具".into();
    state.set_items(None, reg.search(&state.query));
    assert_eq!(state.page, Page::Overview);
    assert!(
        !state
            .targets()
            .iter()
            .any(|t| matches!(t, Target::Card(_) | Target::CardAction(_)))
    );
    destroy();
}
