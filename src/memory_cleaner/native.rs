//! Windows 10/11 系统清理。未公开的信息类由系统返回 NTSTATUS，逐项报告。
use super::Action;
use std::{
    ffi::c_void,
    mem,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{
        AdjustTokenPrivileges, ImpersonateSelf, LookupPrivilegeValueW, RevertToSelf,
        SE_INCREASE_QUOTA_NAME, SE_PRIVILEGE_ENABLED, SE_PROF_SINGLE_PROCESS_NAME,
        SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FindFirstVolumeW, FindNextVolumeW,
        FindVolumeClose, FlushFileBuffers, GetDriveTypeW, OPEN_EXISTING,
    },
    System::{
        Memory::SetSystemFileCacheSize,
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{GetCurrentThread, OpenThreadToken},
    },
};

#[derive(Clone, Copy)]
pub(super) struct Memory {
    pub total: u64,
    pub available: u64,
}

impl Memory {
    pub fn used(self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

pub(super) fn memory() -> Option<Memory> {
    let mut info: MEMORYSTATUSEX = unsafe { mem::zeroed() };
    info.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut info) } != 0).then_some(Memory {
        total: info.ullTotalPhys,
        available: info.ullAvailPhys,
    })
}

fn win_error(code: u32) -> String {
    match code {
        ERROR_ACCESS_DENIED | ERROR_NOT_ALL_ASSIGNED | ERROR_PRIVILEGE_NOT_HELD => {
            "权限不足".into()
        }
        _ => format!("系统错误 {code}"),
    }
}

// 仅在专用工作线程的临时令牌上启用已有权限，不改托盘及其他工具的进程令牌。
struct ThreadPrivilege;

impl Drop for ThreadPrivilege {
    fn drop(&mut self) {
        unsafe { RevertToSelf() };
    }
}

fn privilege(name: windows_sys::core::PCWSTR) -> Result<ThreadPrivilege, String> {
    unsafe {
        if ImpersonateSelf(SecurityImpersonation) == 0 {
            return Err(win_error(GetLastError()));
        }
        let guard = ThreadPrivilege;
        let mut raw = ptr::null_mut();
        if OpenThreadToken(GetCurrentThread(), TOKEN_ADJUST_PRIVILEGES, 1, &mut raw) == 0 {
            return Err(win_error(GetLastError()));
        }
        let token = OwnedHandle::from_raw_handle(raw);
        let mut state: TOKEN_PRIVILEGES = mem::zeroed();
        state.PrivilegeCount = 1;
        state.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        if LookupPrivilegeValueW(ptr::null(), name, &mut state.Privileges[0].Luid) == 0 {
            return Err(win_error(GetLastError()));
        }
        let ok = AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &state,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        );
        // 即使返回非零，令牌不含所需权限也会报告 ERROR_NOT_ALL_ASSIGNED。
        let code = GetLastError();
        if ok == 0 || code != ERROR_SUCCESS {
            return Err(win_error(code));
        }
        Ok(guard)
    }
}

const SYSTEM_MEMORY_LIST: i32 = 80;
const SYSTEM_COMBINE_PHYSICAL_MEMORY: i32 = 130;
const SYSTEM_REGISTRY_RECONCILIATION: i32 = 155;

#[repr(C)]
struct CombineInfo {
    handle: HANDLE,
    pages_combined: usize,
    flags: u32,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtSetSystemInformation(class: i32, data: *mut c_void, size: u32) -> NTSTATUS;
}

fn check_status(status: NTSTATUS) -> Result<(), String> {
    match status {
        0.. => Ok(()),
        STATUS_ACCESS_DENIED | STATUS_PRIVILEGE_NOT_HELD => Err("权限不足".into()),
        STATUS_NOT_SUPPORTED | STATUS_INVALID_INFO_CLASS => Err("当前系统不支持".into()),
        _ => Err(format!("系统错误 0x{status:08X}")),
    }
}

fn memory_list(mut command: u32) -> Result<(), String> {
    let _guard = privilege(SE_PROF_SINGLE_PROCESS_NAME)?;
    // SystemMemoryListInformation 的输入为单个 32 位 SYSTEM_MEMORY_LIST_COMMAND。
    check_status(unsafe {
        NtSetSystemInformation(
            SYSTEM_MEMORY_LIST,
            ptr::from_mut(&mut command).cast(),
            size_of::<u32>() as u32,
        )
    })
}

pub(super) fn execute(action: Action) -> Result<String, String> {
    match action {
        Action::WorkingSets => memory_list(2)?,
        Action::ModifiedPages => memory_list(3)?,
        Action::Standby => memory_list(4)?,
        Action::LowStandby => memory_list(5)?,
        Action::FileCache => {
            let _guard = privilege(SE_INCREASE_QUOTA_NAME)?;
            // 两个 SIZE_T(-1) 要求清空缓存工作集，flags 为 0 保持原限额策略。
            if unsafe { SetSystemFileCacheSize(usize::MAX, usize::MAX, 0) } == 0 {
                return Err(win_error(unsafe { GetLastError() }));
            }
        }
        Action::FlushVolumes => return flush_volumes(),
        Action::Registry => {
            check_status(unsafe {
                NtSetSystemInformation(SYSTEM_REGISTRY_RECONCILIATION, ptr::null_mut(), 0)
            })?;
        }
        Action::Combine => {
            let _guard = privilege(SE_PROF_SINGLE_PROCESS_NAME)?;
            // MEMORY_COMBINE_INFORMATION_EX 既是输入又是输出，空句柄表示系统范围。
            let mut info: CombineInfo = unsafe { mem::zeroed() };
            check_status(unsafe {
                NtSetSystemInformation(
                    SYSTEM_COMBINE_PHYSICAL_MEMORY,
                    ptr::from_mut(&mut info).cast(),
                    size_of::<CombineInfo>() as u32,
                )
            })?;
            return Ok(format!("已合并 {} 页", info.pages_combined));
        }
    }
    Ok("已完成".into())
}

fn flush_volumes() -> Result<String, String> {
    const DRIVE_FIXED: u32 = 3;
    let mut path = [0u16; MAX_PATH as usize];
    let len = path.len() as u32;
    let search = unsafe { FindFirstVolumeW(path.as_mut_ptr(), len) };
    if search == INVALID_HANDLE_VALUE {
        return Err(win_error(unsafe { GetLastError() }));
    }
    let mut total = 0;
    let mut done = 0;
    let mut first_error = None;
    let end = loop {
        if unsafe { GetDriveTypeW(path.as_ptr()) } == DRIVE_FIXED {
            total += 1;
            match flush_volume(&mut path) {
                Ok(()) => done += 1,
                Err(code) => {
                    first_error.get_or_insert(code);
                }
            }
        }
        if unsafe { FindNextVolumeW(search, path.as_mut_ptr(), len) } == 0 {
            break unsafe { GetLastError() };
        }
    };
    unsafe { FindVolumeClose(search) };
    if end != ERROR_NO_MORE_FILES {
        return Err(format!("已写回 {done} 个卷，枚举错误 {end}"));
    }
    if total == 0 {
        return Err("未找到固定卷".into());
    }
    let status = format!("已写回 {done}/{total} 个卷");
    match first_error {
        Some(code) => Err(format!("{status}，{}", win_error(code))),
        None => Ok(status),
    }
}

fn flush_volume(path: &mut [u16]) -> Result<(), u32> {
    // 枚举返回卷根路径。打开卷本身须去掉末尾反斜杠，仅调用 FlushFileBuffers。
    let Some(last) = path
        .iter()
        .position(|&c| c == 0)
        .and_then(|i| i.checked_sub(1))
    else {
        return Err(ERROR_INVALID_NAME);
    };
    if path[last] != b'\\' as u16 {
        return Err(ERROR_INVALID_NAME);
    }
    path[last] = 0;
    unsafe {
        let handle = CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(GetLastError());
        }
        let volume = OwnedHandle::from_raw_handle(handle);
        if FlushFileBuffers(volume.as_raw_handle()) == 0 {
            return Err(GetLastError());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_layout_counters_and_failures() {
        assert_eq!(size_of::<CombineInfo>(), 24);
        let now = memory().unwrap();
        assert!(now.total > 0 && now.available <= now.total);
        assert_eq!(check_status(STATUS_SUCCESS), Ok(()));
        assert_eq!(
            check_status(STATUS_PRIVILEGE_NOT_HELD).unwrap_err(),
            "权限不足"
        );
        assert_eq!(
            check_status(STATUS_INVALID_INFO_CLASS).unwrap_err(),
            "当前系统不支持"
        );
        assert_eq!(win_error(ERROR_NOT_ALL_ASSIGNED), "权限不足");
    }

    #[test]
    fn temporary_privilege_stays_on_the_worker() {
        use windows_sys::Win32::Security::{SE_CHANGE_NOTIFY_NAME, TOKEN_QUERY};
        std::thread::spawn(|| {
            // 测试只启用常规用户本来就有的遍历权限，核对作用域结束时已撤销模拟。
            let guard = privilege(SE_CHANGE_NOTIFY_NAME).unwrap();
            let mut token = ptr::null_mut();
            unsafe {
                assert_ne!(
                    OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token),
                    0
                );
                CloseHandle(token);
                drop(guard);
                assert_eq!(
                    OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token),
                    0
                );
                assert_eq!(GetLastError(), ERROR_NO_TOKEN);
            }
        })
        .join()
        .unwrap();
    }
}
