//! 只管理当前 Windows 用户的 mytools 登录启动项。
mod location;
mod task;

use super::elevation;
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
    Administrator,
    Other,
}

impl Registration {
    pub(super) fn enabled(self) -> bool {
        matches!(self, Self::Current | Self::Administrator)
    }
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

fn run_key() -> Result<Registration, String> {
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

pub(super) fn registration() -> Result<Registration, String> {
    let ordinary = run_key()?;
    if cfg!(any(debug_assertions, test)) {
        return Ok(ordinary);
    }
    let path = location::expected_exe()?;
    let sid = elevation::user_sid()?;
    if !task::registered(&path, &sid)? {
        return Ok(ordinary);
    }
    if !std::env::current_exe()
        .is_ok_and(|exe| exe.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
    {
        return Err("请在 Program Files 中的 mytools 管理已启用的管理员登录任务".into());
    }
    if ordinary != Registration::Missing {
        return Err("普通启动项与管理员登录任务同时存在，请先核对 Windows 启动项".into());
    }
    Ok(Registration::Administrator)
}

fn set_run_key(previous: Registration, enabled: bool) -> Result<(), String> {
    if run_key()? != previous {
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

/// 两种入口互斥。先建新入口，移除旧入口失败时撤销本次新建。
fn switch(
    previous: Registration,
    desired: Registration,
    mut ordinary: impl FnMut(Registration, bool) -> Result<(), String>,
    mut admin: impl FnMut(bool) -> Result<(), String>,
) -> Result<(), String> {
    use Registration::*;
    match (previous, desired) {
        (Current, Administrator) => {
            admin(true)?;
            if let Err(error) = ordinary(Current, false) {
                admin(false).map_err(|err| format!("{error}。撤销管理员登录任务失败：{err}"))?;
                return Err(error);
            }
            Ok(())
        }
        (Administrator, Current) => {
            ordinary(Missing, true)?;
            if let Err(error) = admin(false) {
                ordinary(Current, false)
                    .map_err(|err| format!("{error}。撤销普通启动项失败：{err}"))?;
                return Err(error);
            }
            Ok(())
        }
        (Missing, Administrator) => admin(true),
        (Administrator, Missing) => admin(false),
        (Other, Administrator) => Err("存在其他路径的启动项，请先在原版本关闭自启动".into()),
        (Other | Missing, Current) => ordinary(previous, true),
        (Current, Missing) => ordinary(Current, false),
        (_, Other) => Err("无效的登录启动选项".into()),
        _ => Ok(()),
    }
}

pub(super) fn sync(previous: Registration, desired: Registration) -> Result<(), String> {
    if cfg!(any(debug_assertions, test)) {
        return sync_inner(previous, desired);
    }
    // 设置保存时持有主线程运行态。将任务计划程序的 COM 调用与窗口消息泵隔离。
    std::thread::Builder::new()
        .name("login-settings".into())
        .spawn(move || sync_inner(previous, desired))
        .map_err(|_| "无法启动登录设置线程")?
        .join()
        .map_err(|_| "登录设置线程意外中断")?
}

fn sync_inner(previous: Registration, desired: Registration) -> Result<(), String> {
    if registration()? != previous {
        return Err("登录启动项已变更，请重新打开本体设置".into());
    }
    if previous == Registration::Administrator || desired == Registration::Administrator {
        if cfg!(any(debug_assertions, test)) {
            return Err("仅正式版支持管理员登录启动".into());
        }
        if !elevation::is_admin() {
            return Err("请先在「内存清理」点「以管理员身份重启」，再更改此项".into());
        }
    }
    switch(previous, desired, set_run_key, |enabled| {
        if enabled {
            let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
            location::check(&exe)?;
        }
        task::set_enabled(&location::expected_exe()?, &elevation::user_sid()?, enabled)
    })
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

    #[test]
    fn switches_are_exclusive_and_never_replace_an_unrelated_entry_with_an_admin_task() {
        use Registration::*;
        for previous in [Missing, Current, Administrator] {
            for desired in [Missing, Current, Administrator] {
                let mut ordinary = previous == Current;
                let mut admin = previous == Administrator;
                switch(
                    previous,
                    desired,
                    |_, set| {
                        ordinary = set;
                        Ok(())
                    },
                    |set| {
                        admin = set;
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(
                    (ordinary, admin),
                    (desired == Current, desired == Administrator)
                );
            }
        }
        assert!(
            switch(
                Other,
                Administrator,
                |_, _| unreachable!(),
                |_| unreachable!()
            )
            .is_err()
        );
    }

    #[test]
    fn failed_switch_rolls_back_only_the_new_entry() {
        use Registration::*;
        let mut writes = Vec::new();
        let fail = switch(
            Current,
            Administrator,
            |_, _| Err("启动项已变化".into()),
            |set| {
                writes.push(set);
                Ok(())
            },
        );
        assert!(fail.is_err());
        assert_eq!(writes, [true, false]);
        let mut writes = Vec::new();
        let fail = switch(
            Administrator,
            Current,
            |old, set| {
                writes.push((old, set));
                Ok(())
            },
            |_| Err("任务已更改".into()),
        );
        assert!(fail.is_err());
        assert_eq!(writes, [(Missing, true), (Current, false)]);
    }
}
