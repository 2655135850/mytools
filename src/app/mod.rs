pub mod config;
pub mod hotkey;
pub mod module;
pub mod mouse_trigger;
pub mod theme;
pub mod tray;
pub mod ui;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW, HICON, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, TranslateMessage, WM_APP,
    WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
};

use crate::app::config::{
    AppConfig, apply_app_setting_values, apply_tool_setting_values, app_setting_specs,
    extract_app_setting_values, extract_tool_setting_values, load_or_init, resolve_config_dir,
    resolve_config_path, save_atomic, sync_auto_start, tool_setting_specs,
};
use crate::app::hotkey::{
    HotkeyAction, HotkeyManager, format_trigger_for_display, parse_hotkey, parse_trigger,
};
use crate::app::module::{LaunchContext, ModuleRegistry, SettingValue};
use crate::app::mouse_trigger::{
    TIMER_ID_RHOLD, WM_APP_MOUSE_TRIGGER, WM_APP_RHOLD_CANCEL, WM_APP_RHOLD_START,
};
use crate::app::theme::create_app_icon;
use crate::app::tray::{TrayCommand, TrayIcon, WM_TRAY_ICON};
use crate::app::ui::config_window::{self, ConfigTarget};
use crate::app::ui::main_window::{self, ToolRowItem};
use crate::app::ui::quick_launch::{self, QuickLaunchItem};
use crate::app::ui::{module_handle, show_info_message, to_wide};

const HOST_CLASS_NAME: &str = "MyToolsTrayHostWindow";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\MyTools_SingleInstance_Mutex";
const WAKEUP_MSG_NAME: &str = "MyTools_Wakeup_ShowSettings";

const WM_APP_DRAIN_ACTIONS: u32 = WM_APP + 10;

/// 跨窗口解耦动作队列，避免在嵌套 Win32 WndProc 回调中重入借用应用状态。
pub enum AppAction {
    ShowMainWindow,
    MainSearchChanged,
    OpenAppConfig,
    OpenToolConfig(String),
    ToggleQuickLaunch,
    ShowQuickLaunch,
    QuickLaunchQueryChanged,
    LaunchTool(String),
    ConfigSaved {
        target: ConfigTarget,
        values: BTreeMap<String, SettingValue>,
    },
    /// 录制快捷键期间临时暂停全局热键，避免如 Alt+Space 被全局拦截无法重新录入。
    SetHotkeyCapture(bool),
    ShowTrayMenu,
    Exit,
}

struct AppRuntime {
    host_hwnd: HWND,
    main_hwnd: HWND,
    config_hwnd: HWND,
    quick_hwnd: HWND,
    icon: HICON,
    tray: TrayIcon,
    config_dir: PathBuf,
    config_path: PathBuf,
    config: AppConfig,
    hotkeys: HotkeyManager,
    taskbar_created_msg: u32,
    wakeup_msg: u32,
}

thread_local! {
    static HOST_HWND: Cell<HWND> = const { Cell::new(ptr::null_mut()) };
    static ACTION_QUEUE: RefCell<VecDeque<AppAction>> = const { RefCell::new(VecDeque::new()) };
    // REGISTRY 在初始化后只读借用，使模块 launch() 期间弹出模态窗口也不会与 RUNTIME 可变借用冲突。
    static REGISTRY: RefCell<Option<ModuleRegistry>> = const { RefCell::new(None) };
    static RUNTIME: RefCell<Option<AppRuntime>> = const { RefCell::new(None) };
}

/// 将动作投入主消息循环异步执行。
pub fn post_action(action: AppAction) {
    ACTION_QUEUE.with(|q| q.borrow_mut().push_back(action));
    let hwnd = HOST_HWND.with(Cell::get);
    if !hwnd.is_null() {
        // SAFETY: 向有效宿主窗口投递自定义应用消息，驱动队列消费。
        unsafe {
            PostMessageW(hwnd, WM_APP_DRAIN_ACTIONS, 0, 0);
        }
    }
}

/// 主体程序启动入口：单实例检查 -> 后台托盘驻留 -> 全局热键与三套极简窗口就绪。
pub fn run() {
    enable_per_monitor_dpi();

    let wakeup_msg = register_window_msg(WAKEUP_MSG_NAME);
    let Some(_instance_guard) = acquire_single_instance(wakeup_msg) else {
        return;
    };

    let registry = build_registry();
    let config_dir = resolve_config_dir();
    let config_path = resolve_config_path();
    let (config, _load_warning) = load_or_init(&config_path, &registry);

    let icon = create_app_icon();
    let host_hwnd = match create_host_window() {
        Ok(h) => h,
        Err(err) => {
            show_info_message(ptr::null_mut(), "mytools 启动失败", &err);
            destroy_icon_safe(icon);
            return;
        }
    };
    HOST_HWND.with(|slot| slot.set(host_hwnd));

    let main_hwnd = match main_window::create(icon) {
        Ok(h) => h,
        Err(err) => {
            show_info_message(ptr::null_mut(), "mytools 启动失败", &err);
            cleanup_partial(host_hwnd, icon);
            return;
        }
    };
    let config_hwnd = match config_window::create(icon) {
        Ok(h) => h,
        Err(err) => {
            show_info_message(ptr::null_mut(), "mytools 启动失败", &err);
            cleanup_partial(host_hwnd, icon);
            return;
        }
    };
    let quick_hwnd = match quick_launch::create() {
        Ok(h) => h,
        Err(err) => {
            show_info_message(ptr::null_mut(), "mytools 启动失败", &err);
            cleanup_partial(host_hwnd, icon);
            return;
        }
    };

    let tray = TrayIcon::new(host_hwnd, icon);
    let mut hotkeys = HotkeyManager::new();
    let _hotkey_warnings = hotkeys.reload(host_hwnd, &config, &registry);
    let taskbar_created_msg = register_window_msg("TaskbarCreated");

    let (items, filtered) = build_main_window_items(&registry, &config, "");
    main_window::refresh_items(items, filtered);

    let runtime = AppRuntime {
        host_hwnd,
        main_hwnd,
        config_hwnd,
        quick_hwnd,
        icon,
        tray,
        config_dir,
        config_path,
        config,
        hotkeys,
        taskbar_created_msg,
        wakeup_msg,
    };

    REGISTRY.with(|slot| {
        *slot.borrow_mut() = Some(registry);
    });
    RUNTIME.with(|slot| {
        *slot.borrow_mut() = Some(runtime);
    });

    // 标准 Win32 消息循环：纯后台常驻，空闲时零 CPU 轮询。
    // SAFETY: 标准线程消息泵。
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    shutdown_runtime();
}

/// 内部模块统一注册入口（源码直调，个人新增工具模块时仅需在此注册一行）。
fn build_registry() -> ModuleRegistry {
    let mut registry = ModuleRegistry::new();
    registry.register(crate::screenshot::ScreenshotTool);
    registry
}

fn enable_per_monitor_dpi() {
    // SAFETY: 在创建任何窗口前启用 Per-Monitor V2 高 DPI 感知。
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn register_window_msg(name: &str) -> u32 {
    let wide = to_wide(name);
    // SAFETY: 注册自定义或系统广播消息（如 TaskbarCreated）。
    unsafe { RegisterWindowMessageW(wide.as_ptr()) }
}

struct MutexGuard(HANDLE);

impl Drop for MutexGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 进程退出时释放单实例命名互斥体句柄。
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// 确保单实例运行；若已有后台实例运行，则通知其按配置唤醒主设置窗口并退出新进程。
fn acquire_single_instance(wakeup_msg: u32) -> Option<MutexGuard> {
    let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
    // SAFETY: 创建会话级命名互斥体判断单实例。
    unsafe {
        let handle = CreateMutexW(ptr::null(), 0, mutex_name.as_ptr());
        if handle.is_null() {
            return Some(MutexGuard(ptr::null_mut()));
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let class_w = to_wide(HOST_CLASS_NAME);
            let existing = FindWindowW(class_w.as_ptr(), ptr::null());
            if !existing.is_null() && wakeup_msg != 0 {
                AllowSetForegroundWindow(ASFW_ANY);
                PostMessageW(existing, wakeup_msg, 0, 0);
            }
            CloseHandle(handle);
            return None;
        }
        Some(MutexGuard(handle))
    }
}

fn create_host_window() -> Result<HWND, String> {
    let class_w = to_wide(HOST_CLASS_NAME);
    let hinstance = module_handle();

    // SAFETY: 注册隐藏宿主窗口类并创建不可见消息窗口，承载托盘与全局热键。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(host_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_w.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建后台宿主窗口失败".to_string());
        }
        Ok(hwnd)
    }
}

fn build_main_window_items(
    registry: &ModuleRegistry,
    config: &AppConfig,
    query: &str,
) -> (Vec<ToolRowItem>, Vec<usize>) {
    let items: Vec<ToolRowItem> = registry
        .all()
        .iter()
        .map(|module| {
            let meta = module.meta();
            let cfg = config.tool_config(meta.id);
            ToolRowItem {
                id: meta.id.to_string(),
                name: meta.name.to_string(),
                description: meta.description.to_string(),
                enabled: cfg.enabled,
                quick_launch: meta.supports_quick_launch && cfg.quick_launch,
                hotkey: cfg.hotkey,
            }
        })
        .collect();
    let filtered = registry.search(query);
    (items, filtered)
}

fn build_quick_launch_items(
    registry: &ModuleRegistry,
    config: &AppConfig,
    query: &str,
) -> Vec<QuickLaunchItem> {
    registry
        .quick_launch_items(config, query)
        .into_iter()
        .filter_map(|idx| {
            let module = registry.get(idx)?;
            let meta = module.meta();
            let cfg = config.tool_config(meta.id);
            Some(QuickLaunchItem {
                id: meta.id.to_string(),
                name: meta.name.to_string(),
                description: meta.description.to_string(),
                hotkey: cfg.hotkey,
            })
        })
        .collect()
}

fn drain_actions() {
    loop {
        let next = ACTION_QUEUE.with(|q| q.borrow_mut().pop_front());
        let Some(action) = next else {
            break;
        };
        execute_action(action);
    }
}

fn execute_action(action: AppAction) {
    match action {
        AppAction::ShowMainWindow => {
            refresh_main_window();
            main_window::show_and_focus();
        }
        AppAction::MainSearchChanged => {
            refresh_main_window();
        }
        AppAction::OpenAppConfig => {
            let payload = RUNTIME.with(|slot| {
                slot.borrow().as_ref().map(|rt| {
                    let specs = app_setting_specs(&rt.config_path);
                    let values = extract_app_setting_values(&rt.config.app, &rt.config_path);
                    (specs, values)
                })
            });
            if let Some((specs, values)) = payload {
                config_window::open(
                    ConfigTarget::AppCore,
                    "App 本体设置 · mytools",
                    "App 本体设置",
                    "基础驻留行为、全局快捷键与唯一配置目录",
                    specs,
                    values,
                );
            }
        }
        AppAction::OpenToolConfig(tool_id) => {
            let cfg_opt = RUNTIME.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|rt| rt.config.tool_config(&tool_id))
            });
            let payload = cfg_opt.and_then(|cfg| {
                REGISTRY.with(|reg_slot| {
                    let guard = reg_slot.borrow();
                    let reg = guard.as_ref()?;
                    let module = reg.find_by_id(&tool_id)?;
                    let meta = module.meta();
                    let specs = tool_setting_specs(&meta, module.setting_specs());
                    let values = extract_tool_setting_values(&cfg, &specs);
                    Some((meta, specs, values))
                })
            });
            if let Some((meta, specs, values)) = payload {
                config_window::open(
                    ConfigTarget::Tool(meta.id.to_string()),
                    &format!("{} · 配置", meta.name),
                    meta.name,
                    meta.description,
                    specs,
                    values,
                );
            }
        }
        AppAction::ToggleQuickLaunch => {
            if quick_launch::is_visible() {
                quick_launch::hide();
            } else {
                execute_action(AppAction::ShowQuickLaunch);
            }
        }
        AppAction::ShowQuickLaunch => {
            let config_opt = RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.config.clone()));
            let items = config_opt.and_then(|cfg| {
                REGISTRY.with(|reg_slot| {
                    reg_slot
                        .borrow()
                        .as_ref()
                        .map(|reg| build_quick_launch_items(reg, &cfg, ""))
                })
            });
            if let Some(items) = items {
                quick_launch::open_with_items(items);
            }
        }
        AppAction::QuickLaunchQueryChanged => {
            let query = quick_launch::current_query();
            let config_opt = RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.config.clone()));
            let items = config_opt.and_then(|cfg| {
                REGISTRY.with(|reg_slot| {
                    reg_slot
                        .borrow()
                        .as_ref()
                        .map(|reg| build_quick_launch_items(reg, &cfg, &query))
                })
            });
            if let Some(items) = items {
                quick_launch::update_filtered_items(items);
            }
        }
        AppAction::LaunchTool(tool_id) => {
            // 先取出配置副本并释放 RUNTIME 借用，再只读借用 REGISTRY 执行模块，防止模态窗口重入。
            let snap = RUNTIME.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|rt| (rt.config.tool_config(&tool_id), rt.config_dir.clone()))
            });
            let Some((tool_cfg, config_dir)) = snap else {
                return;
            };
            if !tool_cfg.enabled {
                return;
            }
            let launch_res = REGISTRY.with(|reg_slot| {
                let guard = reg_slot.borrow();
                let Some(reg) = guard.as_ref() else {
                    return Ok(());
                };
                let Some(module) = reg.find_by_id(&tool_id) else {
                    return Err(format!("未找到内部模块：{tool_id}"));
                };
                let ctx = LaunchContext {
                    owner_hwnd: 0,
                    tool_config: &tool_cfg,
                    config_dir: &config_dir,
                };
                module.launch(&ctx)
            });
            if let Err(err) = launch_res {
                show_info_message(main_window::hwnd(), "mytools · 启动模块失败", &err);
            }
        }
        AppAction::ConfigSaved { target, values } => {
            handle_config_save(target, values);
        }
        AppAction::SetHotkeyCapture(capturing) => {
            if capturing {
                RUNTIME.with(|slot| {
                    if let Some(rt) = slot.borrow_mut().as_mut() {
                        rt.hotkeys.unregister_all(rt.host_hwnd);
                    }
                });
            } else {
                REGISTRY.with(|reg_slot| {
                    if let Some(registry) = reg_slot.borrow().as_ref() {
                        RUNTIME.with(|slot| {
                            if let Some(rt) = slot.borrow_mut().as_mut() {
                                let _ = rt.hotkeys.reload(rt.host_hwnd, &rt.config, registry);
                            }
                        });
                    }
                });
            }
        }
        AppAction::ShowTrayMenu => {
            let menu_ctx = RUNTIME.with(|slot| {
                slot.borrow().as_ref().map(|rt| {
                    (
                        rt.host_hwnd,
                        format_trigger_for_display(&rt.config.app.main_window_hotkey),
                        format_trigger_for_display(&rt.config.app.quick_launch_hotkey),
                    )
                })
            });
            if let Some((host_hwnd, main_hint, quick_hint)) = menu_ctx
                && let Some(cmd) = TrayIcon::show_context_menu(host_hwnd, &main_hint, &quick_hint)
            {
                match cmd {
                    TrayCommand::OpenSettings => post_action(AppAction::ShowMainWindow),
                    TrayCommand::OpenQuickLaunch => post_action(AppAction::ShowQuickLaunch),
                    TrayCommand::Exit => post_action(AppAction::Exit),
                }
            }
        }
        AppAction::Exit => {
            // SAFETY: 退出 Win32 主消息循环，后续在 shutdown_runtime 中统一清理资源。
            unsafe {
                PostQuitMessage(0);
            }
        }
    }
}

fn refresh_main_window() {
    let query = main_window::current_query();
    let cfg_opt = RUNTIME.with(|slot| slot.borrow().as_ref().map(|rt| rt.config.clone()));
    let data = cfg_opt.and_then(|cfg| {
        REGISTRY.with(|reg_slot| {
            reg_slot
                .borrow()
                .as_ref()
                .map(|reg| build_main_window_items(reg, &cfg, &query))
        })
    });
    if let Some((items, filtered)) = data {
        main_window::refresh_items(items, filtered);
    }
}

fn handle_config_save(target: ConfigTarget, values: BTreeMap<String, SettingValue>) {
    // 1. 先按目标类型校验热键/触发键合法性（App 本体支持鼠标触发，工具启动快捷键要求组合键）
    let allow_mouse = matches!(target, ConfigTarget::AppCore);
    for value in values.values() {
        if let SettingValue::Hotkey(hk) = value {
            let check = if allow_mouse {
                parse_trigger(hk).map(|_| ())
            } else {
                parse_hotkey(hk).map(|_| ())
            };
            if let Err(err) = check {
                config_window::set_status(Some((err, true)));
                return;
            }
        }
    }

    let result = REGISTRY.with(|reg_slot| {
        let reg_guard = reg_slot.borrow();
        let Some(registry) = reg_guard.as_ref() else {
            return Err("模块注册表未初始化".to_string());
        };

        RUNTIME.with(|slot| {
            let mut guard = slot.borrow_mut();
            let Some(rt) = guard.as_mut() else {
                return Err("运行态未初始化".to_string());
            };

            let mut next_config = rt.config.clone();
            let mut need_sync_auto_start = None;

            match &target {
                ConfigTarget::AppCore => {
                    apply_app_setting_values(&mut next_config.app, &values);
                    if next_config.app.auto_start != rt.config.app.auto_start {
                        need_sync_auto_start = Some(next_config.app.auto_start);
                    }
                }
                ConfigTarget::Tool(tool_id) => {
                    let Some(module) = registry.find_by_id(tool_id) else {
                        return Err(format!("模块不存在：{tool_id}"));
                    };
                    let supports_ql = module.meta().supports_quick_launch;
                    let entry = next_config.tools.entry(tool_id.clone()).or_default();
                    apply_tool_setting_values(entry, &values, supports_ql);
                }
            }

            if let Some(auto_start) = need_sync_auto_start {
                sync_auto_start(auto_start)?;
            }

            save_atomic(&rt.config_path, &next_config)?;
            rt.config = next_config;
            let warnings = rt.hotkeys.reload(rt.host_hwnd, &rt.config, registry);
            Ok(warnings)
        })
    });

    refresh_main_window();

    match result {
        Ok(warnings) if warnings.is_empty() => {
            config_window::hide();
        }
        Ok(warnings) => {
            config_window::set_status(Some((format!("已保存，但{}", warnings[0]), true)));
        }
        Err(err) => {
            config_window::set_status(Some((err, true)));
        }
    }
}

fn cleanup_partial(host_hwnd: HWND, icon: HICON) {
    // SAFETY: 启动中途失败时释放已创建的宿主窗口与图标。
    unsafe {
        if !host_hwnd.is_null() {
            DestroyWindow(host_hwnd);
        }
    }
    destroy_icon_safe(icon);
}

fn destroy_icon_safe(icon: HICON) {
    if !icon.is_null() {
        // SAFETY: 释放程序内合成的图标句柄。
        unsafe {
            DestroyIcon(icon);
        }
    }
}

fn shutdown_runtime() {
    crate::screenshot::close_if_active();
    let rt_opt = RUNTIME.with(|slot| slot.borrow_mut().take());
    if let Some(mut rt) = rt_opt {
        rt.hotkeys.unregister_all(rt.host_hwnd);
        rt.tray.remove();
        // SAFETY: 销毁所有子窗口及隐藏宿主窗口并释放程序图标。
        unsafe {
            if !rt.quick_hwnd.is_null() {
                DestroyWindow(rt.quick_hwnd);
            }
            if !rt.config_hwnd.is_null() {
                DestroyWindow(rt.config_hwnd);
            }
            if !rt.main_hwnd.is_null() {
                DestroyWindow(rt.main_hwnd);
            }
            if !rt.host_hwnd.is_null() {
                DestroyWindow(rt.host_hwnd);
            }
        }
        quick_launch::destroy_state();
        config_window::destroy_state();
        main_window::destroy_state();
        destroy_icon_safe(rt.icon);
    }
    REGISTRY.with(|slot| {
        *slot.borrow_mut() = None;
    });
    HOST_HWND.with(|slot| slot.set(ptr::null_mut()));
}

fn dispatch_trigger_id(id: i32) {
    let action = RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|rt| rt.hotkeys.resolve(id).cloned())
    });
    if let Some(hk_action) = action {
        match hk_action {
            HotkeyAction::ShowMainWindow => post_action(AppAction::ShowMainWindow),
            HotkeyAction::QuickLaunch => post_action(AppAction::ToggleQuickLaunch),
            HotkeyAction::LaunchTool(tool_id) => post_action(AppAction::LaunchTool(tool_id)),
        }
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_DRAIN_ACTIONS => {
            drain_actions();
            0
        }
        WM_TRAY_ICON => {
            let mouse_event = (lparam & 0xFFFF) as u32;
            match mouse_event {
                WM_LBUTTONDBLCLK => post_action(AppAction::ShowMainWindow),
                WM_RBUTTONUP | WM_CONTEXTMENU => post_action(AppAction::ShowTrayMenu),
                _ => {}
            }
            0
        }
        WM_HOTKEY | WM_APP_MOUSE_TRIGGER => {
            let id = wparam as i32;
            dispatch_trigger_id(id);
            0
        }
        WM_APP_RHOLD_START => {
            mouse_trigger::on_host_rhold_start(hwnd);
            0
        }
        WM_APP_RHOLD_CANCEL => {
            mouse_trigger::on_host_rhold_cancel(hwnd);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ID_RHOLD {
                if let Some(id) = mouse_trigger::on_host_rhold_timer(hwnd) {
                    dispatch_trigger_id(id);
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => {
            // 处理资源管理器重启（TaskbarCreated）与二次启动单实例唤醒消息
            let (is_taskbar_created, is_wakeup) = RUNTIME.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|rt| {
                        let tb = rt.taskbar_created_msg != 0 && msg == rt.taskbar_created_msg;
                        let wk = rt.wakeup_msg != 0
                            && msg == rt.wakeup_msg
                            && rt.config.app.show_settings_on_relaunch;
                        (tb, wk)
                    })
                    .unwrap_or((false, false))
            });
            if is_taskbar_created {
                RUNTIME.with(|slot| {
                    if let Some(rt) = slot.borrow_mut().as_mut() {
                        rt.tray.add();
                    }
                });
                return 0;
            }
            if is_wakeup {
                post_action(AppAction::ShowMainWindow);
                return 0;
            }
            // SAFETY: 默认消息处理。
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
