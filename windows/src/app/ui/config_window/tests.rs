//! 统一配置窗口的加载、录制、保存和密钥遮蔽测试。
use super::*;
use crate::app::config::{
    CoreSettings, app_setting_specs, apply_app_setting_values, extract_app_setting_values,
};
use crate::app::module::ToolModule;
use crate::app::startup::Registration;
use windows_sys::Win32::UI::WindowsAndMessaging::{ES_PASSWORD, GWL_STYLE, GetWindowLongW};

const CONFIG_FILE: &str = r"C:\Users\Example\.PanTools\config.json";
const DATA_FILE: &str = r"C:\Users\Example\.PanTools\tasks.json";

#[test]
fn tool_settings_tab_order_keeps_native_inputs_and_custom_controls() {
    let registry = crate::app::build_registry();
    let assistant = registry.find_by_id("ai").unwrap();
    let meta = assistant.meta();
    let mut cfg = crate::app::config::AppConfig::default();
    cfg.ensure_tool_defaults(&registry);
    let specs = assistant.config_specs();
    let values = crate::app::config::extract_tool_setting_values(&cfg.tool_config(meta.id), &specs);
    ensure_created(ptr::null_mut()).unwrap();
    CONFIG_STATE.with_borrow_mut(|slot| {
        let state = slot.as_mut().unwrap();
        state.load(ConfigTarget::Tool(meta.id.into()), meta.name.into(), meta.description.into(), specs, values);
        assert_eq!(state.tab_focus(false), state.hwnd);
        assert_eq!(state.key_focus, HoverTarget::RowPrimary(0));
        assert_eq!(state.tab_focus(true), state.hwnd);
        assert_eq!(state.key_focus, HoverTarget::SaveBtn);
        let (w, h) = state.client_size();
        crate::app::ui::main_window::capture_ui("06-tool-settings", w, h, |dc| state.paint(dc));

        let mut visited_edit = false;
        for _ in 0..state.specs.len() * 2 + 3 {
            let hwnd = state.tab_focus(false);
            if hwnd != state.hwnd {
                visited_edit = true;
                let rc = state.key_target_rect(state.key_focus).unwrap();
                let vp = state.body_viewport();
                assert!(rc.top >= vp.top && rc.bottom <= vp.bottom);
            }
        }
        assert!(visited_edit);
    });
    destroy();
}

fn load_core(settings: &CoreSettings, startup: Option<Registration>) {
    ensure_created(ptr::null_mut()).unwrap();
    let path = Path::new(CONFIG_FILE);
    let data = Path::new(DATA_FILE);
    CONFIG_STATE.with_borrow_mut(|slot| {
        slot.as_mut().unwrap().load(
            ConfigTarget::AppCore,
            "App 本体设置".into(),
            String::new(),
            app_setting_specs(path, data, startup),
            extract_app_setting_values(settings, path, data, startup),
        );
    });
}

#[test]
fn core_path_buttons_target_distinct_files_in_the_same_directory() {
    load_core(&CoreSettings::default(), Some(Registration::Current));
    CONFIG_STATE.with_borrow_mut(|slot| {
        let state = slot.as_mut().unwrap();
        assert_eq!(state.specs.len(), 6);
        assert_eq!(state.values["auto_start"], SettingValue::Bool(true));
        let viewport = state.body_viewport();
        state.scroll_y = state.max_scroll();
        let (rows, _) = state.compute_rows();
        assert!(rows[4].primary_ctrl.bottom < rows[5].primary_ctrl.top);
        assert_eq!(rows[4].primary_ctrl.left, rows[5].primary_ctrl.left);
        assert!(rows[5].row_rect.bottom <= viewport.bottom);
        for (idx, key, file) in [(4, "config_path", CONFIG_FILE), (5, "data_path", DATA_FILE)] {
            assert_eq!(state.specs[idx].key, key);
            let button = rows[idx].primary_ctrl;
            assert!(rows[idx].secondary_ctrl.unwrap().right < button.left);
            let hit = state.hit_test(button.left + 5, button.top + 5);
            assert_eq!(hit, HoverTarget::RowPrimary(idx));
            assert_eq!(state.path_target(idx).as_deref(), Some(Path::new(file)));
        }
        state.load(
            ConfigTarget::Tool("test".into()),
            String::new(),
            String::new(),
            Vec::new(),
            BTreeMap::new(),
        );
        assert_eq!(state.client_size().1, scale(CLIENT_H, state.dpi));
        assert_eq!(state.scroll_y, 0);
    });
    destroy();
}

#[test]
fn core_startup_toggle_ends_recording_and_reset_restores_defaults() {
    let settings = CoreSettings::default();
    load_core(&settings, Some(Registration::Off));
    let (hwnd, hotkey, toggle, reset) = CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        let (rows, _) = state.compute_rows();
        (
            state.hwnd,
            rows[1].primary_ctrl,
            rows[0].primary_ctrl,
            state.footer_buttons().0,
        )
    });
    let click = |rect: RECT| {
        let pt = (rect.left + 5) | ((rect.top + 5) << 16);
        unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pt as isize) };
    };
    click(hotkey);
    CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        assert_eq!(state.recording_key.as_deref(), Some("main_window_hotkey"));
        assert!(state.recording_allow_mouse && state.status_message.is_some());
    });
    click(toggle);
    CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        assert!(state.recording_key.is_none() && state.status_message.is_none());
        assert!(!state.recording_allow_mouse && state.recording_rdown_mods.is_none());
        assert_eq!(state.collect_values_with_edits()["auto_start"], SettingValue::Bool(true));
    });
    click(reset);
    CONFIG_STATE.with_borrow(|slot| {
        let values = slot.as_ref().unwrap().collect_values_with_edits();
        assert_eq!(values.len(), 6);
        assert_eq!(values["auto_start"], SettingValue::Bool(false));
        assert_eq!(
            values["config_path"],
            SettingValue::ReadOnlyPath(CONFIG_FILE.into())
        );
        assert_eq!(values["data_path"], SettingValue::ReadOnlyPath(DATA_FILE.into()));
        assert_eq!(values["show_settings_on_relaunch"], SettingValue::Bool(true));
        assert!(values.contains_key("main_window_hotkey"));
        assert!(values.contains_key("quick_launch_hotkey"));
    });
    destroy();
}

#[test]
fn core_records_keyboard_and_both_side_buttons_before_save() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F9;

    let mut settings = CoreSettings::default();
    load_core(&settings, None);
    let (hwnd, main, quick, reset, save) = CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        let (rows, _) = state.compute_rows();
        let disabled = rows[0].primary_ctrl;
        assert_eq!(state.hit_test(disabled.left + 5, disabled.top + 5), HoverTarget::None);
        (
            state.hwnd,
            rows[1].primary_ctrl,
            rows[2].primary_ctrl,
            state.footer_buttons().0,
            state.footer_buttons().2,
        )
    });
    let click = |rect: RECT| {
        let pt = (rect.left + 5) | ((rect.top + 5) << 16);
        unsafe { SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pt as isize) };
    };
    let next = || crate::app::ACTION_QUEUE.with_borrow_mut(|q| q.pop_front());
    click(reset);
    for (rect, message, param, expected) in [
        (main, WM_KEYDOWN, VK_F9 as usize, "F9"),
        (quick, WM_XBUTTONDOWN, 1 << 16, "MouseX1"),
        (quick, WM_XBUTTONDOWN, 2 << 16, "MouseX2"),
    ] {
        click(rect);
        assert!(matches!(next(), Some(AppAction::SetHotkeyCapture(true))));
        // 只向隐藏的配置窗口发消息，不合成系统输入，也不占用真实按键。
        unsafe { SendMessageW(hwnd, message, param, 0) };
        assert!(matches!(next(), Some(AppAction::SetHotkeyCapture(false))));
        CONFIG_STATE.with_borrow(|slot| {
            let state = slot.as_ref().unwrap();
            assert!(state.recording_key.is_none() && state.status_message.is_none());
            apply_app_setting_values(&mut settings, &state.collect_values_with_edits());
            assert!(settings.main_window_hotkey.ends_with("F9"));
            if message == WM_XBUTTONDOWN {
                assert!(settings.quick_launch_hotkey.ends_with(expected));
            }
        });
    }
    click(save);
    let Some(AppAction::ConfigSaved {
        target: ConfigTarget::AppCore,
        values,
    }) = next() else {
        panic!("未收到本体设置保存请求");
    };
    assert!(!values.contains_key("auto_start"));
    assert_eq!(
        values,
        extract_app_setting_values(&settings, Path::new(CONFIG_FILE), Path::new(DATA_FILE), None)
    );
    destroy();
}

#[test]
fn hidden_ai_window_masks_secrets_and_clears_edits_on_close() {
    ensure_created(ptr::null_mut()).unwrap();
    let specs = crate::ai::Assistant.config_specs();
    let values = specs
        .iter()
        .map(|s| (s.key.to_string(), s.default.clone()))
        .collect();
    CONFIG_STATE.with_borrow_mut(|slot| {
        let state = slot.as_mut().unwrap();
        state.load(
            ConfigTarget::Tool("ai".into()),
            "AI 助手".into(),
            String::new(),
            specs,
            values,
        );
        assert_eq!(state.text_edits.len(), 4);
        for key in ["openai_key", "deepseek_key"] {
            let edit = state.text_edits[key];
            assert_ne!(unsafe { GetWindowLongW(edit, GWL_STYLE) } & ES_PASSWORD, 0);
            set_window_text(edit, "dummy-text");
        }
        state.scroll_y = state.max_scroll();
        state.sync_text_edit_positions();
        assert_eq!(
            state.collect_values_with_edits()["openai_key"],
            SettingValue::Text("dummy-text".into())
        );
    });
    let edit = CONFIG_STATE.with_borrow(|slot| slot.as_ref().unwrap().text_edits["openai_key"]);
    destroy();
    assert_eq!(unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(edit) }, 0);
    CONFIG_STATE.with_borrow(|slot| assert!(slot.is_none()));
}

#[test]
fn editable_lists_refresh_independently_and_keep_manual_input() {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CB_SETCURSEL, DispatchMessageW, PM_REMOVE, PeekMessageW,
    };

    ensure_created(ptr::null_mut()).unwrap();
    let mut specs = crate::ai::Assistant.config_specs();
    for spec in &mut specs {
        if let SettingKind::EditableSelect { fetch, .. } = &mut spec.kind {
            *fetch = |key| match key {
                ChoiceKey::Entered(value) if value == "first-key" => Ok(vec!["first".into()]),
                ChoiceKey::Entered(value) if value == "second-key" => {
                    Ok(vec!["second".into(), "other".into()])
                }
                _ => Err("无有效密钥".into()),
            };
        }
    }
    let values = specs
        .iter()
        .map(|s| (s.key.to_string(), s.default.clone()))
        .collect();
    let (hwnd, a, b, first, second, key, button) = CONFIG_STATE.with_borrow_mut(|slot| {
        let state = slot.as_mut().unwrap();
        state.load(
            ConfigTarget::Tool("ai".into()),
            "AI".into(),
            String::new(),
            specs,
            values,
        );
        state.scroll_y = state.max_scroll();
        state.sync_text_edit_positions();
        let a = state
            .specs
            .iter()
            .position(|s| s.key == "deepseek_model")
            .unwrap();
        let b = state
            .specs
            .iter()
            .position(|s| s.key == "openai_model")
            .unwrap();
        let rows = state.compute_rows().0;
        let button = rows[b].secondary_ctrl.unwrap();
        assert!(button.left > rows[b].primary_ctrl.right);
        assert_eq!(
            state.hit_test(button.left + 1, button.top + 1),
            HoverTarget::RowSecondary(b)
        );
        set_window_text(state.text_edits["deepseek_key"], "first-key");
        set_window_text(state.text_edits["openai_key"], "second-key");
        (
            state.hwnd,
            a,
            b,
            state.text_edits["deepseek_model"],
            state.text_edits["openai_model"],
            state.text_edits["openai_key"],
            button,
        )
    });
    let count = |combo| unsafe { SendMessageW(combo, CB_GETCOUNT, 0, 0) };
    let click = || unsafe {
        let pt = (button.left + 5) | ((button.top + 5) << 16);
        SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pt as isize);
    };
    let wait = || unsafe {
        let start = Instant::now();
        let mut msg = std::mem::zeroed();
        while CONFIG_STATE.with_borrow(|slot| {
            slot.as_ref()
                .unwrap()
                .choices
                .values()
                .any(choices::Choices::busy)
        }) {
            assert!(start.elapsed() < Duration::from_secs(3));
            while PeekMessageW(&mut msg, hwnd, choices::READY, choices::READY, PM_REMOVE) != 0 {
                DispatchMessageW(&msg);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    assert_eq!(get_window_text(second), "gpt-5-mini");
    set_window_text(second, "custom-model");
    unsafe {
        SendMessageW(
            hwnd,
            WM_COMMAND,
            (CBN_DROPDOWN as usize) << 16,
            first as isize,
        );
    }
    click();
    wait();
    assert_eq!((count(first), count(second)), (1, 2));
    assert_eq!(get_window_text(second), "custom-model");
    CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        assert!(
            state.choices[&b]
                .hint
                .as_ref()
                .unwrap()
                .0
                .contains("不在列表中")
        );
        unsafe {
            let screen = windows_sys::Win32::Graphics::Gdi::GetDC(ptr::null_mut());
            let (width, height) = state.client_size();
            let canvas = DoubleBuffer::new(screen, width, height).unwrap();
            windows_sys::Win32::Graphics::Gdi::ReleaseDC(ptr::null_mut(), screen);
            state.paint(canvas.hdc);
        }
    });
    unsafe {
        SendMessageW(second, CB_SETCURSEL, 1, 0);
    }
    CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        assert_eq!(
            state.collect_values_with_edits()["openai_model"],
            SettingValue::Text("other".into())
        );
        assert!(
            state.choices[&a]
                .hint
                .as_ref()
                .is_some_and(|(_, error)| !*error)
        );
    });
    click();
    set_window_text(key, "");
    unsafe {
        SendMessageW(hwnd, choices::READY, b, 0);
    }
    assert_eq!((count(first), count(second)), (1, 0));
    assert_eq!(get_window_text(second), "other");
    click();
    wait();
    CONFIG_STATE.with_borrow(|slot| {
        let state = slot.as_ref().unwrap();
        assert!(
            state.choices[&b]
                .hint
                .as_ref()
                .is_some_and(|(_, error)| *error)
        );
    });
    assert_eq!(get_window_text(second), "other");
    destroy();
    CONFIG_STATE.with_borrow(|slot| assert!(slot.is_none()));
}
