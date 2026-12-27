//! 密钥由 Windows 当前用户的 DPAPI 保护。配置文件只保存带标记的密文。
use std::{ptr, slice};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::*;

const PREFIX: &str = "dpapi:";
const INVALID: &str = "无法解密 API Key，请在当前 Windows 账户下重新填写";

pub(super) fn base64(input: &[u8], prefix: &str) -> Result<String, String> {
    let mut len = 0;
    let size = u32::try_from(input.len()).map_err(|_| "数据过大")?;
    let flags = CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF;
    unsafe {
        if CryptBinaryToStringA(input.as_ptr(), size, flags, ptr::null_mut(), &mut len) == 0 {
            return Err("无法计算编码长度".into());
        }
        let mut buf = vec![0; prefix.len() + len as usize];
        buf[..prefix.len()].copy_from_slice(prefix.as_bytes());
        let out = buf[prefix.len()..].as_mut_ptr();
        if CryptBinaryToStringA(input.as_ptr(), size, flags, out, &mut len) == 0 {
            return Err("数据编码失败".into());
        }
        buf.truncate(prefix.len() + len as usize);
        String::from_utf8(buf).map_err(|_| "数据编码无效".into())
    }
}

fn protect(data: &[u8], seal: bool) -> Result<Vec<u8>, String> {
    let src = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &src,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &src,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(if seal {
                "Windows 无法加密密钥，未保存"
            } else {
                INVALID
            }
            .into());
        }
        let bytes = slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = bytes.to_vec();
        bytes.fill(0);
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}

pub(super) fn valid(key: &str) -> bool {
    (8..=1024).contains(&key.len()) && key.bytes().all(|c| c.is_ascii_graphic())
}

pub(super) fn seal(key: &str) -> Result<String, String> {
    if !valid(key) {
        return Err("请全选后粘贴完整 API Key，或清空以移除".into());
    }
    base64(&protect(key.as_bytes(), true)?, PREFIX)
}

pub(super) fn open(saved: &str) -> Result<String, String> {
    let raw = saved
        .strip_prefix(PREFIX)
        .filter(|s| (1..=8192).contains(&s.len()))
        .ok_or(INVALID)?;
    let mut len = raw.len() as u32;
    let mut buf = vec![0; raw.len()];
    unsafe {
        if CryptStringToBinaryA(
            raw.as_ptr(),
            len,
            CRYPT_STRING_BASE64,
            buf.as_mut_ptr(),
            &mut len,
            ptr::null_mut(),
            ptr::null_mut(),
        ) == 0
        {
            return Err(INVALID.into());
        }
    }
    let key = String::from_utf8(protect(&buf[..len as usize], false)?).map_err(|_| INVALID)?;
    if !valid(&key) {
        return Err(INVALID.into());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_base64_and_user_encryption_round_trip() {
        assert_eq!(base64(b"abcd", "").unwrap(), "YWJjZA==");
        let dummy = "dummy-test-token";
        let stored = seal(dummy).unwrap();
        assert!(!stored.contains(dummy));
        assert_eq!(open(&stored).unwrap(), dummy);
        assert!(open(dummy).is_err());
        assert!(seal("invalid\r\nheader").is_err());
    }
}
