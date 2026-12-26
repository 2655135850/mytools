//! 管理员登录启动只能指向受保护的本机安装位置。
use std::{
    ffi::OsString,
    fs::OpenOptions,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, GENERIC_ALL, GENERIC_WRITE, HANDLE, LocalFree},
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{
            Com::CoTaskMemFree,
            SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
        },
        UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT_PATH, SHGetKnownFolderPath},
    },
    core::w,
};

pub(super) fn expected_exe() -> Result<PathBuf, String> {
    program_files()
        .map(|base| base.join(r"mytools\mytools.exe"))
        .ok_or_else(|| "无法确认本机 Program Files 位置".into())
}

pub(super) fn check(exe: &Path) -> Result<(), String> {
    let expected = expected_exe()?;
    // 比较原始路径，拒绝 ..、额外分隔符、短文件名和其它别名。
    if !exe.as_os_str().eq_ignore_ascii_case(expected.as_os_str()) {
        return Err(format!("管理员登录启动要求程序位于 {}", expected.display()));
    }
    let dir = exe.parent().ok_or("缺少安装目录")?;
    let base = dir.parent().ok_or("缺少 Program Files 目录")?;
    for path in [base, dir, exe] {
        if !protected(path, path == exe) {
            return Err(format!(
                "请检查安装路径、链接和写入权限：{}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn program_files() -> Option<PathBuf> {
    let mut raw = ptr::null_mut();
    let base = unsafe {
        let hr = SHGetKnownFolderPath(
            &FOLDERID_ProgramFiles,
            KF_FLAG_DEFAULT_PATH as u32,
            ptr::null_mut(),
            &mut raw,
        );
        if hr < 0 || raw.is_null() {
            CoTaskMemFree(raw.cast());
            return None;
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let base = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        PathBuf::from(base)
    };
    let mut parts = base.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return None;
    };
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // 只接受卷根下的标准目录，不允许 UNC 或嵌套重定向。
    (parts.next() == Some(Component::RootDir)
        && matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
        && unsafe { GetDriveTypeW(root.as_ptr()) } == 3)
        .then_some(base)
}

fn protected(path: &Path, executable: bool) -> bool {
    let Ok(file) = OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    else {
        return false;
    };
    let handle = file.as_raw_handle();
    // 同一句柄检查类型、实际路径和权限，拒绝重解析点、盘符映射与 EXE 硬链接。
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut info) == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == executable
            || (executable && info.nNumberOfLinks != 1)
        {
            return false;
        }
        let mut name = [0u16; 512];
        let n = GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, 0) as usize;
        let mut expected = OsString::from(r"\\?\");
        expected.push(path);
        n < name.len()
            && OsString::from_wide(&name[..n]).eq_ignore_ascii_case(&expected)
            && protected_acl(handle)
    }
}

fn protected_acl(handle: HANDLE) -> bool {
    let mut owner = ptr::null_mut();
    let mut acl = ptr::null_mut();
    let mut sd = ptr::null_mut();
    unsafe {
        if GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut sd,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        // owner、acl 和所有 ACE 指向同一份系统返回的安全描述符。
        let ok = trusted(owner) && acl.as_ref().is_some_and(restricted);
        LocalFree(sd);
        ok
    }
}

fn trusted(sid: PSID) -> bool {
    // 使用固定服务 SID，避免受账户显示名称或系统语言影响。
    let installer = w!("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");
    unsafe {
        if sid.is_null() || IsValidSid(sid) == 0 {
            return false;
        }
        if IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
        {
            return true;
        }
        let mut trusted_installer = ptr::null_mut();
        if ConvertStringSidToSidW(installer, &mut trusted_installer) == 0 {
            return false;
        }
        let ok = EqualSid(sid, trusted_installer) != 0;
        LocalFree(trusted_installer);
        ok
    }
}

fn restricted(acl: &ACL) -> bool {
    // 目录中的写入位也涵盖添加文件/子目录。拒绝不认识的有效 ACE 和白名单外的写入授权。
    const MUTATE: u32 = GENERIC_WRITE
        | GENERIC_ALL
        | WRITE_DAC
        | WRITE_OWNER
        | DELETE
        | FILE_DELETE_CHILD
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES;
    (0..acl.AceCount as u32).all(|i| unsafe {
        let mut raw = ptr::null_mut();
        if GetAce(acl, i, &mut raw) == 0 {
            return false;
        }
        let header = &*raw.cast::<ACE_HEADER>();
        if header.AceFlags as u32 & INHERIT_ONLY_ACE != 0
            || header.AceType as u32 == ACCESS_DENIED_ACE_TYPE
        {
            return true;
        }
        if header.AceType as u32 != ACCESS_ALLOWED_ACE_TYPE {
            return false;
        }
        let ace = raw.cast::<ACCESS_ALLOWED_ACE>();
        (*ace).Mask & MUTATE == 0 || trusted(ptr::addr_of_mut!((*ace).SidStart).cast())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "只读核对当前机器的 Program Files 默认权限"]
    fn local_program_files_is_protected() {
        let base = program_files().unwrap();
        assert!(protected(&base, false));
    }

    #[test]
    fn rejects_other_install_locations() {
        assert!(check(Path::new(r"C:\Users\Public\mytools\mytools.exe")).is_err());
        assert!(check(Path::new(r"\\server\share\mytools\mytools.exe")).is_err());
        assert!(
            check(Path::new(
                r"C:\Program Files\mytools\..\mytools\mytools.exe"
            ))
            .is_err()
        );
    }

    #[test]
    fn rejects_write_or_delete_rights_for_untrusted_accounts() {
        for (sddl, expected) in [
            (w!("D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;FRFX;;;BU)"), true),
            (w!("D:(A;;GW;;;BU)"), false),
            (w!("D:(A;;0x40;;;AU)"), false),
            (w!("D:(A;;WD;;;WD)"), false),
        ] {
            unsafe {
                let mut sd = ptr::null_mut();
                assert_ne!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        sddl,
                        SDDL_REVISION_1,
                        &mut sd,
                        ptr::null_mut(),
                    ),
                    0
                );
                let mut acl = ptr::null_mut();
                let (mut present, mut defaulted) = (0, 0);
                assert_ne!(
                    GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted),
                    0
                );
                let ok = restricted(&*acl);
                LocalFree(sd);
                assert_eq!(ok, expected);
            }
        }
    }
}
