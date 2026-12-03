//! General HTTPS requests over WinHTTP (the OS TLS stack and proxy settings; no extra
//! dependencies). Used by the widget connectors. Blocking: call from worker threads.
//!
//! Every request has 8 s resolve/connect/send/receive timeouts and a 16 MB body cap.

use crate::util::wide;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

/// A response: status code and body (returned for every status, not just 200).
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Splits "https://host[:port]/path?query" into (host, port, path). Only https.
pub fn split_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("https://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, 443),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port, path.to_string()))
}

/// Performs an HTTPS request. `headers` are sent as-is ("Name", "value").
/// Returns Err with a short reason for network failures (not for HTTP error statuses).
pub fn request(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Result<Response, String> {
    request_inner(method, url, headers, body, true, 16 * 1024 * 1024)
}
fn request_inner(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>, allow_redirects: bool, max_body: usize) -> Result<Response, String> {
    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }
    // URL paths, queries and even host strings may contain credentials.
    // Never include the supplied URL in an error, including malformed input.
    let (host, port, path) = split_url(url).ok_or_else(|| "bad url".to_string())?;
    let agent = wide("LaminarDock/0.2 (+https://github.com/davesousa/Laminar_Dock)");
    let whost = wide(&host);
    let wpath = wide(&path);
    let verb = wide(method);
    let mut hdr = String::new();
    for (k, v) in headers {
        hdr.push_str(k);
        hdr.push_str(": ");
        hdr.push_str(v);
        hdr.push_str("\r\n");
    }
    let whdr: Vec<u16> = hdr.encode_utf16().collect();
    unsafe {
        let session = H(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err("network unavailable".into());
        }
        let _ = WinHttpSetTimeouts(session.0, 8000, 8000, 8000, 8000);
        let connect = H(WinHttpConnect(session.0, PCWSTR(whost.as_ptr()), port, 0));
        if connect.0.is_null() {
            return Err("can't reach service".into());
        }
        let req = H(WinHttpOpenRequest(connect.0, PCWSTR(verb.as_ptr()), PCWSTR(wpath.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err("request failed".into());
        }
        if !allow_redirects {
            let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
            // Failure must stop the request: following an untrusted redirect is not safe.
            WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy))
                .map_err(|_| "cannot disable redirects".to_string())?;
        }
        let (bptr, blen) = match body {
            Some(b) => (Some(b.as_ptr() as *const core::ffi::c_void), b.len() as u32),
            None => (None, 0),
        };
        WinHttpSendRequest(req.0, if whdr.is_empty() { None } else { Some(&whdr) }, bptr, blen, blen, 0).map_err(|e| format!("can't reach service ({})", e.code().0 & 0xFFFF))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| "no answer from service".to_string())?;
        let mut status = 0u32;
        let mut len = 4u32;
        let mut idx = 0u32;
        let _ = WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut _), &mut len, &mut idx);
        let out = crate::http_body::read_bounded_with_limit(|buf| {
            let mut read = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut read)
                .map_err(|_| std::io::Error::other("response read failed"))?;
            Ok(read as usize)
        }, max_body).map_err(|error| error.to_string())?;
        Ok(Response { status: status as u16, body: out })
    }
}

/// GET with headers.
pub fn get(url: &str, headers: &[(&str, &str)]) -> Result<Response, String> {
    request("GET", url, headers, None)
}

/// GET a fixed service URL without following redirects to another host.
pub fn get_no_redirect(url: &str, headers: &[(&str, &str)]) -> Result<Response, String> {
    request_inner("GET", url, headers, None, false, 16 * 1024 * 1024)
}

/// Fixed-host images can impose a tighter streaming limit than full downloads.
pub fn get_no_redirect_limited(url: &str, max_body: usize) -> Result<Response, String> {
    request_inner("GET", url, &[], None, false, max_body.min(16 * 1024 * 1024))
}

/// POST a JSON body (adds Content-Type).
pub fn post_json(url: &str, headers: &[(&str, &str)], body: &serde_json::Value) -> Result<Response, String> {
    let mut h: Vec<(&str, &str)> = headers.to_vec();
    h.push(("Content-Type", "application/json"));
    let b = serde_json::to_vec(body).unwrap_or_default();
    request("POST", url, &h, Some(&b))
}

/// POST an application/x-www-form-urlencoded body built from pairs.
pub fn post_form(url: &str, headers: &[(&str, &str)], form: &[(&str, &str)]) -> Result<Response, String> {
    let mut h: Vec<(&str, &str)> = headers.to_vec();
    h.push(("Content-Type", "application/x-www-form-urlencoded"));
    let b: Vec<String> = form.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect();
    request("POST", url, &h, Some(b.join("&").as_bytes()))
}

/// Percent-encodes a query-string component.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Standard base64 (for HTTP Basic auth).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn url() {
        assert_eq!(split_url("https://api.x.com/2/users?a=1"), Some(("api.x.com".into(), 443, "/2/users?a=1".into())));
        assert_eq!(split_url("https://h:8443"), Some(("h".into(), 8443, "/".into())));
        assert_eq!(split_url("http://h/"), None);
    }
    #[test]
    fn invalid_url_error_never_contains_private_address() {
        let error = request("GET", "http://private-secret@example.invalid/path?token=private-secret", &[], None).unwrap_err();
        assert_eq!(error, "bad url");
        assert!(!error.contains("private-secret"));
    }
    #[test]
    fn b64() {
        assert_eq!(base64(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64(b"ab"), "YWI=");
    }
}
