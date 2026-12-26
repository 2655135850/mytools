//! 每次仅连接所选服务的官方 HTTPS 地址，不转发凭据或返回服务端错误正文。
use crate::app::ui::to_wide;
use std::{ffi::c_void, ptr, time::Instant};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::core::w;

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

fn check(ok: bool) -> Result<(), String> {
    if ok {
        return Ok(());
    }
    let code = std::io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default();
    Err(format!("连接失败，请检查网络后重试（{code}）"))
}

fn handle(raw: *mut c_void) -> Result<Handle, String> {
    check(!raw.is_null())?;
    Ok(Handle(raw))
}

fn status(code: u32) -> Result<(), String> {
    let hint = match code {
        200..=299 => return Ok(()),
        401 | 403 => "检查 API Key 与访问权限",
        402 => "账户余额不足",
        429 => "请求过快或额度不足",
        400 | 404 | 422 => "请检查模型名称及其图片输入能力",
        413 => "内容过大，请缩小选区",
        500..=599 => "服务暂不可用，请稍后再试",
        _ => "服务未接受请求",
    };
    Err(format!("{hint}（HTTP {code}）"))
}

pub(super) fn post(host: &str, path: &str, key: &str, body: &[u8]) -> Result<Vec<u8>, String> {
    if body.len() > 24 * 1024 * 1024 {
        return Err("图片过大，请缩小选区".into());
    }
    let size = body.len() as u32;
    unsafe {
        let session = handle(WinHttpOpen(
            w!("mytools/1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        check(WinHttpSetTimeouts(session.0, 8000, 10000, 30000, 90000) != 0)?;
        let conn = handle(WinHttpConnect(session.0, to_wide(host).as_ptr(), 443, 0))?;
        let req = handle(WinHttpOpenRequest(
            conn.0,
            w!("POST"),
            to_wide(path).as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        check(
            WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                ptr::from_ref(&policy).cast(),
                4,
            ) != 0,
        )?;
        let headers = to_wide(&format!(
            "Content-Type: application/json\r\nAuthorization: Bearer {key}\r\n"
        ));
        check(
            WinHttpSendRequest(
                req.0,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                body.as_ptr().cast(),
                size,
                size,
                0,
            ) != 0,
        )?;
        check(WinHttpReceiveResponse(req.0, ptr::null_mut()) != 0)?;
        let mut code = 0u32;
        let mut len = 4;
        check(
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                ptr::from_mut(&mut code).cast(),
                &mut len,
                ptr::null_mut(),
            ) != 0,
        )?;
        status(code)?;
        let start = Instant::now();
        let mut bytes = Vec::new();
        let mut buf = [0u8; 16384];
        loop {
            let mut n = 0;
            check(WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) != 0)?;
            if n == 0 {
                return Ok(bytes);
            }
            if bytes.len() + n as usize > 4 * 1024 * 1024 || start.elapsed().as_secs() > 120 {
                return Err("响应过长或超时，请缩小选区后重试".into());
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        }
    }
}
