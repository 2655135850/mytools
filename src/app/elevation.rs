//! 手动和登录启动共用 Windows 授权流程。只启动当前 EXE 和固定参数。
use std::{
    mem,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_CANCELLED, GetLastError, RPC_E_CHANGED_MODE},
    Security::{
        GetTokenInformation, TOKEN_QUERY, TokenElevationType, TokenElevationTypeLimited,
    },
    System::{
        Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
    UI::{
        Shell::{
            IsUserAnAdmin, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};
use windows_sys::core::w;

pub(super) const HANDOFF_ARG: &str = "--start-elevated";

pub(crate) fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

fn token() -> Result<OwnedHandle, String> {
    let mut raw = ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err("无法读取 Windows 账户信息".into());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn has_split_token() -> Result<bool, String> {
    let token = token()?;
    let mut kind = 0i32;
    let mut size = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevationType,
            ptr::from_mut(&mut kind).cast(),
            size_of::<i32>() as u32,
            &mut size,
        )
    } == 0
    {
        return Err("无法读取当前用户的管理员权限状态".into());
    }
    Ok(kind == TokenElevationTypeLimited)
}

fn launch_result(started: bool, code: u32) -> Result<(), String> {
    if started || code == ERROR_CANCELLED {
        Ok(())
    } else {
        Err(format!("无法以管理员身份启动（错误码 {code}）"))
    }
}

/// 普通权限的调用者始终退出。授权成功和用户取消时均无需再弹提示。
pub(super) fn request() -> Result<(), String> {
    // 避免标准用户切换到其他管理员账户后混用配置与 DPAPI 凭据。
    if !has_split_token()? {
        return Err("当前账户无法获得管理员权限。请使用本机管理员账户登录后再启动 PanTools。".into());
    }
    let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    let file: Vec<_> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let params = super::ui::to_wide(HANDOFF_ARG);
    unsafe {
        let hr = CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return Err(format!("无法初始化 Windows Shell（0x{hr:08X}）"));
        }
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: file.as_ptr(),
            lpParameters: params.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..mem::zeroed()
        };
        let ok = ShellExecuteExW(&mut info) != 0;
        let code = if ok { 0 } else { GetLastError() };
        let started = ok && !info.hProcess.is_null();
        if started {
            drop(OwnedHandle::from_raw_handle(info.hProcess));
        }
        if hr >= 0 {
            CoUninitialize();
        }
        launch_result(started, code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_launch_errors_need_a_message() {
        assert_eq!(launch_result(false, ERROR_CANCELLED), Ok(()));
        assert!(launch_result(false, 5).is_err());
        assert_eq!(launch_result(true, 0), Ok(()));
    }

    #[test]
    fn check_current_token_without_requesting_elevation() {
        assert!(!has_split_token().unwrap() || !is_admin());
    }
}
