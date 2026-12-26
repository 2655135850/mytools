//! 只管理当前 Windows 用户的 mytools 登录启动项。
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows_sys::core::{PCWSTR, w};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("mytools");
const LOGIN_ARG: &str = "--autostart";
const MAX_COMMAND: usize = 260;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Registration {
    Missing,
    Current,
    Other,
}

pub(super) fn is_login_launch() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(OsStr::new(LOGIN_ARG))
}

fn command(exe: &Path) -> OsString {
    let mut cmd = OsString::from("\"");
    cmd.push(exe);
    cmd.push("\" ");
    cmd.push(LOGIN_ARG);
    cmd
}

fn current_command() -> Result<OsString, String> {
    std::env::current_exe()
        .map(|exe| command(&exe))
        .map_err(|err| format!("无法获取当前程序路径：{err}"))
}

fn classify(value: &OsStr, expected: &OsStr) -> Registration {
    if value.eq_ignore_ascii_case(expected) {
        Registration::Current
    } else {
        Registration::Other
    }
}

pub(super) fn registration() -> Result<Registration, String> {
    let mut data = [0u16; MAX_COMMAND + 1];
    let mut bytes = size_of_val(&data) as u32;
    // SAFETY: 只读取指定的字符串值，缓冲区大小以字节计，包含终止符。
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match code {
        ERROR_FILE_NOT_FOUND => Ok(Registration::Missing),
        ERROR_SUCCESS => {
            let units = &data[..bytes as usize / size_of::<u16>()];
            let value = OsString::from_wide(units.strip_suffix(&[0]).unwrap_or(units));
            Ok(classify(&value, &current_command()?))
        }
        _ => Err(format!("无法读取开机自启动项（错误码 {code}）")),
    }
}

fn encode_command(cmd: &OsStr) -> Result<Vec<u16>, String> {
    let data: Vec<_> = cmd.encode_wide().chain(Some(0)).collect();
    if data.len() > MAX_COMMAND + 1 {
        return Err("自启动命令超过 260 个字符，请缩短程序所在路径".into());
    }
    Ok(data)
}

/// 仅在本体设置修改开关并保存后调用。防止误删窗口打开后被其他程序换掉的启动项。
pub(super) fn sync(previous: Registration, enabled: bool) -> Result<(), String> {
    let current = registration()?;
    if (current == Registration::Current) == enabled {
        return Ok(());
    }
    if current != previous {
        return Err("开机自启动项已变更，请重新打开本体设置".into());
    }
    let code = if enabled {
        let data = encode_command(&current_command()?)?;
        // SAFETY: REG_SZ 包含结尾 NUL，路径由当前进程提供，按 UTF-16 原样写入。
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ,
                data.as_ptr().cast(),
                size_of_val(data.as_slice()) as u32,
            )
        }
    } else {
        // SAFETY: 只移除与本程序匹配的命名值，不删除 Run 键。
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) }
    };
    if code == ERROR_SUCCESS || (!enabled && code == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err(format!(
            "无法{}开机自启动（错误码 {code}）",
            if enabled { "开启" } else { "关闭" }
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_command_quotes_the_running_executable_and_preserves_unicode() {
        let exe = Path::new(r"D:\办公 软件\工具 🧰\mytools.exe");
        let cmd = command(exe);
        let data = encode_command(&cmd).unwrap();
        assert_eq!(
            String::from_utf16(&data).unwrap(),
            "\"D:\\办公 软件\\工具 🧰\\mytools.exe\" --autostart\0"
        );
        assert_eq!(classify(&cmd, &cmd), Registration::Current);
        assert_eq!(
            classify(&cmd, &command(Path::new(r"C:\Tools\mytools.exe"))),
            Registration::Other
        );
        assert_eq!(
            classify(
                OsStr::new("\"D:\\办公 软件\\工具 🧰\\mytools.exe\" --other"),
                &cmd
            ),
            Registration::Other
        );
    }

    #[test]
    fn run_limit_is_checked_in_utf16_units_before_writing() {
        assert!(encode_command(OsStr::new(&"文".repeat(260))).is_ok());
        assert!(encode_command(OsStr::new(&"🧰".repeat(131))).is_err());
    }
}
