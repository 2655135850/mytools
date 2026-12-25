use std::cell::RefCell;
use std::ptr;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CAPTUREBLT, CreateCompatibleDC,
    CreateDIBSection, CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, EndPaint, GetDC, HBITMAP, HDC, InvalidateRect, PAINTSTRUCT,
    PS_SOLID, Rectangle, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, TRANSPARENT,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow,
    GetCursorPos, HHOOK, IDC_CROSS, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE,
    IDC_SIZEWE, KBDLLHOOKSTRUCT, LoadCursorW, PostMessageW, RegisterClassExW, SW_SHOW,
    SetCursor, SetForegroundWindow, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN, WNDCLASSEXW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::app::theme::{
    FontSet, draw_text, fill_round_rect, measure_text_width, rgb, scale,
};
use crate::app::ui::{module_handle, to_wide, window_dpi};
use crate::screenshot::detect::{RectDetector, contains_point, rect_eq, rect_height, rect_width};

const OVERLAY_CLASS_NAME: &str = "MyToolsScreenshotOverlay";
const DRAG_THRESHOLD_PX: i32 = 4;
const HANDLE_HIT_RADIUS: i32 = 7;

const ACCENT_BORDER: u32 = rgb(14, 165, 233); // 高对比天蓝，明暗背景下均清晰可见
const HUD_BG: u32 = rgb(24, 24, 27);
const HUD_TEXT: u32 = rgb(250, 250, 250);
const HANDLE_FILL: u32 = rgb(255, 255, 255);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizeHandle {
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

#[derive(Clone, Copy)]
enum CaptureMode {
    /// 启动默认模式：随鼠标自动识别窗口/界面控件矩形框。
    AutoDetect { rect: RECT },
    /// 左键刚按下：移动超阈值则切换手动拖拽，直接抬起则确认自动识别框。
    PressPending { down_pt: POINT, auto_rect: RECT },
    /// 手动点击长按并拖拽自定义矩形框。
    Dragging { anchor: POINT, current: POINT },
    /// 已框定选区：支持边缘/四角微调或整体平移；右键返回自动识框，Esc 直接退出。
    Selected { rect: RECT },
    /// 正在整体拖动已框定的矩形。
    Moving {
        orig_rect: RECT,
        down_pt: POINT,
        current_rect: RECT,
    },
    /// 正在拖拽 8 个控制点调整已框定矩形的尺寸。
    Resizing {
        orig_rect: RECT,
        handle: ResizeHandle,
        current_rect: RECT,
    },
}

impl CaptureMode {
    fn active_rect(self) -> RECT {
        match self {
            Self::AutoDetect { rect } | Self::Selected { rect } => rect,
            Self::PressPending { auto_rect, .. } => auto_rect,
            Self::Dragging { anchor, current } => rect_from_points(anchor, current),
            Self::Moving { current_rect, .. } | Self::Resizing { current_rect, .. } => current_rect,
        }
    }

    fn show_handles(self) -> bool {
        matches!(
            self,
            Self::Selected { .. } | Self::Moving { .. } | Self::Resizing { .. }
        )
    }
}

/// 离屏冻结屏幕快照（原图 + 预暗化遮罩 + 复用双缓冲），保证高刷零闪烁。
struct ScreenBuffers {
    width: i32,
    height: i32,
    orig_dc: HDC,
    orig_bmp: HBITMAP,
    orig_old: *mut core::ffi::c_void,
    dim_dc: HDC,
    dim_bmp: HBITMAP,
    dim_old: *mut core::ffi::c_void,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_old: *mut core::ffi::c_void,
}

impl ScreenBuffers {
    fn capture(vrect: RECT) -> Result<Self, String> {
        let width = rect_width(vrect).max(1);
        let height = rect_height(vrect).max(1);

        // SAFETY: 捕获全虚拟屏幕为 32 位 DIB，并同步生成暗化底图与复用双缓冲。
        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            if screen_dc.is_null() {
                return Err("获取屏幕设备上下文失败".to_string());
            }

            let Some((orig_dc, orig_bmp, orig_old, orig_bits)) =
                create_dib_surface(screen_dc, width, height)
            else {
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err("创建截图原图缓冲失败".to_string());
            };

            let blit_ok = BitBlt(
                orig_dc,
                0,
                0,
                width,
                height,
                screen_dc,
                vrect.left,
                vrect.top,
                SRCCOPY | CAPTUREBLT,
            );
            if blit_ok == 0 {
                cleanup_surface(orig_dc, orig_bmp, orig_old);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err("抓取屏幕图像失败".to_string());
            }

            let Some((dim_dc, dim_bmp, dim_old, dim_bits)) =
                create_dib_surface(screen_dc, width, height)
            else {
                cleanup_surface(orig_dc, orig_bmp, orig_old);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err("创建截图遮罩缓冲失败".to_string());
            };

            // 单遍极速暗化所有像素（约 55% 亮度），避免依赖 msimg32 AlphaBlend。
            let pixel_count = (width as usize) * (height as usize);
            let src = std::slice::from_raw_parts(orig_bits as *const u32, pixel_count);
            let dst = std::slice::from_raw_parts_mut(dim_bits as *mut u32, pixel_count);
            for (d, &s) in dst.iter_mut().zip(src.iter()) {
                let b = ((s & 0xFF) * 140) >> 8;
                let g = (((s >> 8) & 0xFF) * 140) >> 8;
                let r = (((s >> 16) & 0xFF) * 140) >> 8;
                *d = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }

            let Some((back_dc, back_bmp, back_old, _)) =
                create_dib_surface(screen_dc, width, height)
            else {
                cleanup_surface(dim_dc, dim_bmp, dim_old);
                cleanup_surface(orig_dc, orig_bmp, orig_old);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err("创建截图双缓冲失败".to_string());
            };

            ReleaseDC(ptr::null_mut(), screen_dc);
            SetBkMode(back_dc, TRANSPARENT as i32);

            Ok(Self {
                width,
                height,
                orig_dc,
                orig_bmp,
                orig_old,
                dim_dc,
                dim_bmp,
                dim_old,
                back_dc,
                back_bmp,
                back_old,
            })
        }
    }
}

impl Drop for ScreenBuffers {
    fn drop(&mut self) {
        // SAFETY: 按创建时的兼容 DC/位图句柄逐一还原并释放。
        unsafe {
            cleanup_surface(self.back_dc, self.back_bmp, self.back_old);
            cleanup_surface(self.dim_dc, self.dim_bmp, self.dim_old);
            cleanup_surface(self.orig_dc, self.orig_bmp, self.orig_old);
        }
    }
}

unsafe fn create_dib_surface(
    ref_dc: HDC,
    width: i32,
    height: i32,
) -> Option<(HDC, HBITMAP, *mut core::ffi::c_void, *mut u8)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    };

    unsafe {
        let dc = CreateCompatibleDC(ref_dc);
        if dc.is_null() {
            return None;
        }
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let bmp = CreateDIBSection(ref_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp as _);
        Some((dc, bmp, old, bits as *mut u8))
    }
}

unsafe fn cleanup_surface(dc: HDC, bmp: HBITMAP, old: *mut core::ffi::c_void) {
    unsafe {
        if !dc.is_null() {
            SelectObject(dc, old);
        }
        if !bmp.is_null() {
            DeleteObject(bmp as _);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
    }
}

struct OverlayState {
    dpi: u32,
    fonts: FontSet,
    vrect: RECT,
    buffers: ScreenBuffers,
    detector: RectDetector,
    mode: CaptureMode,
    esc_hook: HHOOK,
}

impl OverlayState {
    fn to_local_rect(&self, screen_rc: RECT) -> RECT {
        RECT {
            left: screen_rc.left - self.vrect.left,
            top: screen_rc.top - self.vrect.top,
            right: screen_rc.right - self.vrect.left,
            bottom: screen_rc.bottom - self.vrect.top,
        }
    }

    fn client_to_screen(&self, x: i32, y: i32) -> POINT {
        POINT {
            x: x + self.vrect.left,
            y: y + self.vrect.top,
        }
    }

    fn clamp_screen_point(&self, pt: POINT) -> POINT {
        POINT {
            x: pt.x.clamp(self.vrect.left, self.vrect.right),
            y: pt.y.clamp(self.vrect.top, self.vrect.bottom),
        }
    }

    fn paint(&self, paint_hdc: HDC) {
        let dc = self.buffers.back_dc;
        let w = self.buffers.width;
        let h = self.buffers.height;

        // SAFETY: 所有内存 DC 与绘图句柄均在本次覆盖层生命周期内有效。
        unsafe {
            // 1. 铺满预暗化遮罩底图
            BitBlt(dc, 0, 0, w, h, self.buffers.dim_dc, 0, 0, SRCCOPY);

            // 2. 高亮显示当前识别/框选矩形内的清晰原图
            let sel_screen = self.mode.active_rect();
            let sel = self.to_local_rect(sel_screen);
            let sel_w = rect_width(sel);
            let sel_h = rect_height(sel);
            if sel_w > 0 && sel_h > 0 {
                BitBlt(
                    dc,
                    sel.left,
                    sel.top,
                    sel_w,
                    sel_h,
                    self.buffers.orig_dc,
                    sel.left,
                    sel.top,
                    SRCCOPY,
                );

                // 3. 绘制 2px 清晰边框（满屏矩形内缩 1px，避免贴边时半像素裁切）
                let border_w = scale(2, self.dpi).max(2);
                let pen = CreatePen(PS_SOLID as i32, border_w, ACCENT_BORDER);
                let old_pen = SelectObject(dc, pen as _);
                let null_brush = windows_sys::Win32::Graphics::Gdi::GetStockObject(
                    windows_sys::Win32::Graphics::Gdi::NULL_BRUSH as i32,
                );
                let old_brush = SelectObject(dc, null_brush);
                if sel_w >= 4 && sel_h >= 4 {
                    Rectangle(dc, sel.left + 1, sel.top + 1, sel.right - 1, sel.bottom - 1);
                } else {
                    Rectangle(dc, sel.left, sel.top, sel.right, sel.bottom);
                }
                SelectObject(dc, old_brush);
                SelectObject(dc, old_pen);
                DeleteObject(pen as _);

                // 4. 在选区确认/调整状态下绘制 8 个极简微调手柄
                if self.mode.show_handles() {
                    let hs = scale(4, self.dpi).max(3);
                    let hpen = CreatePen(PS_SOLID as i32, 1, ACCENT_BORDER);
                    let hbrush = CreateSolidBrush(HANDLE_FILL);
                    let op = SelectObject(dc, hpen as _);
                    let ob = SelectObject(dc, hbrush as _);
                    for (_, pt) in handle_points(sel) {
                        Rectangle(dc, pt.x - hs, pt.y - hs, pt.x + hs + 1, pt.y + hs + 1);
                    }
                    SelectObject(dc, ob);
                    SelectObject(dc, op);
                    DeleteObject(hbrush as _);
                    DeleteObject(hpen as _);
                }

                // 5. 极简尺寸与状态小标牌（不含保存/复制/标注等未要求功能）
                let mode_tag = match self.mode {
                    CaptureMode::AutoDetect { .. } | CaptureMode::PressPending { .. } => {
                        "自动识框 · 点击确认或拖拽框选 · Esc 退出"
                    }
                    CaptureMode::Dragging { .. } => "拖拽框选 · 松开确认 · Esc 退出",
                    CaptureMode::Selected { .. }
                    | CaptureMode::Moving { .. }
                    | CaptureMode::Resizing { .. } => "已选区 · 拖拽可微调 · 右键重选 · Esc 退出",
                };
                let label = format!("{sel_w} × {sel_h}  |  {mode_tag}");
                let pad_x = scale(9, self.dpi);
                let hud_h = scale(24, self.dpi);
                let hud_w = measure_text_width(dc, &label, self.fonts.caption) + pad_x * 2;
                let margin = scale(6, self.dpi);

                let hud_x = sel.left.clamp(margin, (w - hud_w - margin).max(margin));
                let hud_y = if sel.top >= hud_h + margin * 2 {
                    sel.top - hud_h - margin
                } else {
                    (sel.top + margin).min((h - hud_h - margin).max(margin))
                };
                let hud_rc = RECT {
                    left: hud_x,
                    top: hud_y,
                    right: hud_x + hud_w,
                    bottom: hud_y + hud_h,
                };
                fill_round_rect(dc, hud_rc, scale(5, self.dpi), HUD_BG, None);
                draw_text(
                    dc,
                    &label,
                    hud_rc,
                    self.fonts.caption,
                    HUD_TEXT,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
            }

            // 6. 整帧拷贝到窗口 DC
            BitBlt(paint_hdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
        }
    }
}

impl Drop for OverlayState {
    fn drop(&mut self) {
        if !self.esc_hook.is_null() {
            // SAFETY: 退出截图模式时立即卸载临时 Esc 键盘钩子。
            unsafe {
                UnhookWindowsHookEx(self.esc_hook);
            }
            self.esc_hook = ptr::null_mut();
        }
    }
}

thread_local! {
    static OVERLAY_STATE: RefCell<Option<OverlayState>> = const { RefCell::new(None) };
    static ACTIVE_OVERLAY_HWND: RefCell<HWND> = const { RefCell::new(ptr::null_mut()) };
}

/// 启动截图选区动作（自动识框 + 点击长按手动拖拽；Esc 随时退出任意模式）。
pub fn start_capture() -> Result<(), String> {
    // 若已在截图模式中，直接聚焦已有覆盖层，避免重复堆叠。
    let already_open = ACTIVE_OVERLAY_HWND.with(|h| *h.borrow());
    if !already_open.is_null() {
        unsafe {
            SetForegroundWindow(already_open);
            SetFocus(already_open);
        }
        return Ok(());
    }

    // 1. 等待一帧 DWM 合成完成（消除刚隐藏的快捷启动/菜单残留阴影），再冻结屏幕与窗口快照。
    // SAFETY: DwmFlush 同步等待桌面合成器完成当前帧，若未启用 DWM 则安全返回错误并继续。
    unsafe {
        let _ = DwmFlush();
    }
    let mut detector = RectDetector::capture_snapshot();
    let vrect = detector.virtual_rect();
    let buffers = ScreenBuffers::capture(vrect)?;

    let mut cursor = POINT { x: vrect.left, y: vrect.top };
    unsafe {
        GetCursorPos(&mut cursor);
    }
    let initial_rect = detector.hit_test(cursor.x, cursor.y);

    // 2. 创建跨全虚拟屏幕的顶层无边框覆盖层。
    let class_w = to_wide(OVERLAY_CLASS_NAME);
    let hinstance = module_handle();

    // SAFETY: 注册并创建截图覆盖层窗口与临时 Esc 全局钩子。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_CROSS),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_w.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_w.as_ptr(),
            ptr::null(),
            WS_POPUP,
            vrect.left,
            vrect.top,
            rect_width(vrect),
            rect_height(vrect),
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        );
        if hwnd.is_null() {
            return Err("创建截图覆盖层窗口失败".to_string());
        }

        let dpi = window_dpi(hwnd);
        // 仅在截图覆盖层存活期间安装轻量级键盘钩子，确保任意状态按 Esc 都能 100% 退出。
        let esc_hook =
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(esc_keyboard_hook_proc), hinstance, 0);

        let state = OverlayState {
            dpi,
            fonts: FontSet::new(dpi),
            vrect,
            buffers,
            detector,
            mode: CaptureMode::AutoDetect { rect: initial_rect },
            esc_hook,
        };

        OVERLAY_STATE.with(|slot| {
            *slot.borrow_mut() = Some(state);
        });
        ACTIVE_OVERLAY_HWND.with(|h| {
            *h.borrow_mut() = hwnd;
        });

        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        InvalidateRect(hwnd, ptr::null(), 0);
    }

    Ok(())
}

/// 关闭并清理当前截图覆盖层。
pub fn close_capture() {
    let hwnd = ACTIVE_OVERLAY_HWND.with(|h| *h.borrow());
    if !hwnd.is_null() {
        // SAFETY: 释放可能残留的鼠标捕获并销毁覆盖层窗口，触发 WM_DESTROY 释放所有资源。
        unsafe {
            ReleaseCapture();
            DestroyWindow(hwnd);
        }
    }
}

fn rect_from_points(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

fn handle_points(rc: RECT) -> [(ResizeHandle, POINT); 8] {
    let mx = (rc.left + rc.right) / 2;
    let my = (rc.top + rc.bottom) / 2;
    [
        (ResizeHandle::NorthWest, POINT { x: rc.left, y: rc.top }),
        (ResizeHandle::North, POINT { x: mx, y: rc.top }),
        (ResizeHandle::NorthEast, POINT { x: rc.right, y: rc.top }),
        (ResizeHandle::East, POINT { x: rc.right, y: my }),
        (ResizeHandle::SouthEast, POINT { x: rc.right, y: rc.bottom }),
        (ResizeHandle::South, POINT { x: mx, y: rc.bottom }),
        (ResizeHandle::SouthWest, POINT { x: rc.left, y: rc.bottom }),
        (ResizeHandle::West, POINT { x: rc.left, y: my }),
    ]
}

fn hit_test_handle(rc: RECT, pt: POINT, radius: i32) -> Option<ResizeHandle> {
    for (handle, hp) in handle_points(rc) {
        if (pt.x - hp.x).abs() <= radius && (pt.y - hp.y).abs() <= radius {
            return Some(handle);
        }
    }
    None
}

fn apply_resize(orig: RECT, handle: ResizeHandle, pt: POINT, bounds: RECT) -> RECT {
    let px = pt.x.clamp(bounds.left, bounds.right);
    let py = pt.y.clamp(bounds.top, bounds.bottom);
    let mut left = orig.left;
    let mut top = orig.top;
    let mut right = orig.right;
    let mut bottom = orig.bottom;

    match handle {
        ResizeHandle::NorthWest => {
            left = px;
            top = py;
        }
        ResizeHandle::North => {
            top = py;
        }
        ResizeHandle::NorthEast => {
            right = px;
            top = py;
        }
        ResizeHandle::East => {
            right = px;
        }
        ResizeHandle::SouthEast => {
            right = px;
            bottom = py;
        }
        ResizeHandle::South => {
            bottom = py;
        }
        ResizeHandle::SouthWest => {
            left = px;
            bottom = py;
        }
        ResizeHandle::West => {
            left = px;
        }
    }

    RECT {
        left: left.min(right),
        top: top.min(bottom),
        right: left.max(right),
        bottom: top.max(bottom),
    }
}

fn apply_move(orig: RECT, down_pt: POINT, cur_pt: POINT, bounds: RECT) -> RECT {
    let w = rect_width(orig);
    let h = rect_height(orig);
    let dx = cur_pt.x - down_pt.x;
    let dy = cur_pt.y - down_pt.y;
    let max_left = (bounds.right - w).max(bounds.left);
    let max_top = (bounds.bottom - h).max(bounds.top);
    let left = (orig.left + dx).clamp(bounds.left, max_left);
    let top = (orig.top + dy).clamp(bounds.top, max_top);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

fn cursor_for_selected_point(rc: RECT, pt: POINT, radius: i32) -> *const u16 {
    if let Some(handle) = hit_test_handle(rc, pt, radius) {
        return match handle {
            ResizeHandle::NorthWest | ResizeHandle::SouthEast => IDC_SIZENWSE,
            ResizeHandle::NorthEast | ResizeHandle::SouthWest => IDC_SIZENESW,
            ResizeHandle::North | ResizeHandle::South => IDC_SIZENS,
            ResizeHandle::East | ResizeHandle::West => IDC_SIZEWE,
        };
    }
    if contains_point(rc, pt.x, pt.y) {
        IDC_SIZEALL
    } else {
        IDC_CROSS
    }
}

unsafe extern "system" fn esc_keyboard_hook_proc(
    n_code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if n_code >= 0 && lparam != 0 && (wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN)
    {
        // SAFETY: n_code >= 0 时 lparam 指向 KBDLLHOOKSTRUCT。
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if kb.vkCode == VK_ESCAPE as u32 {
            let hwnd = ACTIVE_OVERLAY_HWND.with(|h| *h.borrow());
            if !hwnd.is_null() {
                unsafe {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                return 1;
            }
        }
    }
    // SAFETY: 其他按键保持透传。
    unsafe { CallNextHookEx(ptr::null_mut(), n_code, wparam, lparam) }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                OVERLAY_STATE.with(|slot| {
                    if let Some(state) = slot.borrow().as_ref() {
                        state.paint(hdc);
                    }
                });
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                close_capture();
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETCURSOR => {
            let cursor_id = OVERLAY_STATE.with(|slot| {
                let guard = slot.borrow();
                let Some(state) = guard.as_ref() else {
                    return IDC_CROSS;
                };
                match state.mode {
                    CaptureMode::Selected { rect } => {
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut pt);
                        }
                        let radius = scale(HANDLE_HIT_RADIUS, state.dpi);
                        cursor_for_selected_point(rect, pt, radius)
                    }
                    CaptureMode::Moving { .. } => IDC_SIZEALL,
                    CaptureMode::Resizing { handle, .. } => match handle {
                        ResizeHandle::NorthWest | ResizeHandle::SouthEast => IDC_SIZENWSE,
                        ResizeHandle::NorthEast | ResizeHandle::SouthWest => IDC_SIZENESW,
                        ResizeHandle::North | ResizeHandle::South => IDC_SIZENS,
                        ResizeHandle::East | ResizeHandle::West => IDC_SIZEWE,
                    },
                    _ => IDC_CROSS,
                }
            });
            unsafe {
                SetCursor(LoadCursorW(ptr::null_mut(), cursor_id));
            }
            1
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let need_capture = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let pt = state.clamp_screen_point(state.client_to_screen(x, y));
                let radius = scale(HANDLE_HIT_RADIUS, state.dpi);

                state.mode = match state.mode {
                    CaptureMode::AutoDetect { rect } => CaptureMode::PressPending {
                        down_pt: pt,
                        auto_rect: rect,
                    },
                    CaptureMode::Selected { rect } => {
                        if let Some(handle) = hit_test_handle(rect, pt, radius) {
                            CaptureMode::Resizing {
                                orig_rect: rect,
                                handle,
                                current_rect: rect,
                            }
                        } else if contains_point(rect, pt.x, pt.y) {
                            CaptureMode::Moving {
                                orig_rect: rect,
                                down_pt: pt,
                                current_rect: rect,
                            }
                        } else {
                            // 在已选区外直接按下拖拽，快速重新手绘新矩形框
                            CaptureMode::Dragging {
                                anchor: pt,
                                current: pt,
                            }
                        }
                    }
                    other => other,
                };
                true
            });
            if need_capture {
                unsafe {
                    SetForegroundWindow(hwnd);
                    SetFocus(hwnd);
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let redraw = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let pt = state.clamp_screen_point(state.client_to_screen(x, y));
                match state.mode {
                    CaptureMode::AutoDetect { rect: prev } => {
                        let next = state.detector.hit_test(pt.x, pt.y);
                        if !rect_eq(next, prev) {
                            state.mode = CaptureMode::AutoDetect { rect: next };
                            true
                        } else {
                            false
                        }
                    }
                    CaptureMode::PressPending { down_pt, .. } => {
                        let dx = (pt.x - down_pt.x).abs();
                        let dy = (pt.y - down_pt.y).abs();
                        if dx >= DRAG_THRESHOLD_PX || dy >= DRAG_THRESHOLD_PX {
                            state.mode = CaptureMode::Dragging {
                                anchor: down_pt,
                                current: pt,
                            };
                            true
                        } else {
                            false
                        }
                    }
                    CaptureMode::Dragging { anchor, .. } => {
                        state.mode = CaptureMode::Dragging {
                            anchor,
                            current: pt,
                        };
                        true
                    }
                    CaptureMode::Moving {
                        orig_rect, down_pt, ..
                    } => {
                        let next = apply_move(orig_rect, down_pt, pt, state.vrect);
                        state.mode = CaptureMode::Moving {
                            orig_rect,
                            down_pt,
                            current_rect: next,
                        };
                        true
                    }
                    CaptureMode::Resizing {
                        orig_rect, handle, ..
                    } => {
                        let next = apply_resize(orig_rect, handle, pt, state.vrect);
                        state.mode = CaptureMode::Resizing {
                            orig_rect,
                            handle,
                            current_rect: next,
                        };
                        true
                    }
                    CaptureMode::Selected { .. } => false,
                }
            });
            if redraw {
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            unsafe {
                ReleaseCapture();
            }
            let redraw = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let pt = state.clamp_screen_point(state.client_to_screen(x, y));
                match state.mode {
                    CaptureMode::PressPending { auto_rect, .. } => {
                        if rect_width(auto_rect) >= 4 && rect_height(auto_rect) >= 4 {
                            state.mode = CaptureMode::Selected { rect: auto_rect };
                        } else {
                            let detected = state.detector.hit_test(pt.x, pt.y);
                            state.mode = CaptureMode::AutoDetect { rect: detected };
                        }
                        true
                    }
                    CaptureMode::Dragging { anchor, .. } => {
                        let rc = rect_from_points(anchor, pt);
                        if rect_width(rc) >= 4 && rect_height(rc) >= 4 {
                            state.mode = CaptureMode::Selected { rect: rc };
                        } else {
                            let detected = state.detector.hit_test(pt.x, pt.y);
                            state.mode = CaptureMode::AutoDetect { rect: detected };
                        }
                        true
                    }
                    CaptureMode::Moving { current_rect, .. } => {
                        state.mode = CaptureMode::Selected { rect: current_rect };
                        true
                    }
                    CaptureMode::Resizing { current_rect, .. } => {
                        if rect_width(current_rect) >= 4 && rect_height(current_rect) >= 4 {
                            state.mode = CaptureMode::Selected { rect: current_rect };
                        } else {
                            let detected = state.detector.hit_test(pt.x, pt.y);
                            state.mode = CaptureMode::AutoDetect { rect: detected };
                        }
                        true
                    }
                    _ => false,
                }
            });
            if redraw {
                unsafe {
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            // 右键行为：在已选区状态取消当前选区并回到自动识框；在自动识框状态直接退出截图。
            let should_close = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return true;
                };
                match state.mode {
                    CaptureMode::AutoDetect { .. } => true,
                    _ => {
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut pt);
                        }
                        let detected = state.detector.hit_test(pt.x, pt.y);
                        state.mode = CaptureMode::AutoDetect { rect: detected };
                        false
                    }
                }
            });
            if should_close {
                close_capture();
            } else {
                unsafe {
                    ReleaseCapture();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
            0
        }
        WM_CLOSE => {
            close_capture();
            0
        }
        WM_DESTROY => {
            ACTIVE_OVERLAY_HWND.with(|h| {
                if *h.borrow() == hwnd {
                    *h.borrow_mut() = ptr::null_mut();
                }
            });
            OVERLAY_STATE.with(|slot| {
                *slot.borrow_mut() = None;
            });
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_move_and_resize_stay_clamped_and_normalized() {
        let bounds = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let orig = RECT {
            left: 100,
            top: 100,
            right: 300,
            bottom: 250,
        };

        // 平移不越出虚拟屏幕右/下边界
        let moved = apply_move(orig, POINT { x: 150, y: 150 }, POINT { x: 2500, y: 1500 }, bounds);
        assert_eq!(moved.left, 1720);
        assert_eq!(moved.right, 1920);
        assert_eq!(moved.top, 930);
        assert_eq!(moved.bottom, 1080);

        // 反向拖过对边自动翻转规范化
        let flipped = apply_resize(orig, ResizeHandle::SouthEast, POINT { x: 40, y: 50 }, bounds);
        assert_eq!(
            (flipped.left, flipped.top, flipped.right, flipped.bottom),
            (40, 50, 100, 100)
        );
    }
}
