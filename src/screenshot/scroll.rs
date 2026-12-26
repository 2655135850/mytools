use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use std::{mem, ptr};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::detect::{contains_point, rect_height};
use super::output::Image;
use super::scroll_view::{COPY, DONE, MODE, View};
use crate::app::ui::{module_handle, popup};

pub const WM_SCROLL_DONE: u32 = WM_APP + 44;
pub const WM_SCROLL_CANCEL: u32 = WM_APP + 45;
const WM_USER_WHEEL: u32 = WM_APP + 46;
pub const WM_SCROLL_COPY: u32 = WM_APP + 47;
const WM_USER_CLICK: u32 = WM_APP + 48;
const WHEEL_INTERVAL: Duration = Duration::from_millis(95);
const SETTLE: Duration = Duration::from_millis(560);
const MAX_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
struct Row {
    hash: u64,
    textured: bool,
}

/// 少量采样列生成逐行签名。拼接时只用实际移动过的行投票，避开固定页眉、页脚。
fn rows(image: &Image) -> Vec<Row> {
    let width = image.width as usize;
    // 排除两侧可能随滚动移动的滚动条，仅影响匹配，不裁切导出的图像。
    let margin = (width / 14).min(20);
    let content = width - 2 * margin;
    let columns = content.min(96);
    image
        .pixels
        .chunks_exact(width * 4)
        .map(|bytes| {
            let mut first = None;
            let mut hash = 0xcbf29ce484222325u64;
            let mut textured = false;
            for column in 0..columns {
                let x = margin + (column * 2 + 1) * content / (columns * 2);
                let i = x * 4;
                let pixel = u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], 0]);
                if first.is_some_and(|v| v != pixel) {
                    textured = true;
                }
                first.get_or_insert(pixel);
                hash = (hash ^ u64::from(pixel)).wrapping_mul(0x100000001b3);
            }
            Row { hash, textured }
        })
        .collect()
}

/// 返回向下滚动的像素数，以及新帧中远离粘性页眉/页脚的一条实际重叠行。
fn overlap(old: &[Row], new: &[Row]) -> Option<(usize, usize)> {
    let height = old.len();
    let probes: Vec<_> = (1..height)
        .filter(|&y| old[y] != new[y] && (new[y].textured || new[y].hash != new[y - 1].hash))
        .step_by((height / 512).max(1))
        .collect();
    let mut best_score = 0;
    let mut best = None;
    for shift in 1..=height.saturating_sub((height / 5).max(8)) {
        let mut matched = 0;
        let mut examined = 0;
        let mut first = 0;
        let mut last = 0;
        for &y in &probes {
            if y + shift >= height {
                break;
            }
            examined += 1;
            if new[y].hash == old[y + shift].hash {
                if matched == 0 {
                    first = y;
                }
                last = y;
                matched += 1;
            }
        }
        if matched >= 4 && matched * 3 >= examined * 2 && last - first >= 3 && matched > best_score
        {
            best_score = matched;
            best = Some((shift, (first + last) / 2));
        }
    }
    best
}

struct Stitch {
    image: Image,
    previous: Vec<Row>,
}
impl Stitch {
    fn new(image: Image) -> Self {
        Self {
            previous: rows(&image),
            image,
        }
    }
    fn append(&mut self, next: &Image) -> Result<bool, String> {
        let current = rows(next);
        if self.previous == current {
            return Ok(false);
        }
        let Some((shift, join)) = overlap(&self.previous, &current) else {
            // 鼠标悬停、输入光标闪烁等局部刷新不会产生可拼接的新页面。
            let changed_rows = self
                .previous
                .iter()
                .zip(&current)
                .filter(|(a, b)| a != b)
                .count();
            if changed_rows <= (current.len() / 16).max(4) {
                return Ok(false);
            }
            return Err("重叠不足 · 请稍往回滚".into());
        };
        let stride = next.width as usize * 4;
        let extra = shift * stride;
        if extra > MAX_BYTES.saturating_sub(self.image.pixels.len()) {
            return Err("已达长图大小上限，可点击完成".into());
        }
        self.image
            .pixels
            .try_reserve(extra)
            .map_err(|_| "内存不足，可完成已捕获部分")?;
        let old_join = self.image.height as usize - current.len() + shift + join;
        self.image.pixels.truncate(old_join * stride);
        self.image
            .pixels
            .extend_from_slice(&next.pixels[join * stride..]);
        self.image.height += shift as i32;
        self.previous = current;
        Ok(true)
    }
}

struct Capture {
    owner: HWND,
    rect: RECT,
    view: View,
    stitch: Option<Stitch>,
    status: String,
    manual: bool,
    target: HWND,
    next_auto: Option<Instant>,
    auto_interval: Duration,
    sample_at: Option<Instant>,
    settle_at: Option<Instant>,
    idle: u8,
    closing: bool,
}

thread_local! {
    static SCROLL_BAR: Cell<HWND> = const { Cell::new(ptr::null_mut()) };
}

// 放行原始输入，已由全局快捷键消费的按键不再触发取消。窗口命中判断留给预览窗。
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let result = CallNextHookEx(ptr::null_mut(), code, wp, lp);
        let bar = SCROLL_BAR.get();
        if code >= 0 && result == 0 && lp != 0 && !bar.is_null() {
            let mouse = &*(lp as *const MSLLHOOKSTRUCT);
            if wp == WM_MOUSEWHEEL as usize {
                PostMessageW(
                    bar,
                    WM_USER_WHEEL,
                    mouse.mouseData as usize,
                    position(mouse.pt),
                );
            } else if popup::is_mouse_down(wp) {
                PostMessageW(bar, WM_USER_CLICK, mouse.pt.x as usize, mouse.pt.y as isize);
            }
        }
        result
    }
}

fn position(pt: POINT) -> LPARAM {
    ((pt.x as u16 as u32) | ((pt.y as u16 as u32) << 16)) as LPARAM
}

/// 覆盖层拥有会话。窗口过程可在显隐或重绘期间重入，GWLP_USERDATA 只借用稳定的堆地址。
pub struct Session {
    capture: Box<RefCell<Capture>>,
    hook: HHOOK,
}

impl Session {
    fn prepare(
        owner: HWND,
        rect: RECT,
        first: Image,
        auto_interval: Duration,
    ) -> Result<Box<RefCell<Capture>>, String> {
        first.validate()?;
        if first.width != rect.right - rect.left
            || first.height != rect.bottom - rect.top
            || first.height < 16
            || first.width < 8
        {
            return Err("长截图选区过小或尺寸无效，请重新框选".into());
        }
        if first.pixels.len() > MAX_BYTES {
            return Err("长截图选区过大，请缩小范围".into());
        }
        let view = View::new(owner, rect, Some(bar_proc))?;
        let bar = view.bar;
        view.refresh(&first);
        let capture = Box::new(RefCell::new(Capture {
            owner,
            rect,
            view,
            stitch: Some(Stitch::new(first)),
            status: "移入自动滚动 · 滚轮接管".into(),
            manual: false,
            target: ptr::null_mut(),
            next_auto: None,
            auto_interval,
            sample_at: None,
            settle_at: None,
            idle: 0,
            closing: false,
        }));
        unsafe {
            SetWindowLongPtrW(bar, GWLP_USERDATA, ptr::from_ref(capture.as_ref()) as isize);
        }
        Ok(capture)
    }

    pub fn start(
        owner: HWND,
        rect: RECT,
        first: Image,
        auto_interval: Duration,
    ) -> Result<Self, String> {
        let capture = Self::prepare(owner, rect, first, auto_interval)?;
        let bar = capture.borrow().view.bar;
        unsafe {
            if SetTimer(bar, 1, 45, None) == 0 {
                return Err("无法启动长截图计时器".into());
            }
            let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module_handle(), 0);
            if hook.is_null() {
                return Err("无法监听长截图鼠标操作".into());
            }
            SCROLL_BAR.set(bar);
            capture.borrow().view.show();
            Ok(Self { capture, hook })
        }
    }

    pub fn finish(mut self) -> Image {
        self.capture
            .get_mut()
            .stitch
            .take()
            .expect("长截图会话持有图像")
            .image
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        SCROLL_BAR.set(ptr::null_mut());
        unsafe {
            UnhookWindowsHookEx(self.hook);
        }
    }
}

impl Capture {
    fn hint(&mut self, text: &str) {
        if self.status != text {
            self.status = text.to_owned();
            unsafe {
                InvalidateRect(self.view.bar, ptr::null(), 0);
            }
        }
    }

    fn set_manual(&mut self, manual: bool) {
        self.manual = manual;
        self.next_auto = None;
        self.idle = 0;
        self.view.refresh_mode();
        self.hint(if manual {
            "手动 · 向下滚轮拼接"
        } else {
            "移入自动滚动 · 滚轮接管"
        });
    }

    fn hovered(&self, pt: POINT) -> Option<(HWND, HWND)> {
        if !contains_point(self.rect, pt.x, pt.y) {
            return None;
        }
        unsafe {
            let hovered = WindowFromPoint(pt);
            let root = GetAncestor(hovered, GA_ROOT);
            if root.is_null()
                || root == self.view.bar
                || root == self.owner
                || (!self.target.is_null() && self.target != root)
            {
                return None;
            }
            Some((hovered, root))
        }
    }

    fn wheel(&mut self, pt: POINT, delta: i16) {
        let Some((_, root)) = self.hovered(pt) else {
            return;
        };
        self.target = root;
        if !self.manual {
            self.set_manual(true);
        }
        if delta > 0 {
            self.hint("已暂停 · 向下滚动继续");
            self.sample_at = None;
            self.settle_at = None;
            return;
        }
        // 连续滚动时定期采集重叠帧，停下后再补一帧包含平滑滚动的尾部。
        let now = Instant::now();
        self.sample_at.get_or_insert(now + WHEEL_INTERVAL);
        self.settle_at = Some(now + SETTLE);
    }

    fn sample(&mut self, settled: bool) {
        let Some(stitch) = &mut self.stitch else {
            return;
        };
        match self
            .view
            .sample(self.rect)
            .and_then(|frame| stitch.append(&frame))
        {
            Ok(true) => {
                self.idle = 0;
                self.view.refresh(&stitch.image);
                self.hint(if self.manual {
                    "手动 · 向下滚轮拼接"
                } else {
                    "自动滚动 · 移出暂停"
                });
            }
            Ok(false) if settled && !self.manual => {
                self.idle = self.idle.saturating_add(1);
                if self.idle >= 3 {
                    self.hint("页面未移动 · 可手动或完成");
                }
            }
            Err(message) if settled => {
                // 暂时缺少重叠时保留最后成功帧，允许用户回滚后继续拼接。
                self.set_manual(true);
                self.hint(&message);
            }
            _ => {}
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.settle_at.is_some_and(|t| now >= t) {
            self.settle_at = None;
            self.sample_at = None;
            self.sample(true);
        } else if self.sample_at.is_some_and(|t| now >= t) {
            self.sample_at = None;
            self.sample(false);
        }
        if self.manual {
            return;
        }
        unsafe {
            let mut pt: POINT = mem::zeroed();
            if GetCursorPos(&mut pt) == 0 {
                return;
            }
            let Some((hovered, root)) = self.hovered(pt) else {
                if self.next_auto.take().is_some() {
                    self.idle = 0;
                    self.hint("已暂停 · 移入选区继续");
                }
                return;
            };
            if self.next_auto.is_none() {
                self.next_auto = Some(now + self.auto_interval);
                self.hint("自动滚动 · 滚轮接管");
            }
            if self.idle >= 3 || self.settle_at.is_some() || self.next_auto.is_some_and(|t| now < t)
            {
                return;
            }
            self.target = root;
            // 滚动指针下的控件，不依赖原窗口是否仍有输入焦点。
            if PostMessageW(
                hovered,
                WM_MOUSEWHEEL,
                ((-120i16 as u16 as u32) << 16) as usize,
                position(pt),
            ) == 0
            {
                self.set_manual(true);
            } else {
                self.next_auto = Some(now + self.auto_interval);
                self.sample_at = Some(now + Duration::from_millis(240));
                self.settle_at = Some(now + SETTLE);
            }
        }
    }
}

unsafe extern "system" fn bar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let capture = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Capture>;
        let Some(cell) = capture.as_ref() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_DRAWITEM if lp != 0 => {
                // Win32 只在处理 WM_DRAWITEM 期间借出该结构和绘图上下文。
                let item = &*(lp as *const DRAWITEMSTRUCT);
                return cell
                    .try_borrow()
                    .is_ok_and(|c| c.view.paint_button(item, c.manual))
                    as LRESULT;
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                if let Ok(c) = cell.try_borrow()
                    && let Some(s) = &c.stitch
                {
                    c.view.paint(dc, &s.image, rect_height(c.rect), &c.status);
                }
                EndPaint(hwnd, &ps);
            }
            WM_TIMER | WM_USER_WHEEL | WM_USER_CLICK | WM_COMMAND | WM_CLOSE => {
                let Ok(mut c) = cell.try_borrow_mut() else {
                    return 0;
                };
                if c.closing {
                    return 0;
                }
                match (msg, wp & 0xffff) {
                    (WM_TIMER, _) => c.tick(),
                    (WM_USER_WHEEL, _) => c.wheel(
                        POINT {
                            x: lp as i16 as i32,
                            y: (lp >> 16) as i16 as i32,
                        },
                        (wp >> 16) as i16,
                    ),
                    (WM_COMMAND, MODE) => {
                        let manual = !c.manual;
                        c.set_manual(manual);
                    }
                    (WM_USER_CLICK, _) if c.view.contains(wp as i32, lp as i32) => {}
                    (WM_COMMAND, DONE | COPY) | (WM_CLOSE | WM_USER_CLICK, _) => {
                        c.closing = true;
                        KillTimer(hwnd, 1);
                        let action = match (msg, wp & 0xffff) {
                            (WM_COMMAND, COPY) => WM_SCROLL_COPY,
                            (WM_COMMAND, DONE) => WM_SCROLL_DONE,
                            _ => WM_SCROLL_CANCEL,
                        };
                        if action != WM_SCROLL_CANCEL && c.settle_at.is_some() {
                            c.sample(true);
                        }
                        PostMessageW(c.owner, action, 0, 0);
                    }
                    _ => {}
                }
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(offset: usize) -> Image {
        let mut pixels = Vec::new();
        for y in 0..120 {
            let row = if !(10..=110).contains(&y) {
                2000 + y
            } else {
                y + offset
            };
            for x in 0..60 {
                let value = ((x * 57 + row * 71 + x * row * 3) % 65521) as u32;
                pixels.extend_from_slice(&(value | 0xff000000).to_le_bytes());
            }
        }
        Image {
            width: 60,
            height: 120,
            pixels,
        }
    }

    #[test]
    fn only_clicks_outside_frame_and_preview_cancel_scroll() {
        // 创建隐藏窗口，不安装全局钩子、不启动滚动。空 owner 把取消消息发到本测试线程。
        let rect = RECT {
            left: 32,
            top: 32,
            right: 92,
            bottom: 152,
        };
        let capture = Session::prepare(ptr::null_mut(), rect, frame(0), SETTLE).unwrap();
        let bar = capture.borrow().view.bar;
        let click = |x: i32, y: i32| unsafe {
            SendMessageW(bar, WM_USER_CLICK, x as usize, y as isize);
        };
        click(50, 50);
        click(rect.left - 1, rect.top);
        unsafe {
            let mut bounds = mem::zeroed();
            let button = GetDlgItem(bar, MODE as i32);
            for hwnd in [bar, button] {
                assert_ne!(GetWindowRect(hwnd, &mut bounds), 0);
                click(
                    (bounds.left + bounds.right) / 2,
                    (bounds.top + bounds.bottom) / 2,
                );
            }
            assert!(!capture.borrow().closing);
            click(-120, -50);
            assert!(capture.borrow().closing);
            let mut msg = mem::zeroed();
            assert_ne!(
                PeekMessageW(
                    &mut msg,
                    ptr::null_mut(),
                    WM_SCROLL_CANCEL,
                    WM_SCROLL_CANCEL,
                    PM_REMOVE
                ),
                0
            );
            drop(capture);
            assert_eq!(IsWindow(bar), 0);
            assert_eq!(IsWindow(button), 0);
        }
    }

    #[test]
    fn stitch_keeps_fixed_header_and_footer_once() {
        let first = frame(0);
        let second = frame(28);
        let last = frame(57);
        let mut stitch = Stitch::new(first.clone());
        assert!(stitch.append(&second).unwrap());
        assert!(!stitch.append(&second).unwrap());
        assert!(stitch.append(&last).unwrap());
        assert_eq!(stitch.image.height, 177);
        let stride = 60 * 4;
        assert_eq!(
            &stitch.image.pixels[..10 * stride],
            &first.pixels[..10 * stride]
        );
        assert_eq!(
            &stitch.image.pixels[167 * stride..],
            &last.pixels[110 * stride..]
        );
        for y in 10..167 {
            let source = if y < 110 {
                (&first, y)
            } else if y < 138 {
                (&second, y - 28)
            } else {
                (&last, y - 57)
            };
            assert_eq!(
                &stitch.image.pixels[y * stride..(y + 1) * stride],
                &source.0.pixels[source.1 * stride..(source.1 + 1) * stride]
            );
        }
    }

    #[test]
    fn discontinuous_page_keeps_last_valid_capture() {
        let mut capture = Stitch::new(frame(0));
        assert!(capture.append(&frame(300)).is_err());
        assert_eq!(capture.image.height, 120);
        assert!(capture.append(&frame(23)).unwrap());
        assert_eq!(capture.image.height, 143);
    }

    #[test]
    fn scrollbar_motion_does_not_break_overlap_or_trim_output() {
        let mut capture = Stitch::new(frame(0));
        let mut next = frame(31);
        for row in next.pixels.as_chunks_mut::<{ 60 * 4 }>().0 {
            row[56 * 4..].fill(127);
        }
        assert!(capture.append(&next).unwrap());
        assert_eq!((capture.image.width, capture.image.height), (60, 151));
        assert!(capture.image.pixels.ends_with(&[127; 16]));
    }
}
