use std::cell::{Cell, RefCell};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{self, Receiver},
};
use std::{mem, ptr, thread, time::Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, DT_CENTER, DT_END_ELLIPSIS, DT_PATH_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, EndPaint,
    GetMonitorInfoW, HDC, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    PAINTSTRUCT, ScreenToClient,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_NOREPEAT, RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, VK_DOWN, VK_ESCAPE,
    VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClassNameW, GetCursorPos,
    GetForegroundWindow, GetWindowThreadProcessId, HWND_TOPMOST, IDC_ARROW, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SIZE_MINIMIZED,
    SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_ERASEBKGND,
    WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONDOWN, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows_sys::core::w;

use super::actions::{Action, Context, Group, Icon};
use super::selection::Source;
use super::target::Target;
use super::window_pin::WindowPin;
use crate::app::clipboard;
use crate::app::theme::{
    DoubleBuffer, FontSet, draw_line, draw_text, fill_rect, fill_round_rect, pt_in_rect, rgb, scale,
};
use crate::app::ui::workbench_style::{
    self as style, FADE_TIMER, Fade, Glyph, SELECTION_TIMER, SelectionFeedback,
};
use crate::app::ui::{
    apply_dwm_rounded_corners, module_handle, popup, show_info_message, to_wide, window_dpi,
};
use crate::screenshot::recognition::Image;

const CLASS_NAME: &str = "PanToolsMouseActions";
const WM_READY: u32 = WM_APP + 31;
const WM_CHECK_MINIMIZED: u32 = WM_APP + 32;
const NAV_KEYS: [u16; 4] = [VK_ESCAPE, VK_UP, VK_DOWN, VK_RETURN];
const CHECK_FOREGROUND: usize = 1;
const WAIT_CONTEXT: usize = 2;
const CONTEXT_TIMEOUT_MS: u32 = 450;
const CENTER: u32 = DT_SINGLELINE | DT_VCENTER | DT_CENTER;

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(ptr::null_mut()) };
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static BACKGROUND_SOURCE: Cell<Option<Source>> = const { Cell::new(None) };
}

struct Pending {
    source: Source,
    point: POINT,
    actions: Vec<&'static Action>,
    pin: Option<WindowPin>,
    result: Receiver<Context>,
    cancelled: Arc<AtomicBool>,
}

impl Pending {
    fn resolve(&mut self, timeout: bool) -> Option<Context> {
        // 超时只保留按下时命中的窗口，不猜测选区，也不沿用上一次的剪贴板。
        let mut context = self
            .result
            .try_recv()
            .ok()
            .or_else(|| timeout.then(Context::default))?;
        self.cancelled.store(true, Ordering::Relaxed);
        context.window = self.pin.take();
        self.actions.retain(|a| (a.available)(&context));
        Some(context)
    }
}

// 外部剪贴板提供方和 UI Automation 调用可能无法取消，允许一次并行重试。
static READERS: AtomicUsize = AtomicUsize::new(0);
struct Reader;

impl Reader {
    fn acquire() -> Option<Self> {
        READERS
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 2).then_some(n + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        READERS.fetch_sub(1, Ordering::Relaxed);
    }
}

struct Row {
    action: &'static Action,
    rect: RECT,
    separator: bool,
    preview: Option<String>,
}

struct Menu {
    dpi: u32,
    fonts: FontSet,
    title: String,
    context: Context,
    rows: Vec<Row>,
    image_header: Option<i32>,
    fade: Fade,
    selection: SelectionFeedback,
    pressed: Option<usize>,
    scroll: i32,
    content_height: i32,
    width: i32,
    height: i32,
    selected: Option<usize>,
}

pub fn is_foreground() -> bool {
    // 低级鼠标钩子可以在独立线程上调用，不能读取 UI 线程的 WINDOW。
    is_menu_window(unsafe { GetForegroundWindow() })
}

fn is_menu_window(hwnd: HWND) -> bool {
    let mut pid = 0;
    if hwnd.is_null()
        || unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0
        || pid != std::process::id()
    {
        return false;
    }
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) } as usize;
    name[..n].iter().copied().eq(CLASS_NAME.encode_utf16())
}

pub fn toggle(
    actions: Vec<&'static Action>,
    trigger_point: Option<(i32, i32)>,
) -> Result<(), String> {
    if !WINDOW.get().is_null() {
        if !MENU.with_borrow(|slot| slot.as_ref().is_some_and(|m| m.fade.closing())) {
            dismiss();
            return Ok(());
        }
        destroy();
    }
    let Some(source) = Source::foreground() else {
        return Ok(());
    };
    if actions.is_empty() {
        return Ok(());
    }
    let point = if let Some((x, y)) = trigger_point {
        POINT { x, y }
    } else {
        let mut point = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut point) } == 0 {
            return Ok(());
        }
        point
    };
    // 先命中原窗口，再创建菜单和查询选区。点菜单时指针已不在原来的位置。
    let pin = if actions.iter().any(|a| a.group == Group::Window) {
        WindowPin::at_point(point)
    } else {
        None
    };
    let hwnd = window(point)?;
    let target = hwnd as isize;
    let (tx, result) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&cancelled);
    let lan = actions.iter().any(|a| a.group == Group::Lan);
    let read_text = lan || actions.iter().any(|a| a.group == Group::Text);
    let read_clipboard = actions.iter().any(|a| a.reads_text());
    let read_image = lan || actions.iter().any(|a| a.uses_image());
    let search_folder = actions.iter().any(|a| a.searches_folder());
    let search_clipboard = actions.iter().any(|a| a.searches_clipboard_folder());
    let read_items = lan
        || actions
            .iter()
            .any(|a| matches!(a.group, Group::Copy | Group::Navigate));
    PENDING.replace(Some(Pending {
        source,
        point,
        actions,
        pin,
        result,
        cancelled,
    }));
    let Some(reader) = Reader::acquire() else {
        ready(hwnd, true);
        return Ok(());
    };
    // 后台读取一次，菜单执行时复用同一快照，不跟随之后的剪贴板变化。
    let worker = thread::Builder::new()
        .name("mouse-context".into())
        .spawn(move || {
            let _reader = reader;
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let snapshot = clipboard::snapshot(read_clipboard, read_image, search_clipboard);
            let mut ctx = Context::default();
            let mut file = None;
            if read_text && !stop.load(Ordering::Relaxed) {
                ctx.selected = source.selected_text();
            }
            if read_items && !stop.load(Ordering::Relaxed) {
                ctx.items = source.read().unwrap_or_default();
            }
            // UI Automation 和剪贴板提供方均可能阻塞，取消后不再解码大图。
            if stop.load(Ordering::Relaxed) {
                return;
            }
            match snapshot {
                Some(clipboard::Content::File(path)) => {
                    if read_image {
                        ctx.image = Image::copied_file(&path);
                    }
                    if ctx.image.is_none() {
                        file = Some(path);
                    }
                }
                Some(clipboard::Content::Image(format, bytes)) => {
                    ctx.image = Image::from_clipboard(format, &bytes);
                }
                Some(clipboard::Content::Text(text)) => {
                    ctx.copied = Target::parse(&text);
                    if ctx.selected.is_none()
                        && (lan || ctx.copied.is_none())
                        && !text.trim().is_empty()
                        && !clipboard::sensitive_text(&text)
                    {
                        ctx.copied_text = Some(text);
                    }
                }
                None => {}
            }
            if stop.load(Ordering::Relaxed) {
                return;
            }
            ctx.check_folders(search_folder, search_clipboard, file);
            if tx.send(ctx).is_ok() {
                unsafe { PostMessageW(target as HWND, WM_READY, 0, 0) };
            }
        });
    if worker.is_err() {
        destroy();
        return Err("无法读取快捷操作上下文".into());
    }
    if unsafe { SetTimer(hwnd, WAIT_CONTEXT, CONTEXT_TIMEOUT_MS, None) } == 0 {
        ready(hwnd, true);
    } else {
        popup::watch_pending(hwnd);
    }
    Ok(())
}

fn window(point: POINT) -> Result<HWND, String> {
    let name = to_wide(CLASS_NAME);
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: module_handle(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            lpszClassName: name.as_ptr(),
            ..mem::zeroed()
        };
        RegisterClassExW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
            class.lpszClassName,
            w!("鼠标快捷操作"),
            WS_POPUP,
            point.x,
            point.y,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            class.hInstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建鼠标快捷操作窗口失败".into());
        }
        apply_dwm_rounded_corners(hwnd);
        WINDOW.set(hwnd);
        Ok(hwnd)
    }
}

fn ready(hwnd: HWND, timeout: bool) {
    let Some(context) = PENDING.with_borrow_mut(|p| p.as_mut()?.resolve(timeout)) else {
        return;
    };
    let Some(request) = PENDING.take() else {
        return;
    };
    unsafe { KillTimer(hwnd, WAIT_CONTEXT) };
    if request.actions.is_empty() || Source::foreground() != Some(request.source) {
        destroy();
        return;
    }
    let pt = request.point;
    unsafe {
        // 先将隐藏窗口移到触发点，跨屏时再用目标显示器的 DPI 布局。
        SetWindowPos(hwnd, HWND_TOPMOST, pt.x, pt.y, 1, 1, SWP_NOACTIVATE);
        let dpi = window_dpi(hwnd);
        let mut menu = Menu::new(context, request.actions, dpi);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut info) == 0 {
            destroy();
            return;
        }
        let r = info.rcWork;
        menu.fit(r.right - r.left, r.bottom - r.top);
        let (w, h) = (menu.width, menu.height);
        let gap = scale(9, dpi);
        let x = position(pt.x, w, gap, r.left, r.right);
        let y = position(pt.y, h, gap, r.top, r.bottom);
        menu.fade.begin(hwnd, false);
        MENU.replace(Some(menu));
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
        popup::watch(hwnd);
        // 系统可能用隐藏或最小化的启动参数覆盖进程首次 ShowWindow。
        ShowWindow(hwnd, SW_SHOW);
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
        // 从鼠标钩子唤起时，系统可能仍将键盘焦点留给原窗口。
        // 只在原视图仍位于前台时临时接收菜单导航键，不强制切换输入线程。
        if Source::foreground() == Some(request.source)
            && SetTimer(hwnd, CHECK_FOREGROUND, 100, None) != 0
        {
            BACKGROUND_SOURCE.set(Some(request.source));
            for vk in NAV_KEYS {
                RegisterHotKey(hwnd, vk as i32, MOD_NOREPEAT, vk as u32);
            }
        }
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

fn position(point: i32, size: i32, gap: i32, start: i32, end: i32) -> i32 {
    let origin = if point + gap + size <= end {
        point + gap
    } else {
        point - gap - size
    };
    origin.clamp(start, (end - size).max(start))
}

fn release_navigation(hwnd: HWND) {
    if BACKGROUND_SOURCE.take().is_some() {
        unsafe {
            KillTimer(hwnd, CHECK_FOREGROUND);
            for vk in NAV_KEYS {
                UnregisterHotKey(hwnd, vk as i32);
            }
        }
    }
}

fn detach() -> HWND {
    let hwnd = WINDOW.replace(ptr::null_mut());
    if hwnd.is_null() {
        return hwnd;
    }
    release_navigation(hwnd);
    popup::unwatch(hwnd);
    if let Some(pending) = PENDING.take() {
        unsafe { KillTimer(hwnd, WAIT_CONTEXT) };
        pending.cancelled.store(true, Ordering::Relaxed);
    }
    MENU.take();
    hwnd
}

fn dismiss() {
    let hwnd = WINDOW.get();
    let animated = MENU.with_borrow_mut(|slot| {
        slot.as_mut().is_some_and(|menu| {
            (unsafe { IsWindowVisible(hwnd) }) != 0
                && (menu.fade.closing() || menu.fade.begin(hwnd, true))
        })
    });
    if !animated {
        destroy();
    }
}

pub fn destroy() {
    let hwnd = detach();
    if !hwnd.is_null() {
        unsafe { DestroyWindow(hwnd) };
    }
}

fn invoke(hwnd: HWND, index: usize) {
    let Some(mut menu) = MENU.take() else { return };
    // 复制操作要用有效的剪贴板所有者。先解除监听，动作结束再销毁本次窗口。
    detach();
    unsafe { ShowWindow(hwnd, SW_HIDE) };
    let result = menu.rows.get(index).map(|row| {
        if !row.action.uses_image() && row.action.group != Group::Lan {
            menu.context.image = None;
        }
        (row.action.run)(hwnd, &mut menu.context)
    });
    drop(menu);
    if let Some(Err(err)) = result {
        show_info_message(hwnd, "鼠标快捷操作", &err);
    }
    unsafe { DestroyWindow(hwnd) };
}

impl Menu {
    fn escape_rect(&self) -> RECT {
        let s = |v| scale(v, self.dpi);
        RECT {
            left: self.width - s(47),
            top: s(12),
            right: self.width - s(13),
            bottom: s(32),
        }
    }

    fn new(context: Context, actions: Vec<&'static Action>, dpi: u32) -> Self {
        let s = |v| scale(v, dpi);
        let width = s(296);
        let items = &context.items;
        let folders = items.iter().filter(|i| i.directory).count();
        let kind = if folders == 0 {
            "文件"
        } else if folders == items.len() {
            "文件夹"
        } else {
            "项目"
        };
        // 窗口操作独立排在底部，保留选区、图片或剪贴板原有的来源标题。
        let title = if actions.iter().all(|a| a.group == Group::Window) {
            "窗口操作".to_owned()
        } else if let Some(image) = &context.image
            && actions.iter().all(|a| {
                a.uses_image()
                    || matches!(a.group, Group::Window | Group::Lan)
                        && items.is_empty()
                        && context.selected.is_none()
            })
        {
            format!("图片  {} × {}", image.width, image.height)
        } else if let Some(text) = &context.selected {
            format!("已选中文字  {} 字", text.chars().count())
        } else if let Some(text) = &context.copied_text
            && items.is_empty()
            && context.copied.is_none()
        {
            format!("已复制文字  {} 字", text.chars().count())
        } else if actions.iter().all(|a| {
            matches!(a.group, Group::Clipboard | Group::Window)
                || (a.group == Group::Lan && items.is_empty())
        }) && let Some(target) = &context.copied
        {
            target.title().to_owned()
        } else {
            format!("已选中{} {} 个", kind, items.len())
        };
        let mut y = s(50);
        let mut previous = None;
        let mut image_header = None;
        let mut rows = Vec::new();
        for action in actions {
            let separator = previous.is_some_and(|g| g != action.group);
            if separator {
                y += s(11);
            }
            if action.uses_image() && image_header.is_none() {
                image_header = Some(if previous.is_some() {
                    let center = y + s(13);
                    y += s(31);
                    center
                } else {
                    s(22)
                });
            }
            // 同一组只预览一次。两个目录同时可搜索时，分别标注来源。
            let preview = if action.group == Group::Window {
                context.window.as_ref().map(WindowPin::label)
            } else if action.group == Group::Clipboard && previous != Some(Group::Clipboard) {
                context.copied.as_ref().map(|target| {
                    let mut text = target.preview();
                    if separator {
                        text.insert_str(0, "剪贴板 · ");
                    }
                    text
                })
            } else if action.searches_folder() && context.search_clipboard_folder {
                Some(format!("已选 · {}", items[0].path.display()))
            } else {
                None
            };
            let rect = RECT {
                left: s(8),
                right: width - s(8),
                top: y,
                bottom: y + s(if preview.is_some() { 51 } else { 35 }),
            };
            rows.push(Row {
                action,
                rect,
                separator,
                preview,
            });
            y = rect.bottom;
            previous = Some(action.group);
        }
        Self {
            dpi,
            fonts: FontSet::new(dpi),
            title,
            context,
            fade: Fade::default(),
            selection: SelectionFeedback::default(),
            pressed: None,
            scroll: 0,
            content_height: y + s(8),
            rows,
            image_header,
            width,
            height: y + s(8),
            selected: None,
        }
    }

    fn fit(&mut self, max_width: i32, max_height: i32) {
        self.height = self.content_height.min(max_height);
        self.width = self.width.min(max_width);
        for row in &mut self.rows {
            row.rect.right = self.width - scale(8, self.dpi);
        }
    }

    fn viewport(&self) -> RECT {
        RECT {
            left: 0,
            top: scale(45, self.dpi),
            right: self.width,
            bottom: self.height,
        }
    }

    fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        if !pt_in_rect(self.viewport(), x, y) {
            return None;
        }
        self.rows
            .iter()
            .position(|row| pt_in_rect(row.rect, x, y + self.scroll))
    }

    fn scroll_to(&mut self, scroll: i32) {
        self.scroll = scroll.clamp(0, self.content_height - self.height);
    }

    fn reveal(&mut self, index: usize) {
        let r = self.rows[index].rect;
        let top = self.viewport().top;
        if r.top < top + self.scroll {
            self.scroll_to(r.top - top);
        } else if r.bottom > self.height + self.scroll {
            self.scroll_to(r.bottom - self.height);
        }
    }

    fn paint(&self, hdc: HDC) {
        let Some(buffer) = DoubleBuffer::new(hdc, self.width, self.height) else {
            return;
        };
        let dc = buffer.hdc;
        let s = |v| scale(v, self.dpi);
        let rect = |l, t, r, b| RECT {
            left: s(l),
            top: s(t),
            right: s(r),
            bottom: s(b),
        };
        let muted = style::MUTED;
        fill_rect(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: self.width,
                bottom: self.height,
            },
            style::PAPER,
        );
        if let (Some(img), Some(y)) = (&self.context.image, self.image_header)
            && y == s(22)
        {
            Self::image_thumb(dc, img, s(24), y, s(27));
        } else {
            style::tool_tile(dc, "mouse_actions", rect(11, 9, 37, 35), true);
        }
        draw_text(
            dc,
            &self.title,
            RECT {
                left: s(47),
                right: self.escape_rect().left - s(7),
                top: 0,
                bottom: s(44),
            },
            self.fonts.body_bold,
            style::INK,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
        fill_round_rect(
            dc,
            self.escape_rect(),
            s(6),
            style::SEARCH,
            Some(style::BORDER),
        );
        draw_text(
            dc,
            "Esc",
            self.escape_rect(),
            self.fonts.caption,
            muted,
            CENTER,
        );
        draw_line(dc, 0, s(44), self.width, s(44), style::LINE);
        style::clip(dc, self.viewport(), || {
            if let (Some(img), Some(y)) = (&self.context.image, self.image_header)
                && y > s(22)
            {
                let y = y - self.scroll;
                Self::image_thumb(dc, img, s(24), y, s(25));
                draw_text(
                    dc,
                    &format!("剪贴板图片  {} × {}", img.width, img.height),
                    RECT {
                        left: s(47),
                        right: self.width - s(10),
                        top: y - s(14),
                        bottom: y + s(14),
                    },
                    self.fonts.caption,
                    muted,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                );
            }
            for (i, row) in self.rows.iter().enumerate() {
                let r = RECT {
                    top: row.rect.top - self.scroll,
                    bottom: row.rect.bottom - self.scroll,
                    ..row.rect
                };
                if row.separator {
                    let y = if row.action.uses_image() && !self.rows[i - 1].action.uses_image() {
                        r.top - s(37)
                    } else {
                        r.top - s(6)
                    };
                    draw_line(dc, s(13), y, self.width - s(13), y, style::LINE);
                }
                let weight = self.selection.weight(i, self.selected, Instant::now());
                style::row_feedback(dc, r, self.dpi, weight, self.pressed == Some(i));
                let mut label = row.action.menu_label(&self.context);
                let mut icon = row.action.icon;
                let mut label_rect = RECT {
                    left: s(47),
                    right: r.right - s(6),
                    ..r
                };
                if let Some(preview) = &row.preview {
                    if row.action.group == Group::Clipboard
                        && matches!(&self.context.copied, Some(Target::Path(item)) if !item.directory)
                    {
                        label = "定位文件";
                        icon = Icon::Locate;
                    }
                    label_rect.top += s(4);
                    label_rect.bottom = r.top + s(26);
                    let ellipsis = if row.action.group != Group::Window
                        && matches!(&self.context.copied, Some(Target::Path(_)))
                    {
                        DT_PATH_ELLIPSIS
                    } else {
                        DT_END_ELLIPSIS
                    };
                    draw_text(
                        dc,
                        preview,
                        RECT {
                            left: s(47),
                            top: r.top + s(25),
                            right: r.right - s(7),
                            bottom: r.bottom - s(4),
                        },
                        self.fonts.caption,
                        muted,
                        DT_SINGLELINE | DT_VCENTER | ellipsis,
                    );
                }
                self.icon(dc, icon, (r.top + r.bottom) / 2);
                draw_text(
                    dc,
                    label,
                    label_rect,
                    self.fonts.body,
                    style::INK,
                    DT_VCENTER | DT_SINGLELINE,
                );
            }
        });
        if self.content_height > self.height {
            let top = self.viewport().top;
            let track = (self.height - top).max(1);
            let thumb = (track * track / (self.content_height - top))
                .max(s(16))
                .min(track);
            let y = top + self.scroll * (track - thumb) / (self.content_height - self.height);
            fill_round_rect(
                dc,
                RECT {
                    left: self.width - s(5),
                    right: self.width - s(2),
                    top: y,
                    bottom: y + thumb,
                },
                s(2),
                style::BORDER,
                None,
            );
        }
        buffer.present(hdc);
    }

    fn image_thumb(dc: HDC, image: &Image, x: i32, y: i32, size: i32) {
        let factor = f64::from(size) / f64::from(image.width.max(image.height));
        let w = (f64::from(image.width) * factor).round().max(1.) as i32;
        let h = (f64::from(image.height) * factor).round().max(1.) as i32;
        image.paint(dc, x - w / 2, y - h / 2, w, h);
    }

    fn icon(&self, dc: HDC, icon: Icon, y: i32) {
        let size = scale(23, self.dpi);
        let bounds = style::tile_rect(scale(13, self.dpi), y - size / 2, size);
        let (glyph, hi, lo) = match icon {
            Icon::WindowPin
                if self
                    .context
                    .window
                    .as_ref()
                    .is_some_and(WindowPin::is_topmost) =>
            {
                (Glyph::Pin, rgb(239, 169, 115), rgb(193, 103, 56))
            }
            Icon::WindowPin | Icon::Pin => (Glyph::Pin, rgb(113, 152, 252), rgb(66, 106, 214)),
            Icon::Save => (Glyph::Download, rgb(105, 192, 175), rgb(41, 129, 118)),
            Icon::Ocr | Icon::Name => (Glyph::Text, rgb(105, 192, 175), rgb(41, 129, 118)),
            Icon::Ai | Icon::Translate => (Glyph::Sparkle, rgb(172, 146, 248), rgb(117, 79, 200)),
            Icon::Todo => return style::tool_tile(dc, "todo", bounds, true),
            Icon::Lan => return style::tool_tile(dc, "lan_transfer", bounds, true),
            Icon::Search => return style::tool_tile(dc, "file_search", bounds, true),
            Icon::Folder | Icon::Path => (Glyph::Folder, rgb(239, 169, 115), rgb(193, 103, 56)),
            Icon::Locate | Icon::Web => (Glyph::Network, rgb(101, 189, 228), rgb(44, 119, 174)),
        };
        style::symbol_tile(dc, bounds, glyph, hi, lo);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if WINDOW.get() != hwnd {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    match msg {
        WM_READY => ready(hwnd, false),
        WM_TIMER if wp == WAIT_CONTEXT => ready(hwnd, true),
        WM_SIZE if wp as u32 == SIZE_MINIMIZED => unsafe {
            PostMessageW(hwnd, WM_CHECK_MINIMIZED, 0, 0);
        },
        WM_CHECK_MINIMIZED if unsafe { IsIconic(hwnd) != 0 } => destroy(),
        WM_ACTIVATE if wp as u16 as u32 == WA_INACTIVE => popup::deactivated(hwnd, lp),
        WM_ACTIVATE => {
            release_navigation(hwnd);
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        WM_TIMER if wp == FADE_TIMER => {
            if MENU.with_borrow_mut(|slot| slot.as_mut().is_some_and(|m| m.fade.tick(hwnd))) {
                destroy();
            }
        }
        WM_TIMER if wp == SELECTION_TIMER => {
            MENU.with_borrow_mut(|slot| {
                if let Some(m) = slot {
                    m.selection.tick(hwnd);
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
        WM_TIMER | WM_HOTKEY if BACKGROUND_SOURCE.get().is_some() => {
            if is_foreground() {
                release_navigation(hwnd);
            } else if Source::foreground() != BACKGROUND_SOURCE.get() {
                destroy();
                return 0;
            }
            if msg == WM_HOTKEY && NAV_KEYS.contains(&(wp as u16)) {
                unsafe { PostMessageW(hwnd, WM_KEYDOWN, wp, 0) };
            }
        }
        WM_CLOSE | WM_RBUTTONDOWN => destroy(),
        WM_ERASEBKGND => return 1,
        WM_PAINT => unsafe {
            let mut ps: PAINTSTRUCT = mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            MENU.with_borrow(|slot| {
                if let Some(menu) = slot {
                    menu.paint(dc);
                }
            });
            EndPaint(hwnd, &ps);
        },
        WM_CAPTURECHANGED => {
            MENU.with_borrow_mut(|slot| {
                if let Some(m) = slot {
                    m.pressed = None;
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
        WM_MOUSEWHEEL => {
            let mut p = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            unsafe {
                ScreenToClient(hwnd, &mut p);
            }
            MENU.with_borrow_mut(|slot| {
                if let Some(m) = slot
                    && pt_in_rect(m.viewport(), p.x, p.y)
                {
                    let delta = (wp >> 16) as i16 as i32;
                    m.scroll_to(m.scroll - delta * scale(44, m.dpi) / 120);
                    m.selection = SelectionFeedback::default();
                    m.selected = m.row_at(p.x, p.y);
                }
            });
            unsafe {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_KEYDOWN => {
            let (x, y) = (lp as i16 as i32, (lp >> 16) as i16 as i32);
            if MENU.with_borrow(|slot| slot.as_ref().is_some_and(|m| m.fade.closing())) {
                return 0;
            }
            if (msg == WM_KEYDOWN && wp as u16 == VK_ESCAPE)
                || (msg == WM_LBUTTONDOWN
                    && MENU.with_borrow(|slot| {
                        slot.as_ref()
                            .is_some_and(|m| pt_in_rect(m.escape_rect(), x, y))
                    }))
            {
                dismiss();
                return 0;
            }
            if msg == WM_LBUTTONUP {
                let hit = MENU.with_borrow_mut(|slot| {
                    let m = slot.as_mut()?;
                    let idx = m.pressed.take()?;
                    Some((idx, m.row_at(x, y) == Some(idx)))
                });
                if let Some((idx, same)) = hit {
                    unsafe {
                        ReleaseCapture();
                    }
                    if same {
                        invoke(hwnd, idx);
                    } else {
                        unsafe {
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                return 0;
            }
            let (run, capture) = MENU.with_borrow_mut(|slot| {
                let Some(menu) = slot else {
                    return (None, false);
                };
                let n = menu.rows.len();
                let next = if msg == WM_KEYDOWN {
                    match wp as u16 {
                        VK_DOWN => Some(menu.selected.map_or(0, |i| (i + 1) % n)),
                        VK_UP => Some(menu.selected.map_or(n - 1, |i| (i + n - 1) % n)),
                        VK_RETURN => return (Some(menu.selected.unwrap_or(0)), false),
                        _ => return (None, false),
                    }
                } else {
                    menu.row_at(x, y)
                };
                if let Some(idx) = next
                    && msg == WM_KEYDOWN
                {
                    menu.reveal(idx);
                }
                if msg == WM_LBUTTONDOWN {
                    menu.pressed = next;
                }
                if menu.selected != next {
                    menu.selection.change(menu.selected, next);
                    menu.selection.update(hwnd);
                    menu.selected = next;
                }
                (None, msg == WM_LBUTTONDOWN && next.is_some())
            });
            if let Some(i) = run {
                invoke(hwnd, i);
            } else {
                if capture {
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_timeout_keeps_only_current_available_actions() {
        use super::super::actions;
        use crate::app::config::ToolConfig;
        let pending = |pin| {
            let (tx, result) = mpsc::channel();
            let request = Pending {
                source: Source::Desktop,
                point: POINT { x: 0, y: 0 },
                actions: actions::enabled(&ToolConfig::default()),
                pin,
                result,
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            (request, tx)
        };
        let (mut request, tx) = pending(Some(WindowPin::sample(false)));
        assert!(request.resolve(false).is_none());
        assert!(!request.cancelled.load(Ordering::Relaxed));
        let context = request.resolve(true).unwrap();
        assert!(request.cancelled.load(Ordering::Relaxed));
        assert_eq!(request.actions.len(), 1);
        assert!(request.actions[0].group == Group::Window);
        assert!(context.window.is_some());
        drop(request);
        assert!(tx.send(Context::default()).is_err());

        let (mut empty, _tx) = pending(None);
        empty.resolve(true).unwrap();
        assert!(empty.actions.is_empty());

        // 即使定时器先于 WM_READY 被处理，也优先使用已经返回的完整结果。
        let (mut completed, tx) = pending(Some(WindowPin::sample(true)));
        assert!(
            tx.send(Context {
                selected: Some("已选文字".into()),
                ..Default::default()
            })
            .is_ok()
        );
        let context = completed.resolve(true).unwrap();
        assert_eq!(context.selected.as_deref(), Some("已选文字"));
        assert!(context.window.unwrap().is_topmost());
        assert!(completed.actions.iter().any(|a| a.group == Group::Text));
    }

    #[test]
    fn blocked_readers_are_bounded_and_release_their_slots() {
        let first = Reader::acquire().unwrap();
        let _retry = Reader::acquire().unwrap();
        assert!(Reader::acquire().is_none());
        drop(first);
        assert!(Reader::acquire().is_some());
    }

    #[test]
    fn shared_menu_renders_and_scrolls_with_context_at_scaled_dpi() {
        use super::super::actions;
        use crate::app::config::ToolConfig;
        let build = |ctx: Context| {
            let available = actions::enabled(&ToolConfig::default())
                .into_iter()
                .filter(|action| (action.available)(&ctx))
                .collect();
            Menu::new(ctx, available, 144)
        };
        let mut menu = build(Context {
            selected: Some("示例选中文字".into()),
            window: Some(WindowPin::sample(false)),
            ..Default::default()
        });
        assert!(menu.rows.len() > 2);
        let (w, h) = (menu.width, menu.height);
        menu.selected = Some(0);
        crate::app::ui::main_window::capture_ui("08-mouse-tools-text", w, h, |dc| menu.paint(dc));
        let files = build(Context {
            items: vec![super::super::selection::Item {
                path: std::path::PathBuf::from(r"C:\示例\文件.txt"),
                directory: false,
            }],
            ..Default::default()
        });
        crate::app::ui::main_window::capture_ui(
            "09-mouse-tools-file",
            files.width,
            files.height,
            |dc| files.paint(dc),
        );
        menu.fit(w, scale(155, menu.dpi));
        let last = menu.rows.len() - 1;
        menu.reveal(last);
        assert!(menu.scroll > 0);
        let r = menu.rows[last].rect;
        let x = r.left + 1;
        let y = (r.top + r.bottom) / 2 - menu.scroll;
        assert_eq!(menu.row_at(x, y), Some(last));
        assert_eq!(menu.row_at(x, menu.viewport().top - 1), None);
    }

    #[test]
    fn window_pin_is_a_separate_toggle_and_preserves_the_source_title() {
        use super::super::actions;
        use crate::app::config::ToolConfig;
        let build = |ctx: Context| {
            let actions = actions::enabled(&ToolConfig::default())
                .into_iter()
                .filter(|a| (a.available)(&ctx))
                .collect();
            Menu::new(ctx, actions, 96)
        };
        for (pinned, label) in [(false, "置顶窗口"), (true, "取消置顶")] {
            let menu = build(Context {
                window: Some(WindowPin::sample(pinned)),
                ..Default::default()
            });
            assert_eq!(menu.title, "窗口操作");
            assert_eq!(menu.rows.len(), 1);
            let row = &menu.rows[0];
            assert!(!row.separator && !row.action.online() && !row.action.uses_image());
            assert_eq!(row.preview.as_deref(), Some("测试窗口"));
            assert_eq!(row.action.menu_label(&menu.context), label);
        }
        let link = build(Context {
            window: Some(WindowPin::sample(false)),
            copied: Target::parse("https://example.org/"),
            ..Default::default()
        });
        assert_eq!(link.title, "已复制网页链接");
        assert_eq!(link.rows.len(), 2);
        assert!(link.rows[1].separator && link.rows[1].action.group == Group::Window);
        let image = build(Context {
            window: Some(WindowPin::sample(true)),
            image: Some(Image {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            }),
            ..Default::default()
        });
        assert!(image.title.contains("1 × 1"));
        assert_eq!(image.image_header, Some(22));
        assert!(image.rows.last().unwrap().separator);
        assert_eq!(
            image.rows.last().unwrap().preview.as_deref(),
            Some("测试窗口")
        );
    }

    #[test]
    fn closing_cancels_pending_context_and_destroys_the_hidden_window() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW};

        let point = POINT { x: 0, y: 0 };
        let hwnd = window(point).unwrap();
        let other = hwnd as isize;
        assert!(
            thread::spawn(move || is_menu_window(other as HWND))
                .join()
                .unwrap()
        );
        let (tx, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        PENDING.replace(Some(Pending {
            source: Source::Desktop,
            point,
            actions: Vec::new(),
            pin: None,
            result,
            cancelled: Arc::clone(&cancelled),
        }));
        unsafe { SendMessageW(hwnd, WM_CLOSE, 0, 0) };
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(tx.send(Context::default()).is_err());
        assert!(WINDOW.get().is_null());
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
    }

    #[test]
    fn image_menu_separates_local_and_ai_actions_and_shows_source_for_mixed_selection() {
        use super::super::actions;
        use crate::app::config::ToolConfig;
        let build = |selected: Option<String>, online: bool| {
            let ctx = Context {
                selected,
                image: Some(Image {
                    width: 3,
                    height: 1,
                    pixels: vec![0; 12],
                }),
                ..Default::default()
            };
            let actions = actions::enabled(&ToolConfig::default())
                .into_iter()
                .filter(|a| (a.available)(&ctx) && (online || !a.online()))
                .collect();
            Menu::new(ctx, actions, 96)
        };
        let m = build(None, true);
        assert!(m.title.contains("3 × 1"));
        assert_eq!(m.image_header, Some(22));
        assert_eq!(m.rows.len(), 7);
        assert_eq!(m.rows.iter().filter(|r| r.separator).count(), 2);
        assert!(matches!(m.rows[3].action.icon, Icon::Todo));
        assert!(m.rows[4].separator && m.rows[4].action.online());
        let local = build(Some("选中文字".into()), false);
        assert_eq!(local.rows.len(), 7);
        assert!(matches!(local.rows[1].action.icon, Icon::Todo));
        assert!(local.rows[2].separator && local.rows[2].action.uses_image());
        let y = local.image_header.unwrap();
        assert!(y > local.rows[1].rect.bottom && y < local.rows[2].rect.top);
        assert!(local.rows.iter().all(|r| !r.action.online()));
    }

    #[test]
    fn folder_search_previews_distinct_sources_once_per_group() {
        use crate::app::config::ToolConfig;
        use crate::mouse_actions::{actions, selection::Item};
        let root = std::env::current_dir().unwrap();
        let folder = root.join("src");
        let mut ctx = Context {
            items: vec![Item {
                path: root.clone(),
                directory: true,
            }],
            copied: Target::parse(&folder.to_string_lossy()),
            ..Default::default()
        };
        ctx.check_folders(true, true, None);
        let actions = actions::enabled(&ToolConfig::default())
            .into_iter()
            .filter(|a| (a.available)(&ctx))
            .collect();
        let menu = Menu::new(ctx, actions, 96);
        let previews = menu
            .rows
            .iter()
            .filter_map(|r| r.preview.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            previews,
            [
                format!("已选 · {}", root.display()),
                format!("剪贴板 · {}", folder.display())
            ]
        );
        assert!(
            menu.rows
                .iter()
                .any(|r| r.action.searches_folder() && r.action.group == Group::Navigate)
        );
        assert!(menu.rows.iter().any(|r| r.action.searches_clipboard_folder() && r.action.group == Group::Clipboard));
    }

    #[test]
    fn lan_menu_prefers_selected_file_over_clipboard_url() {
        use crate::mouse_actions::{actions, selection::Item};
        let ctx = Context {
            items: vec![Item {
                path: r"C:\demo\file.txt".into(),
                directory: false,
            }],
            copied: Target::parse("https://example.org/"),
            ..Default::default()
        };
        let actions = actions::enabled(&Default::default())
            .into_iter()
            .filter(|a| matches!(a.group, Group::Clipboard | Group::Lan) && (a.available)(&ctx))
            .collect();
        let menu = Menu::new(ctx, actions, 96);
        assert_eq!(menu.title, "已选中文件 1 个");
        let clipboard_only = actions::enabled(&Default::default())
            .into_iter()
            .filter(|a| a.group == Group::Clipboard && (a.available)(&menu.context))
            .collect();
        let menu = Menu::new(menu.context, clipboard_only, 96);
        assert_eq!(menu.title, "已复制网页链接");
    }

    #[test]
    fn separators_only_appear_between_visible_groups() {
        use crate::app::config::ToolConfig;
        use crate::mouse_actions::actions::{self, Group};
        use crate::mouse_actions::selection::Item;

        let mut cfg = ToolConfig::default();
        let separators = |cfg: &ToolConfig| {
            let items = vec![Item {
                path: r"C:\demo\folder".into(),
                directory: true,
            }];
            let ctx = Context {
                items,
                ..Default::default()
            };
            let actions = actions::enabled(cfg)
                .into_iter()
                .filter(|a| (a.available)(&ctx))
                .collect();
            let menu = Menu::new(ctx, actions, 96);
            menu.rows
                .iter()
                .filter(|r| r.separator)
                .map(|r| r.action.group)
                .collect::<Vec<_>>()
        };
        assert!(separators(&cfg) == [Group::Navigate, Group::Lan]);
        cfg.settings.insert("copy_path".into(), false.into());
        cfg.settings.insert("copy_name".into(), false.into());
        assert!(separators(&cfg) == [Group::Lan]);
    }

    #[test]
    fn placement_flips_at_edges_and_handles_negative_monitors() {
        assert_eq!(position(-1500, 238, 9, -1920, 0), -1491);
        assert_eq!(position(-1, 238, 9, -1920, 0), -248);
        assert_eq!(position(920, 200, 9, 0, 960), 711);
        assert_eq!(position(5, 238, 9, 0, 210), 0);
    }
}
