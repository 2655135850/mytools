use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, IsIconic, IsWindowVisible, PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_APP, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows_sys::core::{GUID, HRESULT};

const MIN_ELEMENT_SIDE: i32 = 8;
const UIA_MAX_DEPTH: usize = 24;
const UIA_MAX_NODES: usize = 240;
const UIA_BUDGET: Duration = Duration::from_millis(90);

// 经本地 Windows SDK uiautomationclient.h 核实的 COM GUID 与 vtable 槽位。
const CLSID_CUI_AUTOMATION: GUID = GUID {
    data1: 0xFF48_DBA4,
    data2: 0x60EF,
    data3: 0x4201,
    data4: [0xAA, 0x87, 0x54, 0x10, 0x3E, 0xEF, 0x59, 0x4E],
};

const IID_IUI_AUTOMATION: GUID = GUID {
    data1: 0x30CB_E57D,
    data2: 0xD9D0,
    data3: 0x452A,
    data4: [0xAB, 0x13, 0x7A, 0xC5, 0xAC, 0x48, 0x25, 0xEE],
};

/// 获取跨所有显示器的虚拟桌面物理矩形。
pub fn virtual_screen_rect() -> RECT {
    // SAFETY: 读取标准虚拟屏幕系统指标。
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }
}

struct TopWindow {
    hwnd: HWND,
    rect: RECT,
    child_rects: Option<Vec<RECT>>,
    pending: Option<Receiver<Vec<RECT>>>,
    last_probe: Option<POINT>,
    uia_rects: Vec<RECT>,
}

/// 截图会话内的多层矩形自动识别器：
/// Z 序顶层窗口（DWM 真实边界） + 子 HWND + 按需缓存的 UI Automation 控件矩形 + 显示器兜底。
pub struct RectDetector {
    virtual_rect: RECT,
    monitors: Vec<RECT>,
    windows: Vec<TopWindow>,
    owner: HWND,
}

impl RectDetector {
    /// 在覆盖层窗口显示之前采集当前屏幕可见窗口快照。
    pub fn capture_snapshot() -> Self {
        let virtual_rect = virtual_screen_rect();
        let monitors = collect_monitors();
        let windows = collect_top_windows(virtual_rect);
        Self {
            virtual_rect,
            monitors,
            windows,
            owner: ptr::null_mut(),
        }
    }

    pub fn attach(&mut self, owner: HWND) {
        self.owner = owner;
    }

    pub fn virtual_rect(&self) -> RECT {
        self.virtual_rect
    }

    /// 根据物理屏幕坐标 `(x, y)` 返回最贴合的自动识别矩形。
    pub fn hit_test(&mut self, x: i32, y: i32) -> RECT {
        // 1. 先按真实从前到后的 Z 序定位最上层可见顶层窗口，防止底层窗口穿透误识。
        let top_idx = self
            .windows
            .iter()
            .position(|w| contains_point(w.rect, x, y));

        if let Some(idx) = top_idx {
            let top = &mut self.windows[idx];
            let children = top
                .child_rects
                .get_or_insert_with(|| collect_child_rects(top.hwnd, top.rect));
            if let Some(pending) = &top.pending {
                match pending.try_recv() {
                    Ok(rects) => {
                        // 只缓存本次截图中的有限数量矩形，避免在相邻小图之间移动时反复闪回大窗口。
                        if top.uia_rects.len() + rects.len() > UIA_MAX_NODES * 4 {
                            top.uia_rects.clear();
                        }
                        for rect in rects {
                            if !top.uia_rects.iter().any(|&r| rect_eq(r, rect)) {
                                top.uia_rects.push(rect);
                            }
                        }
                        top.pending = None;
                    }
                    Err(TryRecvError::Disconnected) => {
                        top.pending = None;
                    }
                    Err(TryRecvError::Empty) => {}
                }
            }
            if top
                .last_probe
                .is_none_or(|p| x.abs_diff(p.x) >= 6 || y.abs_diff(p.y) >= 6)
                && top.pending.is_none()
                && !self.owner.is_null()
                && let Some(worker) = uia_worker()
            {
                let (tx, rx) = mpsc::channel();
                let job = Probe {
                    target: top.hwnd as isize,
                    owner: self.owner as isize,
                    clip: top.rect,
                    cursor: POINT { x, y },
                    reply: tx,
                };
                if worker.try_send(job).is_ok() {
                    top.pending = Some(rx);
                    top.last_probe = Some(POINT { x, y });
                }
            }
            // 先呈现 HWND 结果，异步 UIA 返回后仅细化当前鼠标下的识别框。
            let candidates = std::iter::once(top.rect)
                .chain(children.iter().copied())
                .chain(top.uia_rects.iter().copied());
            if let Some(best) = smallest_containing(candidates, x, y) {
                return best;
            }
            return top.rect;
        }

        // 2. 桌面空白区域回落到鼠标所在显示器矩形。
        for &mon in &self.monitors {
            if contains_point(mon, x, y) {
                return mon;
            }
        }

        self.virtual_rect
    }
}

/// 从候选矩形集合中选出包含 `(x, y)` 且面积最小的有效矩形。
fn smallest_containing(candidates: impl Iterator<Item = RECT>, x: i32, y: i32) -> Option<RECT> {
    candidates
        .filter(|&rc| {
            contains_point(rc, x, y)
                && rect_width(rc) >= MIN_ELEMENT_SIDE
                && rect_height(rc) >= MIN_ELEMENT_SIDE
        })
        .min_by_key(|&rc| rect_area(rc))
}

pub fn rect_eq(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

pub fn contains_point(rc: RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

pub fn rect_width(rc: RECT) -> i32 {
    (rc.right - rc.left).max(0)
}

pub fn rect_height(rc: RECT) -> i32 {
    (rc.bottom - rc.top).max(0)
}

pub fn rect_area(rc: RECT) -> i64 {
    rect_width(rc) as i64 * rect_height(rc) as i64
}

pub fn intersect_rect(a: RECT, b: RECT) -> Option<RECT> {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right);
    let bottom = a.bottom.min(b.bottom);
    if right > left && bottom > top {
        Some(RECT {
            left,
            top,
            right,
            bottom,
        })
    } else {
        None
    }
}

fn collect_monitors() -> Vec<RECT> {
    let mut monitors: Vec<RECT> = Vec::new();
    // SAFETY: 同步枚举显示器并收集各自物理矩形。
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(monitor_enum_proc),
            &mut monitors as *mut Vec<RECT> as LPARAM,
        );
    }
    monitors
}

unsafe extern "system" fn monitor_enum_proc(
    _hmon: HMONITOR,
    _hdc: HDC,
    rc: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    if !rc.is_null() && lparam != 0 {
        // SAFETY: 回调在 EnumDisplayMonitors 同步栈帧内执行，指针有效。
        unsafe {
            let list = &mut *(lparam as *mut Vec<RECT>);
            list.push(*rc);
        }
    }
    1
}

struct EnumTopCtx {
    virtual_rect: RECT,
    results: Vec<TopWindow>,
}

fn collect_top_windows(virtual_rect: RECT) -> Vec<TopWindow> {
    let mut ctx = EnumTopCtx {
        virtual_rect,
        results: Vec::new(),
    };
    // SAFETY: EnumWindows 按屏幕 Z 序同步枚举全部顶层窗口。
    unsafe {
        EnumWindows(
            Some(top_window_enum_proc),
            &mut ctx as *mut EnumTopCtx as LPARAM,
        );
    }
    ctx.results
}

unsafe extern "system" fn top_window_enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    if hwnd.is_null() || lparam == 0 {
        return 1;
    }
    // SAFETY: 仅只读查询窗口可见性、扩展边框与子控件矩形。
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return 1;
        }

        // 跳过 Windows 虚拟桌面/UWP 隐藏的 cloaked 窗口
        let mut cloaked: u32 = 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if hr == 0 && cloaked != 0 {
            return 1;
        }

        // 跳过全穿透透明浮层窗口
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TRANSPARENT) != 0 && (ex_style & WS_EX_LAYERED) != 0 {
            return 1;
        }

        // 跳过桌面壁纸宿主（让桌面空白处落到显示器矩形）及本程序隐藏宿主窗
        let class_name = window_class_name(hwnd);
        if matches!(
            class_name.as_str(),
            "Progman"
                | "WorkerW"
                | "MyToolsTrayHostWindow"
                | "MyToolsScreenshotOverlay"
                | "Windows.UI.Core.CoreWindow"
                | "EdgeUiInputTopWndClass"
                | "Shell_Dim"
        ) {
            return 1;
        }

        let mut raw_rect: RECT = std::mem::zeroed();
        let dwm_hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut raw_rect as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        if dwm_hr != 0 && GetWindowRect(hwnd, &mut raw_rect) == 0 {
            return 1;
        }

        let ctx = &mut *(lparam as *mut EnumTopCtx);
        let Some(clipped) = intersect_rect(raw_rect, ctx.virtual_rect) else {
            return 1;
        };
        if rect_width(clipped) < MIN_ELEMENT_SIDE || rect_height(clipped) < MIN_ELEMENT_SIDE {
            return 1;
        }

        ctx.results.push(TopWindow {
            hwnd,
            rect: clipped,
            child_rects: None,
            pending: None,
            last_probe: None,
            uia_rects: Vec::new(),
        });
    }
    1
}

struct EnumChildCtx {
    parent_clip: RECT,
    rects: Vec<RECT>,
}

fn collect_child_rects(parent: HWND, parent_clip: RECT) -> Vec<RECT> {
    let mut ctx = EnumChildCtx {
        parent_clip,
        rects: Vec::new(),
    };
    // SAFETY: 同步枚举父窗口内的所有可见子 HWND。
    unsafe {
        EnumChildWindows(
            parent,
            Some(child_window_enum_proc),
            &mut ctx as *mut EnumChildCtx as LPARAM,
        );
    }
    ctx.rects
}

unsafe extern "system" fn child_window_enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    if hwnd.is_null() || lparam == 0 {
        return 1;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let mut raw: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut raw) == 0 {
            return 1;
        }
        let ctx = &mut *(lparam as *mut EnumChildCtx);
        if let Some(clipped) = intersect_rect(raw, ctx.parent_clip)
            && rect_width(clipped) >= MIN_ELEMENT_SIDE
            && rect_height(clipped) >= MIN_ELEMENT_SIDE
            && !rect_eq(clipped, ctx.parent_clip)
        {
            ctx.rects.push(clipped);
        }
    }
    1
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: 传入定长栈缓冲区读取窗口类名。
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

pub const WM_DETECTION_READY: u32 = WM_APP + 97;

struct Probe {
    target: isize,
    owner: isize,
    clip: RECT,
    cursor: POINT,
    reply: mpsc::Sender<Vec<RECT>>,
}

// UIA 可等待其他应用的无障碍提供方。整个进程只使用一个后台工作线程和一个待处理位置。
fn uia_worker() -> Option<&'static SyncSender<Probe>> {
    static WORKER: OnceLock<Option<SyncSender<Probe>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel::<Probe>(1);
            std::thread::Builder::new()
                .name("screenshot-uia".into())
                .spawn(move || {
                    let session = UiaSession::new();
                    for job in receiver {
                        let rects = session
                            .as_ref()
                            .map(|s| {
                                s.collect_window_rects(job.target as HWND, job.clip, job.cursor)
                            })
                            .unwrap_or_default();
                        if job.reply.send(rects).is_ok() {
                            unsafe {
                                PostMessageW(job.owner as HWND, WM_DETECTION_READY, 0, 0);
                            }
                        }
                    }
                })
                .ok()?;
            Some(sender)
        })
        .as_ref()
}

/// 轻量 COM UI Automation 会话封装，用于识别浏览器/VS Code/Electron/WinUI 内部面板与控件矩形。
struct UiaSession {
    com_initialized: bool,
    automation: *mut c_void,
    walker: *mut c_void,
}

impl UiaSession {
    fn new() -> Option<Self> {
        // SAFETY: 在专用工作线程按 MTA 模式初始化 COM 并创建 CUIAutomation 实例。
        unsafe {
            let init_hr = CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32);
            // S_OK (0) 或 S_FALSE (1) 需要配对 CoUninitialize；RPC_E_CHANGED_MODE 表示线程已以其他模式初始化。
            let com_initialized = init_hr == 0 || init_hr == 1;
            if init_hr < 0 && init_hr != -2147417850 {
                return None;
            }

            let mut automation: *mut c_void = ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_CUI_AUTOMATION,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IUI_AUTOMATION,
                &mut automation,
            );
            if hr < 0 || automation.is_null() {
                if com_initialized {
                    CoUninitialize();
                }
                return None;
            }

            let mut walker: *mut c_void = ptr::null_mut();
            let walker_hr = uia_get_raw_view_walker(automation, &mut walker);
            if walker_hr < 0 || walker.is_null() {
                com_release(automation);
                if com_initialized {
                    CoUninitialize();
                }
                return None;
            }

            Some(Self {
                com_initialized,
                automation,
                walker,
            })
        }
    }

    fn collect_window_rects(&self, hwnd: HWND, clip: RECT, cursor: POINT) -> Vec<RECT> {
        let mut search = Search {
            cursor,
            visited: 0,
            deadline: Instant::now() + UIA_BUDGET,
            rects: Vec::new(),
        };

        // SAFETY: 所有获取到的 COM 指针都在函数返回前配对 Release。
        unsafe {
            let mut root: *mut c_void = ptr::null_mut();
            if uia_element_from_handle(self.automation, hwnd, &mut root) < 0 || root.is_null() {
                return Vec::new();
            }
            self.walk_children(root, clip, 0, &mut search);
            com_release(root);
        }
        search.rects
    }

    unsafe fn walk_children(
        &self,
        parent: *mut c_void,
        clip: RECT,
        depth: usize,
        search: &mut Search,
    ) {
        if depth >= UIA_MAX_DEPTH || search.exhausted() {
            return;
        }

        let mut child: *mut c_void = ptr::null_mut();
        // SAFETY: walker 与 parent 均为有效 COM 指针。
        if unsafe { walker_get_first_child(self.walker, parent, &mut child) } < 0 || child.is_null()
        {
            return;
        }

        while !child.is_null() {
            if search.exhausted() {
                unsafe {
                    com_release(child);
                }
                break;
            }

            search.visited += 1;
            let mut raw_rc: RECT = unsafe { std::mem::zeroed() };
            let got_rc = unsafe { elem_get_bounding_rect(child, &mut raw_rc) } >= 0;

            // 原始视图保留图片、图标及无独立边界的布局节点，优先走鼠标所在的分支。
            if !got_rc || rect_area(raw_rc) == 0 {
                unsafe {
                    self.walk_children(child, clip, depth + 1, search);
                }
            } else if contains_point(raw_rc, search.cursor.x, search.cursor.y)
                && let Some(clipped) = intersect_rect(raw_rc, clip)
                && rect_width(clipped) >= MIN_ELEMENT_SIDE
                && rect_height(clipped) >= MIN_ELEMENT_SIDE
            {
                let mut offscreen: i32 = 0;
                let _ = unsafe { elem_get_is_offscreen(child, &mut offscreen) };
                if offscreen == 0 {
                    search.rects.push(clipped);
                    unsafe {
                        self.walk_children(child, clipped, depth + 1, search);
                    }
                }
            }

            let mut next: *mut c_void = ptr::null_mut();
            let next_hr = unsafe { walker_get_next_sibling(self.walker, child, &mut next) };
            unsafe {
                com_release(child);
            }
            if next_hr < 0 {
                break;
            }
            child = next;
        }
    }
}

struct Search {
    cursor: POINT,
    visited: usize,
    deadline: Instant,
    rects: Vec<RECT>,
}

impl Search {
    fn exhausted(&self) -> bool {
        self.visited >= UIA_MAX_NODES || Instant::now() >= self.deadline
    }
}

impl Drop for UiaSession {
    fn drop(&mut self) {
        // SAFETY: 逆序释放 COM 接口并按需配对调用 CoUninitialize。
        unsafe {
            if !self.walker.is_null() {
                com_release(self.walker);
            }
            if !self.automation.is_null() {
                com_release(self.automation);
            }
            if self.com_initialized {
                CoUninitialize();
            }
        }
    }
}

#[inline]
unsafe fn vtbl_slot(obj: *mut c_void, slot: usize) -> *const c_void {
    // SAFETY: COM 对象首字段为指向虚函数表指针数组的 lpVtbl。
    unsafe {
        let vtbl = *(obj as *const *const *const c_void);
        *vtbl.add(slot)
    }
}

unsafe fn com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: IUnknown::Release 固定位于 vtable 槽位 2。
    unsafe {
        let f: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(vtbl_slot(obj, 2));
        f(obj);
    }
}

unsafe fn uia_element_from_handle(
    automation: *mut c_void,
    hwnd: HWND,
    out_elem: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: IUIAutomation::ElementFromHandle 位于 vtable 槽位 6。
    unsafe {
        let f: extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(automation, 6));
        f(automation, hwnd, out_elem)
    }
}

unsafe fn uia_get_raw_view_walker(
    automation: *mut c_void,
    out_walker: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: IUIAutomation::get_RawViewWalker 位于 vtable 槽位 16。
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(automation, 16));
        f(automation, out_walker)
    }
}

unsafe fn walker_get_first_child(
    walker: *mut c_void,
    elem: *mut c_void,
    out_child: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: IUIAutomationTreeWalker::GetFirstChildElement 位于 vtable 槽位 4。
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(walker, 4));
        f(walker, elem, out_child)
    }
}

unsafe fn walker_get_next_sibling(
    walker: *mut c_void,
    elem: *mut c_void,
    out_next: *mut *mut c_void,
) -> HRESULT {
    // SAFETY: IUIAutomationTreeWalker::GetNextSiblingElement 位于 vtable 槽位 6。
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vtbl_slot(walker, 6));
        f(walker, elem, out_next)
    }
}

unsafe fn elem_get_is_offscreen(elem: *mut c_void, out_flag: *mut i32) -> HRESULT {
    // SAFETY: IUIAutomationElement::get_CurrentIsOffscreen 位于 vtable 槽位 38。
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
            std::mem::transmute(vtbl_slot(elem, 38));
        f(elem, out_flag)
    }
}

unsafe fn elem_get_bounding_rect(elem: *mut c_void, out_rect: *mut RECT) -> HRESULT {
    // SAFETY: IUIAutomationElement::get_CurrentBoundingRectangle 位于 vtable 槽位 43。
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut RECT) -> HRESULT =
            std::mem::transmute(vtbl_slot(elem, 43));
        f(elem, out_rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_smallest_valid_containing_rect() {
        let window_rc = RECT {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 800,
        };
        let panel_rc = RECT {
            left: 20,
            top: 20,
            right: 400,
            bottom: 500,
        };
        let button_rc = RECT {
            left: 50,
            top: 60,
            right: 150,
            bottom: 100,
        };
        let tiny_noise = RECT {
            left: 70,
            top: 70,
            right: 74,
            bottom: 74,
        };
        let candidates = [window_rc, panel_rc, button_rc, tiny_noise];

        let to_tuple = |o: Option<RECT>| o.map(|r| (r.left, r.top, r.right, r.bottom));
        assert_eq!(
            to_tuple(smallest_containing(candidates.iter().copied(), 72, 72)),
            to_tuple(Some(button_rc))
        );
        assert_eq!(
            to_tuple(smallest_containing(candidates.iter().copied(), 300, 300)),
            to_tuple(Some(panel_rc))
        );
        assert_eq!(
            to_tuple(smallest_containing(candidates.iter().copied(), 800, 600)),
            to_tuple(Some(window_rc))
        );
        assert!(smallest_containing(candidates.iter().copied(), 1200, 900).is_none());
    }
}
