//! 可选的 Google 在线翻译增强：单张截图发一次 WinHTTP 请求，失败或限流就保留本地译文。

use std::ffi::c_void;

use serde_json::Value;
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{Error, HSTRING, PCWSTR, w};

const MAX_QUERY_LEN: usize = 6000;
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub fn percent_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xF) as usize] as char);
            }
        }
    }
    out
}

/// 一张截图只发一个请求：各段内部换行折叠成空格，段与段之间用 `\n` 拼起来。
pub fn translate_batch(texts: &[String]) -> Result<Vec<String>, String> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let joined: String = texts
        .iter()
        .map(|s| {
            s.split(['\r', '\n'])
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let encoded = percent_encode(&joined);
    if encoded.len() > MAX_QUERY_LEN {
        return Err("文本过长，跳过在线增强".into());
    }
    let path = format!("/translate_a/single?client=gtx&sl=en&tl=zh-CN&dt=t&q={encoded}");
    let body = http_get_https(w!("translate.googleapis.com"), &path)?;
    parse_google_response(&body, texts.len())
}

fn http_get_https(host: PCWSTR, path: &str) -> Result<String, String> {
    let session = WinHttpHandle(unsafe {
        WinHttpOpen(
            w!("TransLay/0.1"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(format!("WinHttpOpen: {}", Error::from_thread()));
    }
    unsafe {
        WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 6000)
            .map_err(|e| format!("WinHttpSetTimeouts: {e}"))?;
    }

    let connect =
        WinHttpHandle(unsafe { WinHttpConnect(session.0, host, INTERNET_DEFAULT_HTTPS_PORT, 0) });
    if connect.0.is_null() {
        return Err(format!("WinHttpConnect: {}", Error::from_thread()));
    }

    let path_h = HSTRING::from(path);
    let request = WinHttpHandle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            &path_h,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        return Err(format!("WinHttpOpenRequest: {}", Error::from_thread()));
    }

    unsafe {
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| format!("WinHttpSendRequest: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse: {e}"))?;
    }

    let mut status = 0u32;
    let mut len = size_of::<u32>() as u32;
    let mut idx = 0u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &raw mut len,
            &raw mut idx,
        )
        .map_err(|e| format!("WinHttpQueryHeaders: {e}"))?;
    }
    if status != 200 {
        return Err(format!("HTTP {status}"));
    }

    let mut body = Vec::new();
    loop {
        let mut avail = 0u32;
        unsafe {
            WinHttpQueryDataAvailable(request.0, &raw mut avail)
                .map_err(|e| format!("WinHttpQueryDataAvailable: {e}"))?;
        }
        if avail == 0 {
            break;
        }
        let chunk_len = avail.min(64 * 1024) as usize;
        if body.len() + chunk_len > MAX_BODY_BYTES {
            return Err("响应超过 2MB".into());
        }
        let mut buf = vec![0u8; chunk_len];
        let mut read = 0u32;
        unsafe {
            WinHttpReadData(
                request.0,
                buf.as_mut_ptr().cast(),
                chunk_len as u32,
                &raw mut read,
            )
            .map_err(|e| format!("WinHttpReadData: {e}"))?;
        }
        if read == 0 {
            break;
        }
        body.extend_from_slice(&buf[..read as usize]);
    }
    String::from_utf8(body).map_err(|e| format!("响应不是有效 UTF-8: {e}"))
}

pub fn parse_google_response(body: &str, expected: usize) -> Result<Vec<String>, String> {
    if expected == 0 {
        return Ok(Vec::new());
    }
    let val: Value = serde_json::from_str(body).map_err(|e| format!("解析 JSON 失败: {e}"))?;
    let segs = val
        .get(0)
        .and_then(|v| v.as_array())
        .ok_or_else(|| "响应缺少译文数组".to_string())?;
    let mut full = String::new();
    for seg in segs {
        if let Some(part) = seg.get(0).and_then(|v| v.as_str()) {
            full.push_str(part);
        }
    }
    if expected == 1 {
        return Ok(vec![full.trim().to_string()]);
    }
    let lines: Vec<String> = full.split('\n').map(|s| s.trim().to_string()).collect();
    if lines.len() != expected {
        return Err(format!(
            "段落数不匹配：期望 {expected}，实际 {}",
            lines.len()
        ));
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encode_basic_and_utf8() {
        assert_eq!(percent_encode("abc-_.~"), "abc-_.~");
        assert_eq!(percent_encode("Hello world!\n"), "Hello%20world%21%0A");
        assert_eq!(percent_encode("中文"), "%E4%B8%AD%E6%96%87");
    }

    #[test]
    fn parse_single_and_multi_paragraph() {
        let single = r#"[[["保存更改","Save changes",null,null,10]],"en"]"#;
        assert_eq!(
            parse_google_response(single, 1).unwrap(),
            vec!["保存更改".to_string()]
        );

        let multi =
            r#"[[["第一段。\n","First.\n",null,null,1],["第二段。","Second.",null,null,1]],"en"]"#;
        assert_eq!(
            parse_google_response(multi, 2).unwrap(),
            vec!["第一段。".to_string(), "第二段。".to_string()]
        );
    }

    #[test]
    fn parse_rejects_mismatched_line_count() {
        let multi = r#"[[["只有一行","Line1\nLine2",null,null,1]],"en"]"#;
        assert!(parse_google_response(multi, 2).is_err());
    }
}
