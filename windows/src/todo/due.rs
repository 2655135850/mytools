//! 可选的本地日期时间。显示和存储都精确到分钟，不解析控件的本地化文字。
use super::store;
use crate::app::ui::module_handle;
use std::{mem, ptr};
use windows_sys::Win32::{
    Foundation::{HWND, SYSTEMTIME},
    UI::{
        Controls::*,
        WindowsAndMessaging::{
            CreateWindowExW, GWL_EXSTYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetWindowLongW, SetWindowPos,
            WS_CHILD, WS_EX_CLIENTEDGE, WS_VISIBLE,
        },
    },
};
use windows_sys::core::w;

pub(super) fn create(parent: HWND) -> Result<HWND, String> {
    let classes = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_DATE_CLASSES,
    };
    unsafe {
        if InitCommonControlsEx(&classes) == 0 {
            return Err("无法初始化日期时间控件".into());
        }
        let hwnd = CreateWindowExW(
            0,
            DATETIMEPICK_CLASSW,
            ptr::null(),
            WS_CHILD | WS_VISIBLE | DTS_SHOWNONE,
            0,
            0,
            1,
            1,
            parent,
            ptr::null_mut(),
            module_handle(),
            ptr::null(),
        );
        let format = w!("yyyy'-'MM'-'dd' 'HH':'mm");
        if hwnd.is_null() || SendMessageW(hwnd, DTM_SETFORMATW, 0, format as isize) == 0 {
            return Err("无法创建到期提醒控件".into());
        }
        // 外层圆角和焦点边框由编辑窗绘制。
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        SetWindowLongW(hwnd, GWL_EXSTYLE, style & !(WS_EX_CLIENTEDGE as i32));
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        );
        set_time(hwnd, Some(store::next_hour(&store::now())?))?;
        set_time(hwnd, None)?;
        Ok(hwnd)
    }
}

fn set_time(hwnd: HWND, time: Option<SYSTEMTIME>) -> Result<(), String> {
    let (flag, data) = match &time {
        Some(t) => (GDT_VALID, t as *const SYSTEMTIME as isize),
        None => (GDT_NONE, 0),
    };
    if unsafe { SendMessageW(hwnd, DTM_SETSYSTEMTIME, flag as usize, data) } == 0 {
        return Err("无法设置到期提醒，请检查日期和时间".into());
    }
    Ok(())
}

pub(super) fn fill(hwnd: HWND, text: &str) -> Result<(), String> {
    if read(hwnd)? != text {
        let time = (!text.is_empty())
            .then(|| store::parse_time(text))
            .transpose()?;
        set_time(hwnd, time)?;
    }
    Ok(())
}

pub(super) fn read(hwnd: HWND) -> Result<String, String> {
    let mut time: SYSTEMTIME = unsafe { mem::zeroed() };
    let data = &mut time as *mut SYSTEMTIME as isize;
    match unsafe { SendMessageW(hwnd, DTM_GETSYSTEMTIME, 0, data) } as u32 {
        GDT_VALID => Ok(store::stamp(&time)),
        GDT_NONE => Ok(String::new()),
        _ => Err("无法读取到期提醒，请重新选择".into()),
    }
}

pub(super) fn calendar_open(hwnd: HWND) -> bool {
    unsafe { SendMessageW(hwnd, DTM_GETMONTHCAL, 0, 0) != 0 }
}
