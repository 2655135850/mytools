use super::geometry::{
    ResizeHandle, apply_move, apply_resize, handle_points, hit_test_handle, rect_from_points,
};
use super::toolbar::{self, Action, Ink, InkView, Toolbar};
use super::{annotation, output, pin, recognition, scroll};
use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::Graphics::Gdi::{BLACKNESS, BLENDFUNCTION, GdiAlphaBlend, PatBlt};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_DELETE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EN_CHANGE, GetDlgItem, IDC_HAND, SW_HIDE, WM_CANCELMODE, WM_CAPTURECHANGED, WM_COMMAND,
    WM_CTLCOLOREDIT, WS_CLIPCHILDREN,
};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CAPTUREBLT, CreateCompatibleDC,
    CreateDIBSection, CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, EndPaint, GdiFlush, GetDC, HBITMAP, HDC, InvalidateRect,
    PAINTSTRUCT, PS_SOLID, Rectangle, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, TRANSPARENT,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CreateWindowExW, DefWindowProcW,
    DestroyWindow, GetCursorPos, HHOOK, IDC_CROSS, IDC_SIZEALL, KBDLLHOOKSTRUCT, LoadCursorW,
    PostMessageW, RegisterClassExW, SW_SHOW, SetCursor, SetForegroundWindow, SetWindowsHookExW,
    ShowWindow, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WM_SYSKEYDOWN, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

use crate::app::theme::{FontSet, draw_text, fill_round_rect, measure_text_width, rgb, scale};
use crate::app::ui::{module_handle, to_wide, window_dpi};
use crate::screenshot::detect::{RectDetector, contains_point, rect_eq, rect_height, rect_width};

const OVERLAY_CLASS_NAME: &str = "PanToolsScreenshotOverlay";
const DRAG_THRESHOLD_PX: i32 = 4;
const HANDLE_HIT_RADIUS: i32 = 7;

const ACCENT_BORDER: u32 = rgb(14, 165, 233); // 高对比天蓝，明暗背景下均清晰可见
const HUD_BG: u32 = rgb(24, 24, 27);
const HUD_TEXT: u32 = rgb(250, 250, 250);
const HANDLE_FILL: u32 = rgb(255, 255, 255);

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
    orig_bits: *const u32,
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
            if blit_ok == 0 || GdiFlush() == 0 {
                cleanup_surface(orig_dc, orig_bmp, orig_old);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err("抓取屏幕图像失败".to_string());
            }

            let Some((dim_dc, dim_bmp, dim_old, _)) = create_dib_surface(screen_dc, width, height)
            else {
                cleanup_surface(orig_dc, orig_bmp, orig_old);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err("创建截图遮罩缓冲失败".to_string());
            };

            // 在黑底上混合冻结画面，避免调试构建在 UI 线程逐像素计算暗化。
            PatBlt(dim_dc, 0, 0, width, height, BLACKNESS);
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: 140,
                AlphaFormat: 0,
            };
            if GdiAlphaBlend(
                dim_dc, 0, 0, width, height, orig_dc, 0, 0, width, height, blend,
            ) == 0
            {
                BitBlt(dim_dc, 0, 0, width, height, orig_dc, 0, 0, SRCCOPY);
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
                orig_bits: orig_bits.cast(),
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
    fn detect(&self, detector: &mut RectDetector, pt: POINT) -> RECT {
        // 原图是自顶向下的 BGRA DIB，BitBlt 后已同步，整个冻结期间只读，随 self 释放。
        let data = unsafe {
            std::slice::from_raw_parts(self.orig_bits, self.width as usize * self.height as usize)
        };
        detector.hit_test(data, pt)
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

pub(super) unsafe fn create_dib_surface(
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

pub(super) unsafe fn cleanup_surface(dc: HDC, bmp: HBITMAP, old: *mut core::ffi::c_void) {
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
    save_folder: Option<PathBuf>,
    scroll_interval: Duration,
    ink: Ink,
    pressed: Option<Action>,
    scroll: Option<scroll::Session>,
    long_image: Option<output::Image>,
    notice: Option<String>,
}

impl OverlayState {
    fn detect_at(&mut self, pt: POINT) -> RECT {
        self.buffers.detect(&mut self.detector, pt)
    }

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

    fn monitor(&self) -> RECT {
        toolbar::monitor_bounds(self.mode.active_rect(), self.vrect)
    }

    fn toolbar(&self) -> Option<Toolbar> {
        if !matches!(self.mode, CaptureMode::Selected { .. }) {
            return None;
        }
        Some(Toolbar::new(
            self.to_local_rect(self.mode.active_rect()),
            self.to_local_rect(self.monitor()),
            self.dpi,
            &self.ink,
        ))
    }

    fn fixed_selection(&self) -> bool {
        self.long_image.is_some() || self.ink.tool.is_some() || self.ink.marked()
    }

    fn image_size(&self) -> (i32, i32) {
        let rect = self.mode.active_rect();
        self.long_image
            .as_ref()
            .map(|img| (img.width, img.height))
            .unwrap_or((rect_width(rect), rect_height(rect)))
    }

    fn ink_view(&self) -> InkView {
        let (width, height) = self.image_size();
        InkView {
            rect: self.mode.active_rect(),
            width,
            height,
            dpi: self.dpi,
        }
    }

    fn export(&self, action: Action) -> Result<output::Image, String> {
        let rc = self.to_local_rect(self.mode.active_rect());
        let mut image = if let Some(image) = &self.long_image {
            image.clone()
        } else {
            output::from_dc(
                self.buffers.orig_dc,
                rc.left,
                rc.top,
                rect_width(rc),
                rect_height(rc),
            )?
        };
        if action != Action::Pin {
            self.ink.apply(&mut image);
        }
        Ok(image)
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

                if let Some(image) = &self.long_image {
                    image.paint(dc, sel.left, sel.top, sel_w, sel_h);
                }
                let (iw, ih) = self.image_size();
                self.ink.paint(
                    dc,
                    InkView {
                        rect: sel,
                        ..self.ink_view()
                    },
                );

                // 3. 绘制 2px 清晰边框（满屏矩形内缩 1px，避免贴边时半像素裁切）
                let border_w = scale(2, self.dpi).max(2);
                let pen = CreatePen(PS_SOLID, border_w, ACCENT_BORDER);
                let old_pen = SelectObject(dc, pen as _);
                let null_brush = windows_sys::Win32::Graphics::Gdi::GetStockObject(
                    windows_sys::Win32::Graphics::Gdi::NULL_BRUSH,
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
                if self.mode.show_handles() && !self.fixed_selection() {
                    let hs = scale(4, self.dpi).max(3);
                    let hpen = CreatePen(PS_SOLID, 1, ACCENT_BORDER);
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

                // 尺寸按导出图像的实际像素显示。
                let mode_tag = match self.mode {
                    CaptureMode::AutoDetect { .. } | CaptureMode::PressPending { .. } => {
                        "单击选中 · 双击贴图 · 拖拽框选 · Esc 退出"
                    }
                    CaptureMode::Dragging { .. } => "拖拽框选 · 松开确认 · Esc 退出",
                    CaptureMode::Selected { .. } if self.notice.is_some() => {
                        self.notice.as_deref().unwrap_or_default()
                    }
                    CaptureMode::Selected { .. } if self.ink.text_clipped() => {
                        "文字超出选区 · 请减小字号或缩短内容"
                    }
                    CaptureMode::Selected { .. } if self.ink.editing() => {
                        "输入文字 · Enter 完成 · Esc 取消"
                    }
                    CaptureMode::Selected { .. } if self.ink.tool == Some(Action::Text) => {
                        "单击添加或选中 · 双击修改 · Del 删除 · Ctrl+Z 撤销"
                    }
                    CaptureMode::Selected { .. } if self.ink.tool == Some(Action::Box) => {
                        "拖动移动 · 拖动控制点缩放 · Del 删除 · Ctrl+Z 撤销"
                    }
                    CaptureMode::Selected { .. } if self.ink.tool == Some(Action::Arrow) => {
                        "拖动绘制 · 拖动两端调整方向 · Del 删除 · Ctrl+Z 撤销"
                    }
                    CaptureMode::Selected { .. } if self.ink.tool == Some(Action::Delete) => {
                        "单击标注删除 · 移开再松手取消 · Ctrl+Z 恢复"
                    }
                    CaptureMode::Selected { .. } if self.ink.tool.is_some() => {
                        "拖动绘制 · Del 删除当前笔迹 · Ctrl+Z 撤销"
                    }
                    CaptureMode::Selected { .. } if self.fixed_selection() => {
                        "双击贴图 · Enter 复制 · Ctrl+S 保存 · 右键重选"
                    }
                    CaptureMode::Selected { .. }
                    | CaptureMode::Moving { .. }
                    | CaptureMode::Resizing { .. } => "双击贴图 · 拖拽微调 · 右键重选 · Esc 退出",
                };
                let label = format!("{iw} × {ih}  |  {mode_tag}");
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

            if let Some(bar) = self.toolbar() {
                bar.paint(
                    dc,
                    &self.fonts,
                    self.dpi,
                    &self.ink,
                    self.long_image.is_some(),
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

/// 启动截图选区。输入文字时 Esc 先取消当前编辑。
pub fn start_capture(
    save_folder: Option<PathBuf>,
    scroll_interval: Duration,
) -> Result<(), String> {
    // 若已在截图模式中，直接聚焦已有覆盖层，避免重复堆叠。
    let already_open = ACTIVE_OVERLAY_HWND.with(|h| *h.borrow());
    if !already_open.is_null() {
        if OVERLAY_STATE.with(|slot| {
            slot.try_borrow()
                .ok()
                .is_none_or(|s| s.as_ref().is_some_and(|s| s.scroll.is_some()))
        }) {
            return Ok(());
        }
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

    let mut cursor = POINT {
        x: vrect.left,
        y: vrect.top,
    };
    unsafe {
        GetCursorPos(&mut cursor);
    }
    let initial_rect = buffers.detect(&mut detector, cursor);

    // 2. 创建跨全虚拟屏幕的顶层无边框覆盖层。
    let class_w = to_wide(OVERLAY_CLASS_NAME);
    let hinstance = module_handle();

    // SAFETY: 注册并创建截图覆盖层窗口与临时 Esc 全局钩子。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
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
            WS_POPUP | WS_CLIPCHILDREN,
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
        // 钩子随截图会话释放，长截图隐藏覆盖层时也能响应 Esc。
        let esc_hook =
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(esc_keyboard_hook_proc), hinstance, 0);

        detector.attach(hwnd);
        PostMessageW(hwnd, super::detect::WM_DETECTION_READY, 0, 0);
        let state = OverlayState {
            dpi,
            fonts: FontSet::new(dpi),
            vrect,
            buffers,
            detector,
            mode: CaptureMode::AutoDetect { rect: initial_rect },
            esc_hook,
            save_folder,
            scroll_interval,
            ink: Ink::default(),
            pressed: None,
            scroll: None,
            long_image: None,
            notice: None,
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
        // 长截图外部点击可能已由同线程的其他窗口开始拖动，只释放覆盖层自己的捕获。
        unsafe {
            if GetCapture() == hwnd {
                ReleaseCapture();
            }
            DestroyWindow(hwnd);
        }
    }
}

fn cursor_for_selected_point(rc: RECT, pt: POINT, radius: i32) -> *const u16 {
    if let Some(handle) = hit_test_handle(rc, pt, radius) {
        return handle.cursor();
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
                    if !GetDlgItem(hwnd, annotation::INPUT).is_null()
                        || windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(hwnd)
                            == 0
                    {
                        return CallNextHookEx(ptr::null_mut(), n_code, wparam, lparam);
                    }
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                return 1;
            }
        }
    }
    // SAFETY: 其他按键保持透传。
    unsafe { CallNextHookEx(ptr::null_mut(), n_code, wparam, lparam) }
}

fn redraw(hwnd: HWND) {
    unsafe {
        InvalidateRect(hwnd, ptr::null(), 0);
    }
}

// EDIT 的创建、聚焦和销毁都会同步发送窗口消息，须在释放状态借用后执行。
fn show_input(hwnd: HWND) {
    let info = OVERLAY_STATE.with(|slot| {
        let guard = slot.borrow();
        let state = guard.as_ref()?;
        Some((
            state.toolbar()?.palette?.input?,
            state.fonts.body,
            state.ink.text().to_owned(),
        ))
    });
    if let Some((area, font, text)) = info {
        if !annotation::show_input(hwnd, area, font, &text) {
            OVERLAY_STATE.with_borrow_mut(|slot| {
                if let Some(s) = slot {
                    s.ink.finish_text(false);
                    s.notice = Some("无法创建文字输入框".into());
                }
            });
        }
        redraw(hwnd);
    }
}

fn finish_input(hwnd: HWND, save: bool) -> bool {
    let input = unsafe { GetDlgItem(hwnd, annotation::INPUT) };
    if input.is_null() {
        return false;
    }
    OVERLAY_STATE.with_borrow_mut(|slot| {
        if let Some(s) = slot {
            s.ink.finish_text(save);
        }
    });
    unsafe {
        DestroyWindow(input);
        SetFocus(hwnd);
    }
    redraw(hwnd);
    true
}

fn run_action(hwnd: HWND, action: Action) -> Result<(), String> {
    if action.is_style() {
        let Some((style, dpi)) =
            OVERLAY_STATE.with_borrow(|slot| slot.as_ref().map(|s| (s.ink.style(), s.dpi)))
        else {
            return Ok(());
        };
        if let Some(next) = style.change(hwnd, action, dpi) {
            OVERLAY_STATE.with_borrow_mut(|slot| {
                if let Some(s) = slot {
                    s.ink.apply_style(next, s.ink_view());
                }
            });
        }
        unsafe {
            let edit = GetDlgItem(hwnd, annotation::INPUT);
            if !edit.is_null() {
                SetFocus(edit);
            }
        }
        redraw(hwnd);
        return Ok(());
    }
    {
        let editing = finish_input(hwnd, !matches!(action, Action::Cancel | Action::Undo));
        if matches!(action, Action::Confirm | Action::Cancel) || (editing && action == Action::Undo)
        {
            return Ok(());
        }
    }
    let payload = OVERLAY_STATE.with(|slot| {
        let mut guard = slot.borrow_mut();
        let state = guard.as_mut()?;
        if !matches!(state.mode, CaptureMode::Selected { .. })
            || state.scroll.is_some()
            || state.ink.drawing()
        {
            return None;
        }
        state.notice = None;
        match action {
            Action::Delete if !state.ink.marked() && state.ink.tool != Some(Action::Delete) => None,
            Action::Pen | Action::Box | Action::Arrow | Action::Text | Action::Delete => {
                state
                    .ink
                    .set_tool((state.ink.tool != Some(action)).then_some(action));
                None
            }
            Action::Undo => {
                state.ink.undo();
                None
            }
            Action::Scroll if state.long_image.is_some() || state.ink.marked() => {
                state.notice = Some("请在涂鸦前开始长截图，右键可重选".into());
                None
            }
            _ => Some((
                state.export(action),
                state.mode.active_rect(),
                state.save_folder.clone(),
                state.scroll_interval,
                if action == Action::Pin {
                    state.ink.for_pin()
                } else {
                    Ink::default()
                },
            )),
        }
    });
    redraw(hwnd);
    let Some((image, rect, folder, scroll_interval, pin_ink)) = payload else {
        return Ok(());
    };
    let image = image?;
    match action {
        Action::Save => {
            output::save_to_folder(&image, folder.as_deref())?;
        }
        Action::Copy => output::copy(hwnd, &image)?,
        Action::Pin => pin::show(image, rect.left, rect.top, folder, pin_ink)?,
        Action::Ocr => recognition::copy_text_async(image)?,
        Action::AiOcr => crate::ai::submit(crate::ai::Request::Extract(image)),
        Action::Translate => crate::ai::submit(crate::ai::Request::TranslateImage(image)),
        Action::Scroll => {
            let session = scroll::Session::start(hwnd, rect, image, scroll_interval)?;
            OVERLAY_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.scroll = Some(session);
                }
            });
            unsafe {
                ShowWindow(hwnd, SW_HIDE);
            }
            return Ok(());
        }
        _ => return Ok(()),
    }
    close_capture();
    Ok(())
}

fn activate(hwnd: HWND, action: Action) {
    if let Err(err) = run_action(hwnd, action) {
        OVERLAY_STATE.with(|slot| {
            if let Some(state) = slot.borrow_mut().as_mut() {
                state.notice = Some(err);
            }
        });
        redraw(hwnd);
    }
}

fn finish_scroll(hwnd: HWND, copy: bool) {
    let session =
        OVERLAY_STATE.with(|slot| slot.borrow_mut().as_mut().and_then(|s| s.scroll.take()));
    let Some(session) = session else {
        return;
    };
    let image = session.finish();
    // 直接复制原尺寸拼接结果。剪贴板被占用时保留长图，让用户可在编辑界面重试。
    let notice = if copy {
        match output::copy(hwnd, &image) {
            Ok(()) => {
                close_capture();
                return;
            }
            Err(message) => Some(message),
        }
    } else {
        None
    };
    OVERLAY_STATE.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            let bounds = state.monitor();
            let pad = scale(48, state.dpi)
                .min(rect_height(bounds) / 4)
                .min(rect_width(bounds) / 4);
            let area = RECT {
                left: bounds.left + pad,
                right: bounds.right - pad,
                top: bounds.top + pad,
                bottom: bounds.bottom - pad,
            };
            let rect = toolbar::fit_image(area, image.width, image.height);
            state.mode = CaptureMode::Selected { rect };
            state.ink = Ink::default();
            state.long_image = Some(image);
            state.notice = notice;
        }
    });
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
    redraw(hwnd);
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLOREDIT => annotation::input_colors(wparam as HDC),
        WM_COMMAND
            if (wparam & 0xffff) == annotation::INPUT as usize
                && wparam >> 16 == EN_CHANGE as usize =>
        {
            let text = crate::app::ui::get_window_text(lparam as HWND);
            OVERLAY_STATE.with_borrow_mut(|slot| {
                if let Some(state) = slot {
                    state.ink.update_text(&text, state.ink_view());
                }
            });
            redraw(hwnd);
            0
        }
        annotation::FINISH => {
            if unsafe { GetDlgItem(hwnd, annotation::INPUT) } == lparam as HWND {
                if wparam == 0x53 {
                    activate(hwnd, Action::Save);
                } else {
                    finish_input(hwnd, wparam as u16 == VK_RETURN);
                }
            }
            0
        }
        super::detect::WM_DETECTION_READY => {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            let changed = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                if let Some(state) = guard.as_mut()
                    && let CaptureMode::AutoDetect { rect } = state.mode
                {
                    let next = state.detect_at(pt);
                    state.mode = CaptureMode::AutoDetect { rect: next };
                    return !rect_eq(next, rect);
                }
                false
            });
            if changed {
                redraw(hwnd);
            }
            0
        }
        scroll::WM_SCROLL_DONE | scroll::WM_SCROLL_COPY => {
            finish_scroll(hwnd, msg == scroll::WM_SCROLL_COPY);
            0
        }
        scroll::WM_SCROLL_CANCEL => {
            close_capture();
            0
        }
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
                if !finish_input(hwnd, false) {
                    close_capture();
                }
                return 0;
            }
            if wparam as u16 == VK_DELETE {
                let deleted = OVERLAY_STATE.with_borrow_mut(|slot| {
                    slot.as_mut()
                        .is_some_and(|state| state.ink.delete_selected())
                });
                if deleted {
                    redraw(hwnd);
                }
                return 0;
            }
            let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
            let action = match (wparam as u16, ctrl) {
                (VK_RETURN, _) | (0x43, true) => Some(Action::Copy),
                (0x53, true) => Some(Action::Save),
                (0x5a, true) => Some(Action::Undo),
                _ => None,
            };
            if let Some(action) = action {
                activate(hwnd, action);
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETCURSOR if wparam as HWND == hwnd => {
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
                        let local = POINT {
                            x: pt.x - state.vrect.left,
                            y: pt.y - state.vrect.top,
                        };
                        if state.toolbar().is_some_and(|bar| bar.contains(local)) {
                            return IDC_HAND;
                        }
                        if state.fixed_selection() {
                            return state.ink.cursor(pt, state.ink_view());
                        }
                        let radius = scale(HANDLE_HIT_RADIUS, state.dpi);
                        cursor_for_selected_point(rect, pt, radius)
                    }
                    CaptureMode::Moving { .. } => IDC_SIZEALL,
                    CaptureMode::Resizing { handle, .. } => handle.cursor(),
                    _ => IDC_CROSS,
                }
            });
            unsafe {
                SetCursor(LoadCursorW(ptr::null_mut(), cursor_id));
            }
            1
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            // 双击的第一击已删除顶层标注，第二击不能误删下层内容。
            if msg == WM_LBUTTONDBLCLK
                && OVERLAY_STATE.with_borrow(|slot| {
                    slot.as_ref().is_some_and(|s| {
                        s.ink.tool == Some(Action::Delete)
                            && !s.toolbar().is_some_and(|bar| bar.contains(POINT { x, y }))
                    })
                })
            {
                return 0;
            }
            let text_click = OVERLAY_STATE.with_borrow_mut(|slot| {
                let state = slot.as_mut()?;
                if state.ink.tool != Some(Action::Text) || state.toolbar()?.contains(POINT { x, y })
                {
                    return None;
                }
                if state.ink.editing() {
                    return Some(false);
                }
                let pt = state.client_to_screen(x, y);
                let view = state.ink_view();
                (contains_point(view.rect, pt.x, pt.y)
                    && state.ink.start_text(pt, view, msg == WM_LBUTTONDBLCLK))
                .then_some(true)
            });
            if let Some(begin) = text_click {
                if begin {
                    show_input(hwnd);
                } else {
                    finish_input(hwnd, true);
                }
                return 0;
            }
            if msg == WM_LBUTTONDBLCLK && OVERLAY_STATE.with(|slot| {
                slot.borrow().as_ref().is_some_and(|state| {
                    let pt = state.client_to_screen(x, y);
                    matches!(state.mode, CaptureMode::Selected { rect } if contains_point(rect, pt.x, pt.y))
                        && state.ink.tool.is_none()
                        && !state.toolbar().is_some_and(|bar| bar.contains(POINT { x, y }))
                })
            }) {
                activate(hwnd, Action::Pin);
                return 0;
            }
            let need_capture = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let pt = state.clamp_screen_point(state.client_to_screen(x, y));
                if let Some(bar) = state.toolbar() {
                    let local = POINT { x, y };
                    if bar.contains(local) {
                        state.pressed = bar.hit(local);
                        return state.pressed.is_some();
                    }
                }
                state.notice = None;
                if state.fixed_selection() {
                    if contains_point(state.mode.active_rect(), pt.x, pt.y) {
                        let started = state.ink.begin(pt, state.ink_view());
                        if !started {
                            redraw(hwnd);
                        }
                        return started;
                    }
                    return false;
                }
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
                if state.ink.drawing() {
                    state.ink.extend(pt, state.ink_view());
                    return true;
                }
                match state.mode {
                    CaptureMode::AutoDetect { rect: prev } => {
                        let next = state.detect_at(pt);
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
            let (pressed, clicked, drawn) = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return (None, None, false);
                };
                let pressed = state.pressed.take();
                let clicked = if pressed.is_some() {
                    state.toolbar().and_then(|bar| bar.hit(POINT { x, y }))
                } else {
                    None
                };
                let drawn = state.ink.drawing();
                if drawn {
                    state
                        .ink
                        .extend(state.client_to_screen(x, y), state.ink_view());
                    state.ink.finish();
                }
                (pressed, clicked, drawn)
            });
            unsafe {
                ReleaseCapture();
            }
            if let Some(action) = pressed {
                if clicked == Some(action) {
                    activate(hwnd, action);
                }
                return 0;
            }
            if drawn {
                redraw(hwnd);
                return 0;
            }
            let redraw = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return false;
                };
                let pt = state.clamp_screen_point(state.client_to_screen(x, y));
                // 删空标注后仍可撤销，但旧像素坐标不能带到调整过的选区。
                let selection_changed = match state.mode {
                    CaptureMode::Dragging { .. } => true,
                    CaptureMode::Moving {
                        orig_rect,
                        current_rect,
                        ..
                    }
                    | CaptureMode::Resizing {
                        orig_rect,
                        current_rect,
                        ..
                    } => !rect_eq(orig_rect, current_rect),
                    _ => false,
                };
                if selection_changed && state.ink.can_undo() {
                    state.ink = Ink::default();
                }
                match state.mode {
                    CaptureMode::PressPending { auto_rect, .. } => {
                        if rect_width(auto_rect) >= 4 && rect_height(auto_rect) >= 4 {
                            state.mode = CaptureMode::Selected { rect: auto_rect };
                        } else {
                            let detected = state.detect_at(pt);
                            state.mode = CaptureMode::AutoDetect { rect: detected };
                        }
                        true
                    }
                    CaptureMode::Dragging { anchor, .. } => {
                        let rc = rect_from_points(anchor, pt);
                        if rect_width(rc) >= 4 && rect_height(rc) >= 4 {
                            state.mode = CaptureMode::Selected { rect: rc };
                        } else {
                            let detected = state.detect_at(pt);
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
                            let detected = state.detect_at(pt);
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
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            OVERLAY_STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    if state.ink.drawing() {
                        state.ink.cancel_drag();
                        redraw(hwnd);
                    }
                    state.pressed = None;
                }
            });
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_RBUTTONUP => {
            if finish_input(hwnd, false) {
                return 0;
            }
            // 右键行为：在已选区状态取消当前选区并回到自动识框；在自动识框状态直接退出截图。
            let should_close = OVERLAY_STATE.with(|slot| {
                let mut guard = slot.borrow_mut();
                let Some(state) = guard.as_mut() else {
                    return true;
                };
                match state.mode {
                    CaptureMode::AutoDetect { .. } => true,
                    _ => {
                        state.ink = Ink::default();
                        state.long_image = None;
                        state.pressed = None;
                        state.notice = None;
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut pt);
                        }
                        let detected = state.detect_at(pt);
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
            drop(OVERLAY_STATE.with(|slot| slot.borrow_mut().take()));
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden_overlay() -> (HWND, HDC) {
        use crate::app::theme::fill_rect;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let wc = WNDCLASSW {
                lpszClassName: windows_sys::w!("PanTools.AnnotationTest"),
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: module_handle(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE,
                wc.lpszClassName,
                ptr::null(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                800,
                440,
                ptr::null_mut(),
                ptr::null_mut(),
                wc.hInstance,
                ptr::null(),
            );
            assert!(!hwnd.is_null());
            let vrect = RECT {
                left: 0,
                top: 0,
                right: 800,
                bottom: 440,
            };
            let rect = RECT {
                left: 80,
                top: 60,
                right: 720,
                bottom: 285,
            };
            let surface = || create_dib_surface(ptr::null_mut(), 800, 440).unwrap();
            let (orig_dc, orig_bmp, orig_old, bits) = surface();
            let (dim_dc, dim_bmp, dim_old, _) = surface();
            let (back_dc, back_bmp, back_old, _) = surface();
            fill_rect(orig_dc, vrect, rgb(246, 248, 250));
            fill_rect(dim_dc, vrect, rgb(65, 69, 76));
            SetBkMode(back_dc, TRANSPARENT as i32);
            let buffers = ScreenBuffers {
                width: 800,
                height: 440,
                orig_dc,
                orig_bmp,
                orig_old,
                orig_bits: bits.cast(),
                dim_dc,
                dim_bmp,
                dim_old,
                back_dc,
                back_bmp,
                back_old,
            };
            OVERLAY_STATE.with_borrow_mut(|s| {
                *s = Some(OverlayState {
                    dpi: 96,
                    fonts: FontSet::new(96),
                    vrect,
                    buffers,
                    detector: RectDetector::capture_snapshot(),
                    mode: CaptureMode::Selected { rect },
                    esc_hook: ptr::null_mut(),
                    save_folder: None,
                    scroll_interval: Duration::from_secs(1),
                    ink: Ink::default(),
                    pressed: None,
                    scroll: None,
                    long_image: None,
                    notice: None,
                })
            });
            (hwnd, dim_dc)
        }
    }

    #[test]
    fn hidden_overlay_deletes_an_arrow_and_discards_old_history_on_reselection() {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let (hwnd, dc) = hidden_overlay();
            let drag = |from, to| {
                SendMessageW(hwnd, WM_LBUTTONDOWN, 0, from);
                SendMessageW(hwnd, WM_MOUSEMOVE, 0, to);
                SendMessageW(hwnd, WM_LBUTTONUP, 0, to);
            };
            let export = || {
                OVERLAY_STATE
                    .with_borrow(|slot| slot.as_ref().unwrap().export(Action::Copy).unwrap())
            };
            let empty = export();
            run_action(hwnd, Action::Arrow).unwrap();
            drag(180 | (126 << 16), 390 | (126 << 16));
            let annotated = export();
            assert!(annotated.pixels != empty.pixels);
            OVERLAY_STATE.with_borrow(|slot| {
                let state = slot.as_ref().unwrap();
                state.paint(dc);
                let preview = output::from_dc(dc, 375, 131, 1, 1).unwrap();
                assert_eq!(preview.pixels, [48, 65, 230, 255]);
                assert_eq!(state.export(Action::Pin).unwrap().pixels, empty.pixels);
            });
            SendMessageW(hwnd, WM_KEYDOWN, VK_DELETE as usize, 0);
            assert!(export().pixels == empty.pixels);
            run_action(hwnd, Action::Undo).unwrap();
            assert!(export().pixels == annotated.pixels);
            run_action(hwnd, Action::Delete).unwrap();
            let point = 250 | (126 << 16);
            drag(point, point);
            assert!(export().pixels == empty.pixels);
            run_action(hwnd, Action::Delete).unwrap();
            drag(20 | (20 << 16), 140 | (90 << 16));
            run_action(hwnd, Action::Undo).unwrap();
            OVERLAY_STATE.with_borrow(|slot| {
                let state = slot.as_ref().unwrap();
                assert_eq!(state.image_size(), (120, 70));
                assert!(!state.ink.marked() && !state.ink.can_undo());
            });
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn hidden_text_input_previews_commits_and_cancels() {
        use crate::app::ui::set_window_text;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe {
            let (hwnd, dim_dc) = hidden_overlay();
            let key = |h, key| {
                SendMessageW(h, WM_KEYDOWN, key as usize, 0);
                let mut msg = std::mem::zeroed();
                assert_ne!(
                    PeekMessageW(
                        &mut msg,
                        hwnd,
                        annotation::FINISH,
                        annotation::FINISH,
                        PM_REMOVE
                    ),
                    0
                );
                DispatchMessageW(&msg);
            };
            run_action(hwnd, Action::Text).unwrap();
            let pos = 180 | (126 << 16);
            SendMessageW(hwnd, WM_LBUTTONDOWN, 0, pos);
            let edit = GetDlgItem(hwnd, annotation::INPUT);
            assert!(!edit.is_null());
            set_window_text(edit, "重要提示 & PanTools");
            run_action(hwnd, Action::Color(rgb(66, 118, 255))).unwrap();
            run_action(hwnd, Action::Size(27)).unwrap();
            OVERLAY_STATE.with_borrow(|slot| {
                let state = slot.as_ref().unwrap();
                assert_eq!(state.ink.text(), "重要提示 & PanTools");
                state.paint(dim_dc);
                let preview = output::from_dc(dim_dc, 180, 126, 400, 60).unwrap();
                assert!(
                    preview
                        .pixels
                        .as_chunks::<4>()
                        .0
                        .contains(&[255, 118, 66, 255])
                );
            });
            key(edit, VK_RETURN);
            assert!(GetDlgItem(hwnd, annotation::INPUT).is_null());
            let exported =
                || OVERLAY_STATE.with_borrow(|s| s.as_ref().unwrap().export(Action::Copy).unwrap());
            let before = exported();
            assert!(
                before
                    .pixels
                    .as_chunks::<4>()
                    .0
                    .contains(&[255, 118, 66, 255])
            );
            SendMessageW(hwnd, WM_LBUTTONDBLCLK, 0, pos);
            let edit = GetDlgItem(hwnd, annotation::INPUT);
            assert_eq!(crate::app::ui::get_window_text(edit), "重要提示 & PanTools");
            set_window_text(edit, "取消修改");
            key(edit, VK_ESCAPE);
            assert!(before.pixels == exported().pixels);
            assert_eq!(IsWindowVisible(hwnd), 0);
            DestroyWindow(hwnd);
        }
    }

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
        let moved = apply_move(
            orig,
            POINT { x: 150, y: 150 },
            POINT { x: 2500, y: 1500 },
            bounds,
        );
        assert_eq!(moved.left, 1720);
        assert_eq!(moved.right, 1920);
        assert_eq!(moved.top, 930);
        assert_eq!(moved.bottom, 1080);

        // 反向拖过对边自动翻转规范化
        let flipped = apply_resize(
            orig,
            ResizeHandle::SouthEast,
            POINT { x: 40, y: 50 },
            bounds,
        );
        assert_eq!(
            (flipped.left, flipped.top, flipped.right, flipped.bottom),
            (40, 50, 100, 100)
        );
    }
}
