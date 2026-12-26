//! 区分手动启动、登录启动和授权后的接手。仅保存开关变更时管理登录启动项。
use super::elevation::Target;
use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, Prefix};
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows_sys::core::{PCWSTR, w};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("PanTools");
const LOGIN_ARG: &str = "--autostart";
const MAX_COMMAND: usize = 260;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Registration {
    Off,
    Current,
    Other,
}

thread_local! {
    // 同一 UI 线程只有一个设置窗口。保留完整原值才能识别两条不同的 Other。
    static OPENED: RefCell<Option<OsString>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Launch {
    Manual,
    Login,
    Elevated(Target),
}

impl Launch {
    pub(super) fn from_arg(arg: Option<&OsStr>) -> Self {
        match arg {
            Some(v) if v == LOGIN_ARG => Self::Login,
            Some(v) if v == Target::Tray.argument() => Self::Elevated(Target::Tray),
            Some(v) if v == Target::MemoryCleaner.argument() => {
                Self::Elevated(Target::MemoryCleaner)
            }
            _ => Self::Manual,
        }
    }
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

fn classify(value: Option<&OsStr>, current: &OsStr) -> Result<Registration, String> {
    let Some(value) = value else {
        return Ok(Registration::Off);
    };
    if value == current {
        return Ok(Registration::Current);
    }

    // 只接管本工具生成的命令格式。不能因值名相同就覆盖别的程序或附加参数。
    let invalid = "已有同名启动项，格式不匹配，无法安全修改";
    let (exe, _) = value
        .to_str()
        .and_then(|s| s.strip_prefix('"'))
        .and_then(|s| s.split_once("\" "))
        .filter(|(_, arg)| *arg == LOGIN_ARG)
        .ok_or(invalid)?;
    let path = Path::new(exe);
    if !path.is_absolute()
        || exe.contains(['"', '<', '>', '|', '*', '?'])
        || exe.chars().any(char::is_control)
        || !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::UNC(..)))
        || exe.chars().skip(2).any(|c| c == ':')
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(invalid.into());
    }
    if value.eq_ignore_ascii_case(current) {
        return Ok(Registration::Current);
    }
    if !exe.ends_with(['\\', '/'])
        && path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("PanTools.exe"))
    {
        return Ok(Registration::Other);
    }
    Err(invalid.into())
}

fn read_command() -> Result<Option<OsString>, String> {
    let mut data = [0u16; MAX_COMMAND + 1];
    let mut bytes = size_of_val(&data) as u32;
    // 不展开环境变量，也不接受其他类型的同名值。
    let code = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ | RRF_NOEXPAND,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match code {
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_SUCCESS => {
            if !bytes.is_multiple_of(2) {
                return Err("启动项格式异常".into());
            }
            let units = &data[..bytes as usize / size_of::<u16>()];
            let value = units.strip_suffix(&[0]).ok_or("启动项格式异常")?;
            Ok(Some(OsString::from_wide(value)))
        }
        _ => Err(format!("无法读取开机自启动项（错误码 {code}）")),
    }
}

pub(super) fn registration() -> Result<Registration, String> {
    let value = read_command()?;
    let state = classify(value.as_deref(), &current_command()?)?;
    OPENED.set(value);
    Ok(state)
}

#[derive(Debug, PartialEq)]
enum Change {
    Keep,
    Remove,
    Set(Vec<u16>),
}

fn change(
    expected: Registration,
    enabled: bool,
    opened: Option<&OsStr>,
    actual: Option<&OsStr>,
    current: &OsStr,
) -> Result<Change, String> {
    if enabled == (expected == Registration::Current) {
        return Ok(Change::Keep);
    }
    if opened != actual || classify(actual, current)? != expected {
        return Err("开机自启动项已变更，请重新打开本体设置".into());
    }
    if !enabled {
        return Ok(Change::Remove);
    }
    let data: Vec<_> = current.encode_wide().chain(Some(0)).collect();
    if data.len() > MAX_COMMAND + 1 {
        return Err("自启动命令超过 260 个字符，请缩短程序所在路径".into());
    }
    Ok(Change::Set(data))
}

pub(super) fn sync(expected: Registration, enabled: bool) -> Result<(), String> {
    let current = current_command()?;
    let actual = read_command()?;
    let change = OPENED.with_borrow(|opened| {
        change(
            expected,
            enabled,
            opened.as_deref(),
            actual.as_deref(),
            &current,
        )
    })?;
    let code = match change {
        Change::Keep => return Ok(()),
        // 只删除本程序的命名值，不删除 Run 键。
        Change::Remove => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) },
        Change::Set(data) => unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ,
                data.as_ptr().cast(),
                size_of_val(data.as_slice()) as u32,
            )
        },
    };
    if code != ERROR_SUCCESS && (enabled || code != ERROR_FILE_NOT_FOUND) {
        return Err(format!("无法修改开机自启动（错误码 {code}）"));
    }
    OPENED.set(enabled.then_some(current));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Registration::*;
    use super::*;

    #[test]
    fn manual_login_and_elevated_entries_have_distinct_targets() {
        assert_eq!(Launch::from_arg(None), Launch::Manual);
        assert_eq!(
            Launch::from_arg(Some(OsStr::new("--autostart"))),
            Launch::Login
        );
        for target in [Target::Tray, Target::MemoryCleaner] {
            assert_eq!(
                Launch::from_arg(Some(OsStr::new(target.argument()))),
                Launch::Elevated(target)
            );
        }
        assert_eq!(
            Launch::from_arg(Some(OsStr::new("--autostart extra"))),
            Launch::Manual
        );
    }

    #[test]
    fn quotes_the_executable_and_limits_the_command_in_utf16_units() {
        let current = command(Path::new(r"D:\办公 软件\工具 🧰\PanTools.exe"));
        assert_eq!(classify(None, &current), Ok(Off));
        assert_eq!(classify(Some(&current), &current), Ok(Current));
        let Change::Set(data) = change(Off, true, None, None, &current).unwrap() else {
            panic!("首次开启应生成启动命令");
        };
        assert_eq!(
            String::from_utf16(&data).unwrap(),
            "\"D:\\办公 软件\\工具 🧰\\PanTools.exe\" --autostart\0"
        );
        let mut limit = OsString::from("🧰".repeat(130));
        assert!(change(Off, true, None, None, &limit).is_ok());
        limit.push("x");
        assert!(change(Off, true, None, None, &limit).is_err());
    }

    #[test]
    fn only_an_explicit_switch_can_replace_a_previous_copy() {
        let current = command(Path::new(r"D:\工具\PanTools.exe"));
        let other = command(Path::new(r"C:\App\PANTOOLS.EXE"));
        let old = Some(other.as_os_str());
        let now = Some(current.as_os_str());
        assert_eq!(classify(old, &current), Ok(Other));
        assert_eq!(change(Other, false, old, old, &current), Ok(Change::Keep));
        assert!(matches!(
            change(Other, true, old, old, &current),
            Ok(Change::Set(_))
        ));
        assert_eq!(change(Current, true, now, now, &current), Ok(Change::Keep));
        assert_eq!(
            change(Current, false, now, now, &current),
            Ok(Change::Remove)
        );
        assert_eq!(change(Off, false, None, None, &current), Ok(Change::Keep));
    }

    #[test]
    fn rejects_unrelated_and_malformed_values() {
        let current = command(Path::new(r"D:\tools\PanTools.exe"));
        for raw in [
            r#""D:\tools\other.exe" --autostart"#,
            r#""D:\tools\PanTools.exe" --other"#,
            r#""D:\tools\PanTools.exe" --autostart --more"#,
            r#""PanTools.exe" --autostart"#,
            r#""C:\bad\..\PanTools.exe" --autostart"#,
            r#""C:\bad.exe" "D:\PanTools.exe" --autostart"#,
            "\"D:\\tools\\PanTools.exe\" --autostart\0more",
        ] {
            let value = Some(OsStr::new(raw));
            assert!(classify(value, &current).is_err());
            assert!(change(Other, true, value, value, &current).is_err());
        }
    }

    #[test]
    fn rechecks_the_exact_command_even_when_both_paths_are_other() {
        let current = command(Path::new(r"D:\tools\PanTools.exe"));
        let a = command(Path::new(r"E:\PanTools.exe"));
        let b = command(Path::new(r"F:\PanTools.exe"));
        assert!(change(Other, true, Some(&a), Some(&b), &current).is_err());
        assert!(change(Off, true, None, Some(&a), &current).is_err());
        assert!(change(Current, false, Some(&current), Some(&b), &current).is_err());
    }
}
