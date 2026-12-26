//! 在上下文工作线程读取前台 Shell 选择或 UI Automation 文本选区。
use std::ffi::{OsString, c_void};
use std::mem::{self, transmute};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::{ptr, slice};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows_sys::Win32::System::Variant::{VARIANT, VT_I4};
use windows_sys::Win32::UI::Shell::{
    CSIDL_DESKTOP, SID_STopLevelBrowser, SIGDN_FILESYSPATH, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    ShellWindows,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, IsWindowVisible,
};
use windows_sys::core::GUID;

#[derive(Debug, Clone)]
pub struct Item {
    pub path: PathBuf,
    pub directory: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Desktop,
    Explorer(isize),
    Other(isize),
}

impl Source {
    /// 只返回焦点控件和其文档父级的选区，不模拟 Ctrl+C。
    pub fn selected_text(self) -> Option<String> {
        let Self::Other(window) = self else {
            return None;
        };
        if Self::foreground() != Some(self) {
            return None;
        }
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GUITHREADINFO, GetGUIThreadInfo, GetWindowThreadProcessId,
            };
            let mut gui: GUITHREADINFO = mem::zeroed();
            gui.cbSize = size_of::<GUITHREADINFO>() as u32;
            let thread = GetWindowThreadProcessId(window as HWND, ptr::null_mut());
            if thread != 0
                && GetGUIThreadInfo(thread, &mut gui) != 0
                && is_native_edit(gui.hwndFocus)
            {
                return read_edit(gui.hwndFocus)
                    .filter(|text| !crate::app::clipboard::sensitive_text(text));
            }
            let (_com, client) = automation()?;
            // IUIAutomation::GetFocusedElement / get_ControlViewWalker。
            let focus: extern "system" fn(Raw, *mut Raw) -> i32 = transmute(client.slot(8));
            let walker: extern "system" fn(Raw, *mut Raw) -> i32 = transmute(client.slot(14));
            let mut element = Com::out(|p| focus(client.0, p))?;
            let tree = Com::out(|p| walker(client.0, p))?;
            let parent: extern "system" fn(Raw, Raw, *mut Raw) -> i32 = transmute(tree.slot(3));
            for _ in 0..5 {
                let password: extern "system" fn(Raw, *mut i32) -> i32 =
                    transmute(element.slot(35));
                let mut secret = 0;
                if password(element.0, &mut secret) < 0
                    || secret != 0
                    || GetForegroundWindow() as isize != window
                {
                    return None;
                }
                if let Some(text) = read_text_pattern(&element) {
                    return (!crate::app::clipboard::sensitive_text(&text)).then_some(text);
                }
                element = Com::out(|p| parent(tree.0, element.0, p))?;
            }
        }
        None
    }

    pub fn foreground() -> Option<Self> {
        let mut class = [0u16; 32];
        let hwnd = unsafe { GetForegroundWindow() };
        let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
        let class = &class[..len as usize];
        let matches = |name: &str| class.iter().copied().eq(name.encode_utf16());
        if matches("Progman") || matches("WorkerW") {
            Some(Self::Desktop)
        } else if matches("CabinetWClass") || matches("ExploreWClass") {
            Some(Self::Explorer(hwnd as isize))
        } else if !hwnd.is_null() {
            Some(Self::Other(hwnd as isize))
        } else {
            None
        }
    }

    pub fn is_shell(self) -> bool {
        !matches!(self, Self::Other(_))
    }

    pub fn read(self) -> Option<Vec<Item>> {
        self.read_mapped(u32::MAX, |path| Item {
            directory: path.is_dir(),
            path,
        })
    }

    /// 仅读取路径。先由图片解码器排除网络路径，再访问文件系统。
    pub(crate) fn read_paths(self, limit: usize) -> Option<Vec<PathBuf>> {
        self.read_mapped(u32::try_from(limit).ok()?, std::convert::identity)
    }

    fn read_mapped<T>(self, limit: u32, map: fn(PathBuf) -> T) -> Option<Vec<T>> {
        if !self.is_shell() {
            return None;
        }
        let _sta = Apartment::enter()?;
        unsafe {
            let windows = Com::out(|p| {
                CoCreateInstance(
                    &ShellWindows,
                    ptr::null_mut(),
                    CLSCTX_LOCAL_SERVER,
                    &SHELL_WINDOWS,
                    p,
                )
            })?;
            let Self::Explorer(target) = self else {
                // IShellWindows::FindWindowSW 返回桌面视图的 IDispatch。
                let find: extern "system" fn(
                    Raw,
                    *mut VARIANT,
                    *mut VARIANT,
                    i32,
                    *mut i32,
                    i32,
                    *mut Raw,
                ) -> i32 = transmute(windows.slot(15));
                let desktop = Com::out(|p| {
                    find(
                        windows.0,
                        &mut index(CSIDL_DESKTOP as i32),
                        &mut mem::zeroed(),
                        SWC_DESKTOP,
                        &mut 0,
                        SWFO_NEEDDISPATCH,
                        p,
                    )
                })?;
                return read_view(&desktop, limit, map);
            };
            // IShellWindows::get_Count / Item。多标签资源管理器可有多个相同的顶层 HWND。
            let count: extern "system" fn(Raw, *mut i32) -> i32 = transmute(windows.slot(7));
            let item: extern "system" fn(Raw, VARIANT, *mut Raw) -> i32 =
                transmute(windows.slot(8));
            let mut n = 0;
            if count(windows.0, &mut n) < 0 {
                return None;
            }
            for i in 0..n {
                let Some(dispatch) = Com::out(|p| item(windows.0, index(i), p)) else {
                    continue;
                };
                let Some(browser) = dispatch.query(&WEB_BROWSER_APP) else {
                    continue;
                };
                let get_hwnd: extern "system" fn(Raw, *mut isize) -> i32 =
                    transmute(browser.slot(37));
                let mut hwnd = 0;
                if get_hwnd(browser.0, &mut hwnd) >= 0
                    && hwnd == target
                    && let Some(items) = read_view(&dispatch, limit, map)
                {
                    return Some(items);
                }
            }
        }
        None
    }
}

pub struct Apartment;

impl Apartment {
    pub fn enter() -> Option<Self> {
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        (hr >= 0).then(|| Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

type Raw = *mut c_void;

fn is_native_edit(hwnd: HWND) -> bool {
    let mut class = [0u16; 32];
    let len = unsafe { GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) };
    String::from_utf16_lossy(&class[..len as usize]).eq_ignore_ascii_case("edit")
}

// 部分标准 EDIT 控件没有 UIA TextPattern。先确认选区与密码属性，
// WM_GETTEXT 最多读取至选区末端，只将选中的 UTF-16 片段交给菜单。
fn read_edit(hwnd: HWND) -> Option<String> {
    use windows_sys::Win32::UI::Controls::{EM_GETPASSWORDCHAR, EM_GETSEL};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ES_PASSWORD, GWL_STYLE, GetWindowLongW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_GETTEXT,
    };
    let send = |msg, wp, lp| {
        let mut result = 0;
        let ok =
            unsafe { SendMessageTimeoutW(hwnd, msg, wp, lp, SMTO_ABORTIFHUNG, 100, &mut result) };
        (ok != 0).then_some(result)
    };
    if unsafe { GetWindowLongW(hwnd, GWL_STYLE) } & ES_PASSWORD != 0
        || send(EM_GETPASSWORDCHAR, 0, 0)? != 0
    {
        return None;
    }
    let range = send(EM_GETSEL, 0, 0)?;
    let start = range & 0xffff;
    let end = (range >> 16) & 0xffff;
    if start >= end || end - start > 32768 {
        return None;
    }
    let mut text = vec![0u16; end + 1];
    if send(WM_GETTEXT, text.len(), text.as_mut_ptr() as isize)? < end
        || send(EM_GETSEL, 0, 0)? != range
    {
        return None;
    }
    let selected = String::from_utf16(&text[start..end]).ok()?;
    (!selected.trim().is_empty() && !selected.contains('\0')).then_some(selected)
}

fn automation() -> Option<(Apartment, Com)> {
    use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    const AUTOMATION: GUID = GUID::from_u128(0xff48dba4_60ef_4201_aa87_54103eef594e);
    const INTERFACE: GUID = GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);
    unsafe {
        if CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32) < 0 {
            return None;
        }
        let com = Apartment;
        let client = Com::out(|p| {
            CoCreateInstance(
                &AUTOMATION,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &INTERFACE,
                p,
            )
        })?;
        Some((com, client))
    }
}

fn read_text_pattern(element: &Com) -> Option<String> {
    use windows_sys::Win32::Foundation::{SysFreeString, SysStringLen};
    const TEXT_PATTERN: GUID = GUID::from_u128(0x32eba289_3583_42c9_9c59_3b6d9a1e9b6a);
    // uiautomationclient.h 中的 GetCurrentPatternAs、GetSelection、范围数组及 GetText。
    unsafe {
        let pattern: extern "system" fn(Raw, i32, *const GUID, *mut Raw) -> i32 =
            transmute(element.slot(14));
        let text = Com::out(|p| pattern(element.0, 10014, &TEXT_PATTERN, p))?;
        let selection: extern "system" fn(Raw, *mut Raw) -> i32 = transmute(text.slot(5));
        let ranges = Com::out(|p| selection(text.0, p))?;
        let length: extern "system" fn(Raw, *mut i32) -> i32 = transmute(ranges.slot(3));
        let item: extern "system" fn(Raw, i32, *mut Raw) -> i32 = transmute(ranges.slot(4));
        let mut n = 0;
        if length(ranges.0, &mut n) < 0 || !(1..=32).contains(&n) {
            return None;
        }
        let mut selected = Vec::new();
        let mut remaining = 32768;
        for i in 0..n {
            let range = Com::out(|p| item(ranges.0, i, p))?;
            let get_text: extern "system" fn(Raw, i32, *mut *const u16) -> i32 =
                transmute(range.slot(12));
            let mut value = ptr::null();
            if get_text(range.0, remaining + 1, &mut value) < 0 || value.is_null() {
                return None;
            }
            let len = SysStringLen(value) as usize;
            let part = (len <= remaining as usize)
                .then(|| String::from_utf16(slice::from_raw_parts(value, len)).ok());
            SysFreeString(value);
            selected.push(part??);
            remaining -= len as i32;
        }
        let value = selected.join("\r\n");
        (!value.trim().is_empty() && !value.contains('\0')).then_some(value)
    }
}

const SHELL_WINDOWS: GUID = GUID::from_u128(0x85cb6900_4d95_11cf_960c_0080c7f4ee85);
const WEB_BROWSER_APP: GUID = GUID::from_u128(0x0002df05_0000_0000_c000_000000000046);
const SERVICE_PROVIDER: GUID = GUID::from_u128(0x6d5140c1_7436_11ce_8034_00aa006009fa);
const SHELL_BROWSER: GUID = GUID::from_u128(0x000214e2_0000_0000_c000_000000000046);
const FOLDER_VIEW_2: GUID = GUID::from_u128(0x1af3a467_214f_4298_908e_06b03e0b39f9);

/// 一个由 COM 返回的强引用。所有接口共用 IUnknown 的前三个槽位。
struct Com(Raw);

impl Com {
    fn out(call: impl FnOnce(*mut Raw) -> i32) -> Option<Self> {
        let mut raw = ptr::null_mut();
        if call(&mut raw) < 0 || raw.is_null() {
            None
        } else {
            Some(Self(raw))
        }
    }

    unsafe fn slot(&self, n: usize) -> *const c_void {
        unsafe { *(*(self.0 as *const *const *const c_void)).add(n) }
    }

    fn query(&self, iid: &GUID) -> Option<Self> {
        let query: extern "system" fn(Raw, *const GUID, *mut Raw) -> i32 =
            unsafe { transmute(self.slot(0)) };
        Self::out(|p| query(self.0, iid, p))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        let release: extern "system" fn(Raw) -> u32 = unsafe { transmute(self.slot(2)) };
        release(self.0);
    }
}

fn index(value: i32) -> VARIANT {
    // VT_I4 不持有需要 VariantClear 释放的资源。
    unsafe {
        let mut variant: VARIANT = mem::zeroed();
        variant.Anonymous.Anonymous.vt = VT_I4;
        variant.Anonymous.Anonymous.Anonymous.lVal = value;
        variant
    }
}

fn read_view<T>(dispatch: &Com, limit: u32, map: fn(PathBuf) -> T) -> Option<Vec<T>> {
    unsafe {
        // IServiceProvider::QueryService → IShellBrowser::QueryActiveShellView。
        let provider = dispatch.query(&SERVICE_PROVIDER)?;
        let service: extern "system" fn(Raw, *const GUID, *const GUID, *mut Raw) -> i32 =
            transmute(provider.slot(3));
        let browser = Com::out(|p| service(provider.0, &SID_STopLevelBrowser, &SHELL_BROWSER, p))?;
        let active: extern "system" fn(Raw, *mut Raw) -> i32 = transmute(browser.slot(15));
        let view = Com::out(|p| active(browser.0, p))?;
        let get_window: extern "system" fn(Raw, *mut HWND) -> i32 = transmute(view.slot(3));
        let mut hwnd = ptr::null_mut();
        if get_window(view.0, &mut hwnd) < 0 || IsWindowVisible(hwnd) == 0 {
            return None;
        }

        // IFolderView2::GetSelection(FALSE) 不把空选择替换为当前目录。
        let folder = view.query(&FOLDER_VIEW_2)?;
        let selection: extern "system" fn(Raw, i32, *mut Raw) -> i32 = transmute(folder.slot(32));
        let array = Com::out(|p| selection(folder.0, 0, p))?;
        let count: extern "system" fn(Raw, *mut u32) -> i32 = transmute(array.slot(7));
        let item_at: extern "system" fn(Raw, u32, *mut Raw) -> i32 = transmute(array.slot(8));
        let mut n = 0;
        if count(array.0, &mut n) < 0 {
            return None;
        }
        let mut items = Vec::new();
        for i in 0..n.min(limit) {
            let item = Com::out(|p| item_at(array.0, i, p))?;
            // IShellItem::GetDisplayName 仅接受文件系统路径，避免误复制虚拟项的名称。
            let get_name: extern "system" fn(Raw, i32, *mut *mut u16) -> i32 =
                transmute(item.slot(5));
            let mut name = ptr::null_mut();
            if get_name(item.0, SIGDN_FILESYSPATH, &mut name) < 0 || name.is_null() {
                return None;
            }
            let mut len = 0;
            while *name.add(len) != 0 {
                len += 1;
            }
            let path = PathBuf::from(OsString::from_wide(slice::from_raw_parts(name, len)));
            CoTaskMemFree(name.cast());
            if !path.is_absolute() {
                return None;
            }
            items.push(map(path));
        }
        Some(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Controls::{EM_SETPASSWORDCHAR, EM_SETSEL};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, ES_NOHIDESEL, SendMessageW, WS_CHILD, WS_POPUP, WS_VISIBLE,
    };
    use windows_sys::core::w;

    #[test]
    fn native_edit_exposes_only_selected_text() {
        unsafe {
            let host = CreateWindowExW(
                0,
                w!("STATIC"),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                260,
                50,
                ptr::null_mut(),
                ptr::null_mut(),
                crate::app::ui::module_handle(),
                ptr::null(),
            );
            let edit = CreateWindowExW(
                0,
                w!("EDIT"),
                w!("abc选词测试xyz"),
                WS_CHILD | WS_VISIBLE | ES_NOHIDESEL as u32,
                0,
                0,
                240,
                32,
                host,
                ptr::null_mut(),
                crate::app::ui::module_handle(),
                ptr::null(),
            );
            assert!(!edit.is_null());
            assert!(is_native_edit(edit));
            SendMessageW(edit, EM_SETSEL, 3, 7);
            let text = read_edit(edit);
            SendMessageW(edit, EM_SETSEL, 1, 1);
            let empty = read_edit(edit);
            SendMessageW(edit, EM_SETSEL, 3, 7);
            SendMessageW(edit, EM_SETPASSWORDCHAR, 42, 0);
            let password = read_edit(edit);
            DestroyWindow(host);
            assert_eq!(text.as_deref(), Some("选词测试"));
            assert!(empty.is_none());
            assert!(password.is_none());
        }
    }
}
