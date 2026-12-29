pub mod clipboard;
pub mod config;
mod elevation;
pub(crate) use elevation::is_admin;
pub mod hotkey;
pub mod module;
pub mod mouse_trigger;
mod startup;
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
use windows_sys::Win32::System::Threading::{CreateMutexExW, SYNCHRONIZATION_SYNCHRONIZE};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW, HICON, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, TranslateMessage, WM_APP,
    WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
    GetWindowThreadProcessId, WM_CLOSE, WM_DESTROY, WM_TIMECHANGE, WM_POWERBROADCAST,
    MSGFLT_ALLOW, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
};

use crate::app::config::{
    AppConfig, apply_app_setting_values, apply_tool_setting_values, app_setting_specs,
    extract_app_setting_values, extract_tool_setting_values, load_or_init, resolve_user_dir,
    CONFIG_FILE_NAME, save_atomic, sync_startup_change,
};
use crate::app::hotkey::{
    HotkeyAction, HotkeyManager, format_trigger_for_display, parse_trigger,
};
use crate::app::module::{LaunchContext, ModuleRegistry, SettingValue};
use crate::app::mouse_trigger::WM_APP_MOUSE_TRIGGER;
use crate::app::startup::Launch;
use crate::app::theme::create_app_icon;
use crate::app::tray::{TrayCommand, TrayIcon, WM_TRAY_ICON};
use crate::app::ui::config_window::{self, ConfigTarget};
use crate::app::ui::main_window::{self, ToolRowItem};
use crate::app::ui::quick_launch::{self, QuickLaunchItem};
use crate::app::ui::{module_handle, show_info_message, to_wide};

const HOST_CLASS_NAME: &str = "PanToolsTrayHostWindow";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\PanTools_SingleInstance_Mutex";
const WAKEUP_MSG_NAME: &str = "PanTools_Wakeup_ShowSettings";
/// 程序版本取自 Cargo.toml，与 EXE 版本资源同源。
pub const VERSION_LABEL: &str = concat!("v", env!("CARGO_PKG_VERSION"));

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
    LaunchTool(String, Option<(i32, i32)>),
    TodoSelection,
    LanSend,
    TodoReminder,
    Ai(crate::ai::Request),
    ConfigSaved {
        target: ConfigTarget,
        values: BTreeMap<String, SettingValue>,
    },
    /// 录制快捷键期间临时暂停全局热键，避免如 Alt+Space 被全局拦截无法重新录入。
    SetHotkeyCapture(bool),
    RestoreBackground,
    ShowTrayMenu,
    Exit,
}

struct AppRuntime {
    host_hwnd: HWND,
    icon: HICON,
    tray: TrayIcon,
    config_dir: PathBuf,
    config_path: PathBuf,
    config: AppConfig,
    startup: Option<startup::Registration>,
    load_warning: Option<String>,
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

/// 仅管理员实例建立托盘宿主并注册触发器，交互窗口在首次打开时创建。
pub fn run() {
    enable_per_monitor_dpi();

    let wakeup_msg = register_window_msg(WAKEUP_MSG_NAME);
    let launch = Launch::from_arg(std::env::args_os().nth(1).as_deref());
    let _instance_guard = match begin_launch(
        SINGLE_INSTANCE_MUTEX,
        wakeup_msg,
        launch,
        elevation::is_admin(),
        elevation::request,
    ) {
        Ok(Some(guard)) => guard,
        Ok(None) => return,
        Err(err) => {
            show_info_message(ptr::null_mut(), "PanTools", &err);
            return;
        }
    };

    let registry = build_registry();
    let config_dir = match resolve_user_dir() {
        Ok(dir) => dir,
        Err(err) => {
            show_info_message(ptr::null_mut(), "PanTools 用户目录", &err);
            return;
        }
    };
    let config_path = config_dir.join(CONFIG_FILE_NAME);
    let (config, load_warning) = load_or_init(&config_path, &registry);

    let icon = create_app_icon();
    let host_hwnd = match create_host_window() {
        Ok(h) => h,
        Err(err) => {
            show_info_message(ptr::null_mut(), "PanTools 启动失败", &err);
            destroy_icon_safe(icon);
            return;
        }
    };
    HOST_HWND.with(|slot| slot.set(host_hwnd));

    let taskbar_created_msg = register_window_msg("TaskbarCreated");
    // 仅接收普通权限副本的唤醒和资源管理器重建通知。两者均不读取消息参数。
    for msg in [wakeup_msg, taskbar_created_msg] {
        if msg != 0 {
            unsafe { ChangeWindowMessageFilterEx(host_hwnd, msg, MSGFLT_ALLOW, ptr::null_mut()) };
        }
    }
    let tray = TrayIcon::new(host_hwnd, icon);
    let mut hotkeys = HotkeyManager::new();
    hotkeys.reload(host_hwnd, &config, &registry);
    crate::clipboard_history::configure(host_hwnd, &config.tool_config("clipboard_history"));

    let runtime = AppRuntime {
        host_hwnd,
        icon,
        tray,
        config_dir,
        config_path,
        config,
        startup: None,
        load_warning,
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
    configure_todo();
    crate::window_manager::configure(true);
    sync_window_keys();

    // 工具窗口按需创建，后台工作由事件和按需启用的计时器唤醒。
    // SAFETY: 标准线程消息泵。
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            if ui::select::filter(&msg)
                || crate::todo::handle_key(&msg)
                || crate::lan_transfer::handle_key(&msg)
            {
                continue;
            }
            if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN
                && (crate::ai::handle_key(msg.hwnd, msg.wParam as u16)
                    || crate::file_search::handle_key(msg.hwnd, msg.wParam as u16))
            {
                continue;
            }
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
    registry.register(crate::mouse_actions::MouseActions);
    registry.register(crate::ai::Assistant);
    registry.register(crate::clipboard_history::ClipboardHistory);
    registry.register(crate::file_search::FileSearch);
    registry.register(crate::memory_cleaner::MemoryCleaner);
    registry.register(crate::todo::Todo);
    registry.register(crate::lan_transfer::LanTransfer);
    registry.register(crate::window_manager::WindowManager);
    registry
}

fn configure_todo() {
    let snapshot = RUNTIME.with_borrow(|rt| {
        rt.as_ref().map(|rt| (rt.host_hwnd, rt.config_dir.clone(), rt.config.tool_config("todo")))
    });
    if let Some((host, dir, config)) = snapshot {
        crate::todo::configure(host, &dir, &config);
    }
}

#[test]
fn tray_reminder_click_queues_the_todo_list() {
    use windows_sys::Win32::UI::Shell::NIN_BALLOONUSERCLICK;
    unsafe {
        host_wnd_proc(ptr::null_mut(), WM_TRAY_ICON, 1, NIN_BALLOONUSERCLICK as isize);
    }
    assert!(matches!(
        ACTION_QUEUE.with_borrow_mut(|queue| queue.pop_front()),
        Some(AppAction::TodoReminder)
    ));
}

#[test]
fn todo_is_available_without_reserving_any_global_shortcut() {
    let registry = build_registry();
    let mut cfg = config::AppConfig::default();
    cfg.ensure_tool_defaults(&registry);
    let todo = cfg.tool_config("todo");
    assert!(todo.enabled && todo.quick_launch && todo.hotkey.is_empty());
    assert_eq!(todo.settings["selection_hotkey"], "");
    assert_eq!(todo.settings["reminders"], true);
    for query in ["待办", "代办", "todo", "daiban"] {
        let items = build_quick_launch_items(&registry, &cfg, query);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "todo");
    }
    cfg.tools.get_mut("todo").unwrap().enabled = false;
    assert!(build_quick_launch_items(&registry, &cfg, "todo").is_empty());
}

#[test]
fn memory_cleaner_is_searchable_and_respects_launcher_settings() {
    let registry = build_registry();
    let mut cfg = config::AppConfig::default();
    cfg.ensure_tool_defaults(&registry);
    let tool = cfg.tool_config("memory_cleaner");
    assert!(tool.enabled && tool.quick_launch && tool.hotkey.is_empty());
    for query in ["内存清理", "Mem Reduct", "ncql"] {
        let items = build_quick_launch_items(&registry, &cfg, query);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "memory_cleaner");
    }
    cfg.tools.get_mut("memory_cleaner").unwrap().quick_launch = false;
    assert!(build_quick_launch_items(&registry, &cfg, "内存清理").is_empty());
}

#[test]
fn file_search_is_available_from_the_launcher_without_a_default_hotkey() {
    let registry = build_registry();
    let mut cfg = config::AppConfig::default();
    cfg.ensure_tool_defaults(&registry);
    let tool = cfg.tool_config("file_search");
    assert!(tool.enabled && tool.quick_launch && tool.hotkey.is_empty());
    assert_eq!(tool.settings["roots"], "");
    for query in ["文件搜索", "Everything"] {
        let items = build_quick_launch_items(&registry, &cfg, query);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "file_search");
    }
    cfg.tools.get_mut("file_search").unwrap().enabled = false;
    assert!(build_quick_launch_items(&registry, &cfg, "文件搜索").is_empty());
}

pub(crate) fn host_window() -> HWND {
    HOST_HWND.get()
}

pub fn tool_config(id: &str) -> Option<config::ToolConfig> {
    RUNTIME.with_borrow(|rt| rt.as_ref().map(|rt| rt.config.tool_config(id)))
}

pub fn tool_enabled(id: &str) -> bool {
    RUNTIME.with(|rt| rt.try_borrow().is_ok_and(|rt| {
        rt.as_ref().and_then(|rt| rt.config.tools.get(id)).is_some_and(|cfg| cfg.enabled)
    }))
}

fn sync_window_keys() {
    REGISTRY.with_borrow(|registry| RUNTIME.with_borrow_mut(|rt| {
        if let (Some(registry), Some(rt)) = (registry, rt) {
            rt.hotkeys.window_keys(rt.host_hwnd, &rt.config, registry);
        }
    }));
    if quick_launch::is_visible() {
        post_action(AppAction::QuickLaunchQueryChanged);
    }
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

fn begin_launch(
    name: &str,
    wakeup_msg: u32,
    launch: Launch,
    admin: bool,
    request: impl FnOnce() -> Result<(), String>,
) -> Result<Option<MutexGuard>, String> {
    let handoff = launch == Launch::Elevated;
    if handoff && !admin {
        return Err("未获得管理员权限，无法以管理员身份启动。".into());
    }
    let notify = if launch == Launch::Login {
        0
    } else {
        wakeup_msg
    };
    // 弹出 UAC 前先占用单实例名。父进程不创建托盘，子进程等待父进程释放句柄。
    let Some(guard) = acquire_single_instance(name, notify, handoff) else {
        return Ok(None);
    };
    if !admin {
        request()?;
        return Ok(None);
    }
    Ok(Some(guard))
}

/// 确保单实例运行，只有手动重复启动时才通知已有实例按配置唤醒主窗口。
fn acquire_single_instance(name: &str, wakeup_msg: u32, handoff: bool) -> Option<MutexGuard> {
    use std::time::{Duration, Instant};
    let mutex_name = to_wide(name);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // 这里只检测对象是否存在。普通进程不应申请管理员实例互斥体的写权限。
        let handle = unsafe {
            CreateMutexExW(
                ptr::null(),
                mutex_name.as_ptr(),
                0,
                SYNCHRONIZATION_SYNCHRONIZE,
            )
        };
        let code = unsafe { GetLastError() };
        if handle.is_null() {
            if wakeup_msg != 0 {
                show_info_message(
                    ptr::null_mut(),
                    "PanTools",
                    &format!("无法确认单实例状态，请检查托盘中是否已运行 PanTools（错误码 {code}）"),
                );
            }
            return None;
        }
        if code != ERROR_ALREADY_EXISTS {
            return Some(MutexGuard(handle));
        }
        unsafe { CloseHandle(handle) };
        // 授权后的子进程需等父进程释放最后一个句柄。等待时不能自己持有该对象。
        if handoff {
            if Instant::now() >= deadline {
                show_info_message(
                    ptr::null_mut(),
                    "PanTools",
                    "等待原实例退出超时，请检查托盘后重试。",
                );
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        if wakeup_msg != 0 {
            wake_existing(wakeup_msg);
        }
        return None;
    }
}

fn wake_existing(message: u32) {
    use std::time::{Duration, Instant};
    let class = to_wide(HOST_CLASS_NAME);
    // 紧接着双击第二次时，首个进程可能刚取得互斥体，还没来得及创建宿主。
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let hwnd = unsafe { FindWindowW(class.as_ptr(), ptr::null()) };
        if !hwnd.is_null() {
            let mut pid = 0;
            unsafe {
                if GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                if PostMessageW(hwnd, message, 0, 0) != 0 {
                    return;
                }
            }
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    show_info_message(
        ptr::null_mut(),
        "PanTools",
        "已有 PanTools 实例运行，未能唤醒。请从托盘打开设置，或先退出已有实例再启动。",
    );
}

#[test]
fn manual_and_login_launch_never_create_an_ordinary_host() {
    let name = format!("Local\\PanTools-test-launch-{}", std::process::id());
    let unexpected = || panic!("已有实例或已获授权时不应重复请求");
    for mode in [Launch::Manual, Launch::Login] {
        let parent = begin_launch(&name, 0, mode, false, || {
            // 授权期间再次双击或登录时启动，均不能抢占托盘或再次弹出授权。
            for duplicate in [Launch::Manual, Launch::Login] {
                assert!(
                    begin_launch(&name, 0, duplicate, false, unexpected)
                        .unwrap()
                        .is_none()
                );
            }
            Ok(()) // 获批和取消都应结束普通进程
        });
        assert!(parent.unwrap().is_none());
        let failed = begin_launch(&name, 0, mode, false, || Err("无法提权".into()));
        assert!(matches!(failed, Err(message) if message == "无法提权"));
        let _host = begin_launch(&name, 0, mode, true, unexpected)
            .unwrap()
            .expect("管理员实例可以启动");
        assert!(
            begin_launch(&name, 0, mode, false, unexpected)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn handoff_requires_actual_admin_rights_and_never_prompts_again() {
    let name = format!("Local\\PanTools-test-elevated-{}", std::process::id());
    let unexpected = || panic!("接手时不能递归申请管理员权限");
    assert!(begin_launch(&name, 0, Launch::Elevated, false, unexpected).is_err());
    assert!(
        begin_launch(&name, 0, Launch::Elevated, true, unexpected)
            .unwrap()
            .is_some()
    );
}

#[test]
fn handoff_waits_for_the_parent_to_release_its_guard() {
    let name = format!("Local\\PanTools-test-restart-{}", std::process::id());
    let old = acquire_single_instance(&name, 0, false).unwrap();
    assert!(acquire_single_instance(&name, 0, false).is_none());
    std::thread::scope(|scope| {
        let restart = scope.spawn(|| acquire_single_instance(&name, 0, true).is_some());
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(!restart.is_finished());
        drop(old);
        assert!(restart.join().unwrap());
    });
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

// 只在生成列表数据时借用配置。返回后再更新窗口，避免同步窗口消息重入。
fn tool_list_data<T>(build: impl FnOnce(&ModuleRegistry, &AppConfig) -> T) -> Option<T> {
    REGISTRY.with_borrow(|registry| {
        let registry = registry.as_ref()?;
        RUNTIME.with_borrow(|rt| Some(build(registry, &rt.as_ref()?.config)))
    })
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
            let cfg = config.tools.get(meta.id);
            ToolRowItem {
                id: meta.id,
                name: meta.name,
                description: meta.description,
                enabled: cfg.is_none_or(|c| c.enabled),
                quick_launch: meta.supports_quick_launch && cfg.is_some_and(|c| c.quick_launch),
                hotkey: cfg
                    .map(|c| format_trigger_for_display(&c.hotkey))
                    .unwrap_or_default(),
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
            let cfg = config.tools.get(meta.id);
            Some(QuickLaunchItem {
                id: meta.id,
                name: if meta.id == "lan_transfer" {
                    "局域网接收"
                } else {
                    meta.name
                },
                description: if meta.id == "window_manager" {
                    crate::window_manager::hint()
                } else {
                    meta.description
                },
                hotkey: cfg
                    .map(|c| format_trigger_for_display(&c.hotkey))
                    .unwrap_or_default(),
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

/// 启动时只建托盘宿主，实际打开界面时才分配该窗口及其字体和控件。
fn prepare_action_window(action: &AppAction) -> Result<(), String> {
    let icon = || RUNTIME.with(|slot| slot.borrow().as_ref().map_or(ptr::null_mut(), |rt| rt.icon));
    // 先取图标再创建窗口，避免持有运行态借用时触发同步 Win32 回调。
    match action {
        AppAction::ShowMainWindow => main_window::ensure_created(icon()),
        AppAction::OpenAppConfig | AppAction::OpenToolConfig(_) => config_window::ensure_created(icon()),
        AppAction::ShowQuickLaunch => quick_launch::ensure_created(),
        _ => Ok(()),
    }
}

fn show_config_warning(tool_id: Option<&str>) {
    let warning = RUNTIME.with(|slot| {
        let guard = slot.borrow();
        let rt = guard.as_ref()?;
        rt.load_warning.clone().or_else(|| rt.hotkeys.registration_error(tool_id).map(str::to_owned))
    });
    if let Some(warning) = warning {
        config_window::set_status(Some((warning, true)));
    }
}

fn execute_action(action: AppAction) {
    if let Err(err) = prepare_action_window(&action) {
        show_info_message(ptr::null_mut(), "PanTools 窗口", &err);
        return;
    }
    match action {
        AppAction::ShowMainWindow => {
            refresh_main_window();
            main_window::show_and_focus();
        }
        AppAction::MainSearchChanged => {
            let query = main_window::current_query();
            if let Some(indices) =
                REGISTRY.with_borrow(|reg| reg.as_ref().map(|r| r.search(&query)))
            {
                main_window::refresh_items(None, indices);
            }
        }
        AppAction::OpenAppConfig => {
            let registration = startup::registration();
            let payload = RUNTIME.with(|slot| {
                slot.borrow_mut().as_mut().map(|rt| {
                    rt.startup = registration.as_ref().ok().copied();
                    let data_path = crate::todo::data_path(&rt.config_dir);
                    let specs = app_setting_specs(&rt.config_path, &data_path, rt.startup);
                    let values = extract_app_setting_values(
                        &rt.config.app, &rt.config_path, &data_path, rt.startup,
                    );
                    (specs, values)
                })
            });
            if let Some((specs, values)) = payload {
                let subtitle = format!("{VERSION_LABEL} · 开机自启动、全局快捷键与文件目录");
                config_window::open(
                    ConfigTarget::AppCore,
                    "App 本体设置 · PanTools",
                    "App 本体设置",
                    &subtitle,
                    specs,
                    values,
                );
                if let Err(error) = registration {
                    config_window::set_status(Some((error, true)));
                }
                show_config_warning(None);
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
                    let specs = module.config_specs();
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
                show_config_warning(Some(meta.id));
            }
        }
        AppAction::ToggleQuickLaunch => {
            if quick_launch::is_visible() {
                quick_launch::destroy();
            } else {
                execute_action(AppAction::ShowQuickLaunch);
            }
        }
        AppAction::ShowQuickLaunch => {
            let items = tool_list_data(|reg, cfg| build_quick_launch_items(reg, cfg, ""));
            if let Some(items) = items {
                quick_launch::open_with_items(items);
            }
        }
        AppAction::QuickLaunchQueryChanged => {
            let query = quick_launch::current_query();
            let items = tool_list_data(|reg, cfg| build_quick_launch_items(reg, cfg, &query));
            if let Some(items) = items {
                quick_launch::update_filtered_items(items);
            }
        }
        AppAction::LaunchTool(tool_id, trigger_point) => {
            // 先取出配置副本并释放 RUNTIME 借用，再只读借用 REGISTRY 执行模块，防止模态窗口重入。
            let snap = RUNTIME.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|rt| rt.config.tool_config(&tool_id))
            });
            let Some(tool_cfg) = snap else {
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
                    trigger_point,
                    tool_config: &tool_cfg,
                };
                module.launch(&ctx)
            });
            if tool_id == "window_manager" {
                sync_window_keys();
            }
            if let Err(err) = launch_res {
                show_info_message(main_window::hwnd(), "PanTools · 启动模块失败", &err);
            }
        }
        AppAction::LanSend => {
            if tool_enabled("lan_transfer") && let Err(err) = crate::lan_transfer::capture_selection() {
                show_info_message(main_window::hwnd(), "局域网发送", &err);
            }
        }
        AppAction::TodoSelection => {
            if tool_enabled("todo") && let Err(err) = crate::todo::capture_selection() {
                show_info_message(main_window::hwnd(), "划选建待办", &err);
            }
        }
        AppAction::TodoReminder => {
            if tool_enabled("todo") && let Err(err) = crate::todo::open_reminders() {
                show_info_message(main_window::hwnd(), "待办提醒", &err);
            }
        }
        AppAction::Ai(request) => crate::ai::run(request),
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
                                rt.hotkeys.reload(rt.host_hwnd, &rt.config, registry);
                            }
                        });
                    }
                });
            }
        }
        AppAction::RestoreBackground => {
            crate::window_manager::refresh_shell();
            RUNTIME.with_borrow_mut(|slot| {
                if let Some(rt) = slot {
                    rt.tray.ensure();
                    rt.hotkeys.restore_mouse(rt.host_hwnd);
                }
            });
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
                && let Some(cmd) = TrayIcon::show_context_menu(
                    host_hwnd, &main_hint, &quick_hint, tool_enabled("todo"),
                )
            {
                match cmd {
                    TrayCommand::OpenSettings => post_action(AppAction::ShowMainWindow),
                    TrayCommand::OpenQuickLaunch => post_action(AppAction::ShowQuickLaunch),
                    TrayCommand::Todo => post_action(AppAction::LaunchTool("todo".into(), None)),
                    TrayCommand::Receive => post_action(AppAction::LaunchTool("lan_transfer".into(), None)),
                    TrayCommand::StopReceiving => crate::lan_transfer::stop_receiving(),
                    TrayCommand::ToggleWindows => post_action(AppAction::LaunchTool("window_manager".into(), None)),
                    TrayCommand::RestoreWindows => {
                        crate::window_manager::shutdown();
                        sync_window_keys();
                    }
                    TrayCommand::WindowSettings => post_action(AppAction::OpenToolConfig("window_manager".into())),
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
    if main_window::hwnd().is_null() {
        return;
    }
    let query = main_window::current_query();
    let data = tool_list_data(|reg, cfg| build_main_window_items(reg, cfg, &query));
    if let Some((items, filtered)) = data {
        main_window::refresh_items(Some(items), filtered);
    }
}

fn handle_config_save(target: ConfigTarget, values: BTreeMap<String, SettingValue>) {
    for value in values.values() {
        if let SettingValue::Hotkey(trigger) = value
            && let Err(err) = parse_trigger(trigger)
        {
            config_window::set_status(Some((err, true)));
            return;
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
            match &target {
                ConfigTarget::AppCore => {
                    apply_app_setting_values(&mut next_config.app, &values);
                }
                ConfigTarget::Tool(tool_id) => {
                    let Some(module) = registry.find_by_id(tool_id) else {
                        return Err(format!("模块不存在：{tool_id}"));
                    };
                    let supports_ql = module.meta().supports_quick_launch;
                    let entry = next_config.tools.entry(tool_id.clone()).or_default();
                    apply_tool_setting_values(entry, &values, supports_ql);
                    module.prepare_save(entry, &rt.config.tool_config(tool_id))?;
                }
            }
            let changed = next_config != rt.config;
            if changed || matches!(target, ConfigTarget::Tool(_)) {
                rt.hotkeys.validate_change(rt.host_hwnd, &rt.config, &next_config, registry)?;
                save_atomic(&rt.config_path, &next_config)?;
                rt.config = next_config;
                rt.load_warning = None;
                rt.hotkeys.reload(rt.host_hwnd, &rt.config, registry);
            }
            if matches!(target, ConfigTarget::AppCore)
                && let Err(err) = sync_startup_change(&mut rt.startup, &values, startup::sync)
            {
                return Err(if changed {
                    format!("其他设置已保存。{err}")
                } else {
                    err
                });
            }
            let tool_id = match &target {
                ConfigTarget::AppCore => None,
                ConfigTarget::Tool(id) => Some(id.as_str()),
            };
            Ok(rt.hotkeys.registration_error(tool_id).map(str::to_owned))
        })
    });

    refresh_main_window();

    if result.is_ok() && matches!(&target, ConfigTarget::Tool(id) if id == "window_manager") {
        crate::window_manager::configure(false);
        sync_window_keys();
    }
    if result.is_ok() && matches!(&target, ConfigTarget::Tool(id) if id == "lan_transfer") {
        crate::lan_transfer::settings_changed();
    }
    if result.is_ok() && matches!(&target, ConfigTarget::Tool(id) if id == "todo") {
        configure_todo();
    }
    if result.is_ok()
        && matches!(&target, ConfigTarget::Tool(id) if id == "file_search")
    {
        crate::file_search::shutdown();
    }
    if result.is_ok()
        && matches!(&target, ConfigTarget::Tool(id) if id == "memory_cleaner")
    {
        crate::memory_cleaner::config_changed();
    }
    if result.is_ok()
        && matches!(target, ConfigTarget::Tool(ref id) if id == "clipboard_history")
        && let Some(cfg) = tool_config("clipboard_history")
    {
        crate::clipboard_history::configure(HOST_HWND.get(), &cfg);
    }
    match result {
        Ok(None) => {
            config_window::destroy();
        }
        Ok(Some(error)) => {
            config_window::set_status(Some((format!("已保存，但{error}"), true)));
        }
        Err(err) => {
            config_window::set_status(Some((err, true)));
        }
    }
}

fn destroy_icon_safe(icon: HICON) {
    if !icon.is_null() {
        // SAFETY: 释放从程序资源加载的非共享图标句柄。
        unsafe {
            DestroyIcon(icon);
        }
    }
}

fn shutdown_runtime() {
    crate::lan_transfer::shutdown();
    crate::window_manager::shutdown();
    crate::todo::shutdown();
    crate::file_search::shutdown();
    crate::clipboard_history::shutdown(HOST_HWND.get());
    crate::ai::close_if_active();
    crate::screenshot::close_if_active();
    crate::mouse_actions::close_if_active();
    let rt_opt = RUNTIME.with(|slot| slot.borrow_mut().take());
    if let Some(mut rt) = rt_opt {
        rt.hotkeys.unregister_all(rt.host_hwnd);
        rt.tray.remove();
        quick_launch::destroy();
        config_window::destroy();
        main_window::destroy();
        unsafe { DestroyWindow(rt.host_hwnd) };
        destroy_icon_safe(rt.icon);
    }
    REGISTRY.with(|slot| {
        *slot.borrow_mut() = None;
    });
    HOST_HWND.with(|slot| slot.set(ptr::null_mut()));
    crate::memory_cleaner::shutdown();
}

fn dispatch_trigger_id(id: i32, point: Option<(i32, i32)>) {
    let action = RUNTIME.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|rt| rt.hotkeys.resolve(id).cloned())
    });
    if let Some(hk_action) = action {
        match hk_action {
            HotkeyAction::ShowMainWindow => post_action(AppAction::ShowMainWindow),
            HotkeyAction::QuickLaunch => post_action(AppAction::ToggleQuickLaunch),
            HotkeyAction::LanSend => post_action(AppAction::LanSend),
            HotkeyAction::WindowManager(command) => crate::window_manager::command(command),
            HotkeyAction::TodoSelection => post_action(AppAction::TodoSelection),
            HotkeyAction::LaunchTool(tool_id) => post_action(AppAction::LaunchTool(tool_id, point)),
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
        crate::clipboard_history::REFRESH => {
            crate::clipboard_history::refresh();
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_CLIPBOARDUPDATE => {
            crate::clipboard_history::changed();
            0
        }
        WM_APP_DRAIN_ACTIONS => {
            drain_actions();
            0
        }
        WM_TRAY_ICON => {
            let mouse_event = (lparam & 0xFFFF) as u32;
            match mouse_event {
                windows_sys::Win32::UI::Shell::NIN_BALLOONUSERCLICK => {
                    if tray::lan_notice() {
                        if crate::lan_transfer::receiving() {
                            post_action(AppAction::LaunchTool("lan_transfer".into(), None));
                        }
                    } else {
                        post_action(AppAction::TodoReminder);
                    }
                }
                WM_LBUTTONDBLCLK => post_action(AppAction::ShowMainWindow),
                WM_RBUTTONUP | WM_CONTEXTMENU => post_action(AppAction::ShowTrayMenu),
                _ => {}
            }
            0
        }
        WM_HOTKEY | WM_APP_MOUSE_TRIGGER => {
            let point = (msg == WM_APP_MOUSE_TRIGGER).then(|| mouse_trigger::unpack_point(lparam));
            dispatch_trigger_id(wparam as i32, point);
            0
        }
        WM_CLOSE | WM_DESTROY => {
            // 宿主关闭时统一走主循环退出清理，不能留下只有互斥体、没有消息接收端的进程。
            if HOST_HWND.get() == hwnd && RUNTIME.with_borrow(Option::is_some) {
                unsafe { PostQuitMessage(0) };
            }
            0
        }
        WM_TIMECHANGE => {
            crate::todo::clock_changed();
            0
        }
        WM_POWERBROADCAST if matches!(wparam as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) => {
            crate::todo::clock_changed();
            if wparam as u32 == PBT_APMRESUMEAUTOMATIC {
                post_action(AppAction::RestoreBackground);
            }
            1
        }
        WM_TIMER if matches!(wparam, tray::TRAY_RETRY_TIMER | hotkey::MOUSE_RETRY_TIMER) => {
            RUNTIME.with_borrow_mut(|slot| {
                if let Some(rt) = slot {
                    if wparam == tray::TRAY_RETRY_TIMER {
                        rt.tray.retry();
                    } else {
                        rt.hotkeys.retry_mouse(hwnd);
                    }
                }
            });
            0
        }
        WM_TIMER => {
            if crate::lan_transfer::timer(wparam) || crate::todo::timer(wparam) {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => {
            // 处理资源管理器重启（TaskbarCreated）与二次启动单实例唤醒消息
            let (recover, show) = RUNTIME.with(|slot| {
                let Ok(guard) = slot.try_borrow() else {return (false, false)};
                let Some(rt) = guard.as_ref() else {return (false, false)};
                let wake = rt.wakeup_msg != 0 && msg == rt.wakeup_msg;
                let explorer = rt.taskbar_created_msg != 0 && msg == rt.taskbar_created_msg;
                (wake || explorer, wake && rt.config.app.show_settings_on_relaunch)
            });
            if recover {
                post_action(AppAction::RestoreBackground);
                if show {
                    post_action(AppAction::ShowMainWindow);
                }
                return 0;
            }
            // SAFETY: 默认消息处理。
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
