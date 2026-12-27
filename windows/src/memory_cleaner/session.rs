//! 普通权限下仅整理当前桌面会话中、与本进程同一次登录的工作集。
use std::{
    mem,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_STATISTICS, TokenStatistics},
    System::{
        ProcessStatus::{K32EmptyWorkingSet, K32EnumProcesses},
        RemoteDesktop::ProcessIdToSessionId,
        Threading::{
            GetCurrentProcess, GetProcessId, OpenProcess, OpenProcessToken,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
        },
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Session {
    desktop: u32,
    logon: (i32, u32),
}

fn session(process: HANDLE) -> Option<Session> {
    let mut desktop = 0;
    let mut token = ptr::null_mut();
    unsafe {
        if ProcessIdToSessionId(GetProcessId(process), &mut desktop) == 0
            || OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0
        {
            return None;
        }
        let token = OwnedHandle::from_raw_handle(token);
        let mut stats: TOKEN_STATISTICS = mem::zeroed();
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenStatistics,
            ptr::from_mut(&mut stats).cast(),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut len,
        ) == 0
        {
            return None;
        }
        let id = stats.AuthenticationId;
        Some(Session {
            desktop,
            logon: (id.HighPart, id.LowPart),
        })
    }
}

fn process_ids() -> Result<Vec<u32>, String> {
    let mut ids = vec![0; 1024];
    loop {
        let bytes = size_of_val(ids.as_slice()) as u32;
        let mut used = 0;
        if unsafe { K32EnumProcesses(ids.as_mut_ptr(), bytes, &mut used) } == 0 {
            return Err("无法枚举进程".into());
        }
        // 枚举缓冲区过小时仍会成功，恰好填满时应扩大后重试。
        if used < bytes {
            ids.truncate(used as usize / size_of::<u32>());
            return Ok(ids);
        }
        ids.resize(ids.len() * 2, 0);
    }
}

fn eligible_process(pid: u32, current: Session) -> Option<OwnedHandle> {
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA;
    let handle = unsafe { OpenProcess(rights, 0, pid) };
    if handle.is_null() {
        return None;
    }
    // 核对身份和整理使用同一句柄，避免 PID 复用时误操作。
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    (session(handle)? == current).then_some(process)
}

pub(super) fn trim_working_sets() -> Result<String, String> {
    trim(process_ids()?)
}

fn trim(ids: impl IntoIterator<Item = u32>) -> Result<String, String> {
    let current = session(unsafe { GetCurrentProcess() }).ok_or("无法读取登录会话")?;
    let count = ids
        .into_iter()
        .filter_map(|pid| eligible_process(pid, current))
        .filter(|p| unsafe { K32EmptyWorkingSet(p.as_raw_handle()) != 0 })
        .count();
    if count == 0 {
        return Err("未能整理任何进程".into());
    }
    Ok(format!("已整理 {count} 个进程"))
}

#[test]
fn trims_only_the_test_process() {
    assert!(trim([]).is_err());
    assert_eq!(trim([std::process::id()]).unwrap(), "已整理 1 个进程");
}

#[test]
fn filters_both_desktop_and_logon_without_trimming() {
    let pid = std::process::id();
    assert!(process_ids().unwrap().contains(&pid));
    let mut current = session(unsafe { GetCurrentProcess() }).unwrap();
    assert!(eligible_process(pid, current).is_some());
    current.desktop ^= 1;
    assert!(eligible_process(pid, current).is_none());
    current.desktop ^= 1;
    current.logon.1 ^= 1;
    assert!(eligible_process(pid, current).is_none());
}
