//! 每次仅连接所选服务的官方 HTTPS 地址，不转发凭据或返回服务端错误正文。
use crate::app::ui::to_wide;
use std::{ffi::c_void, ptr, time::Instant};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::core::w;

const MAX_REQUEST_BYTES: usize = 24 * 1024 * 1024;

pub(super) fn check_request_size(bytes: usize) -> Result<(), String> {
    if bytes > MAX_REQUEST_BYTES {
        return Err("请求超过 24 MiB，请减少图片、缩小尺寸或缩短文字".into());
    }
    Ok(())
}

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

#[derive(Clone, Copy)]
enum Purpose {
    Models,
    Text,
    Image,
}

fn status(code: u32, bytes: &[u8], path: &str, purpose: Purpose) -> Result<(), String> {
    if (200..=299).contains(&code) {
        return Ok(());
    }
    // 只比较白名单错误码，不显示服务端可能含有原文、请求头或密钥的错误正文。
    let body = serde_json::from_slice::<serde_json::Value>(bytes).unwrap_or_default();
    let error = body["error"]["code"].as_str().unwrap_or_default();
    let hint = match (code, error) {
        (401, _) => "密钥无效，请在 AI 设置中检查当前服务商的 API Key",
        (403, _) => "当前密钥没有调用权限，请检查项目权限和服务可用区域",
        (402, _) | (429, "insufficient_quota") => "账户额度不足，请检查 API 账单",
        (429, _) => "请求过快或额度不足",
        (400 | 404 | 422, _) if matches!(purpose, Purpose::Models) => {
            "获取模型列表失败，请检查服务商和网络代理"
        }
        (400 | 404 | 422, "model_not_found" | "invalid_model") => {
            "模型不存在或当前项目无权调用，请核对 AI 设置中的模型名及密钥所属项目"
        }
        (404, _) => {
            return Err(format!(
                "服务未找到请求的资源（HTTP 404）。请核对模型访问权限和网络代理。\r\n接口  {path}"
            ));
        }
        (400 | 422, _) if matches!(purpose, Purpose::Image) => {
            "图片请求未被接受，请核对图片大小和模型的图片输入能力"
        }
        (400 | 422, _) => "文字请求未被接受，请检查模型与文字长度",
        (413, _) => "内容过大，请缩短文字或缩小选区",
        (500..=599, _) => "服务暂不可用，请稍后再试",
        _ => "服务未接受请求",
    };
    Err(format!("{hint}（HTTP {code}）"))
}

pub(super) fn post(
    host: &str,
    path: &str,
    key: &str,
    body: Vec<u8>,
    image: bool,
) -> Result<Vec<u8>, String> {
    request(
        host,
        path,
        key,
        body,
        if image { Purpose::Image } else { Purpose::Text },
    )
}

pub(super) fn get_models(host: &str, path: &str, key: &str) -> Result<Vec<u8>, String> {
    request(host, path, key, Vec::new(), Purpose::Models)
}

fn request(
    host: &str,
    path: &str,
    key: &str,
    body: Vec<u8>,
    purpose: Purpose,
) -> Result<Vec<u8>, String> {
    let listing = matches!(purpose, Purpose::Models);
    check_request_size(body.len())?;
    let size = body.len() as u32;
    unsafe {
        let session = handle(WinHttpOpen(
            w!("PanTools/1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        ))?;
        check(
            WinHttpSetTimeouts(
                session.0,
                8000,
                10000,
                30000,
                if listing { 15000 } else { 90000 },
            ) != 0,
        )?;
        let conn = handle(WinHttpConnect(session.0, to_wide(host).as_ptr(), 443, 0))?;
        let req = handle(WinHttpOpenRequest(
            conn.0,
            if listing { w!("GET") } else { w!("POST") },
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
        let content_type = if listing {
            ""
        } else {
            "Content-Type: application/json\r\n"
        };
        let headers = to_wide(&format!("{content_type}Authorization: Bearer {key}\r\n"));
        check(
            WinHttpSendRequest(
                req.0,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                if listing {
                    ptr::null()
                } else {
                    body.as_ptr().cast()
                },
                size,
                size,
                0,
            ) != 0,
        )?;
        check(WinHttpReceiveResponse(req.0, ptr::null_mut()) != 0)?;
        // WinHTTP 的可选发送缓冲区须保留至收到响应头。
        drop(body);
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
        let success = (200..=299).contains(&code);
        let limit = if success { 4 * 1024 * 1024 } else { 32 * 1024 };
        let start = Instant::now();
        let mut bytes = Vec::new();
        let mut buf = [0u8; 16384];
        loop {
            let mut n = 0;
            check(WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) != 0)?;
            if n == 0 || (!success && bytes.len() + n as usize > limit) {
                status(code, &bytes, path, purpose)?;
                return Ok(bytes);
            }
            if bytes.len() + n as usize > limit || start.elapsed().as_secs() > 120 {
                return Err(if listing {
                    "模型列表过长或请求超时，请重试"
                } else {
                    "响应过长或超时，请缩小选区后重试"
                }
                .into());
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_hints_never_leak_server_text_or_mislabel_404_as_vision() {
        let path = "/v1/responses";
        let model = br#"{"error":{"code":"model_not_found","message":"private"}}"#;
        let err = status(404, model, path, Purpose::Text).unwrap_err();
        assert!(err.contains("项目") && !err.contains("图片") && !err.contains("private"));
        let route = status(404, b"<html>private</html>", path, Purpose::Image).unwrap_err();
        assert!(route.contains(path) && !route.contains("private") && !route.contains("图片"));
        for image in [false, true] {
            assert_eq!(
                status(
                    400,
                    b"",
                    path,
                    if image { Purpose::Image } else { Purpose::Text }
                )
                .unwrap_err()
                .contains("图片"),
                image
            );
        }
        let denied = status(404, model, path, Purpose::Models).unwrap_err();
        assert!(denied.contains("模型列表") && !denied.contains("private"));
        assert!(status(200, b"", path, Purpose::Text).is_ok());
    }
}
