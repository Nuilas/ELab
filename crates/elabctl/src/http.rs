// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-dependency HTTP/1.1 localhost client for `elabctl` and `elabctl mcp`.
//! Strictly restricts target host to loopback (`127.0.0.1`, `localhost`, `[::1]`)
//! so admin/mcp bearer tokens can never leak over the network (OWASP A10 SSRF).

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;

#[derive(Clone, Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// Why the server refused: its `error` text, else the bare status.
    pub fn error_text(&self) -> String {
        let text = self.json().ok().and_then(|v| v["error"].as_str().map(str::to_owned));
        text.unwrap_or_else(|| format!("HTTP {}", self.status))
    }

    pub fn json(&self) -> Result<Value, String> {
        if self.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&self.body).map_err(|e| format!("geçersiz JSON yanıtı: {e}"))
    }
}

/// Validates that `api_url` targets loopback only and returns `(host, port)`.
pub fn parse_loopback_api(api_url: &str) -> Result<(String, u16), String> {
    let stripped = api_url
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| "API adresi http:// ile başlamalı (yalnız localhost)".to_owned())?;
    let authority = stripped.split('/').next().unwrap_or("");
    let (host, port_str) = if let Some(rest) = authority.strip_prefix('[') {
        let (h, tail) = rest
            .split_once(']')
            .ok_or_else(|| "geçersiz IPv6 adresi".to_owned())?;
        let p = if tail.is_empty() {
            "7080"
        } else if let Some(p) = tail.strip_prefix(':') {
            p
        } else {
            return Err(format!("geçersiz IPv6 adresi: {authority}"));
        };
        (format!("[{h}]"), p)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h.to_owned(), p)
    } else {
        (authority.to_owned(), "7080")
    };

    let lower = host.to_ascii_lowercase();
    if lower != "127.0.0.1" && lower != "localhost" && lower != "[::1]" {
        return Err(format!("güvenlik reddi: yalnız yerel sunucuya izin verilir ({host})"));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("geçersiz port: {port_str}"))?;
    Ok((host, port))
}

/// Reads `%ProgramData%\ELab\<token_file>` (e.g., `admin.token` or `mcp.token`).
pub fn read_programdata_token(token_file: &str) -> Option<String> {
    let base = std::env::var("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("ELabData"));
    let raw = std::fs::read_to_string(base.join("ELab").join(token_file)).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() { None } else { Some(trimmed.to_owned()) }
}

/// Maximum local REST API response read into memory (OWASP A04).
const MAX_HTTP_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

fn validate_http_token_field(name: &str, val: &str) -> Result<(), String> {
    if val.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(format!("geçersiz HTTP {name} başlığı"));
    }
    Ok(())
}

fn validate_http_request_target(method: &str, path: &str) -> Result<(), String> {
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(format!("geçersiz HTTP metodu: {method}"));
    }
    if !path.starts_with('/')
        || path.len() > 2048
        || path.bytes().any(|b| b <= 0x20 || b == 0x7F)
    {
        return Err("geçersiz HTTP yolu (boşluk veya kontrol karakteri yasak)".into());
    }
    Ok(())
}

/// Executes a synchronous HTTP/1.1 request against the local ELab REST API.
pub fn request_json(
    api_url: &str,
    method: &str,
    path: &str,
    token: &str,
    actor: &str,
    body: Option<&Value>,
) -> Result<HttpResponse, String> {
    validate_http_request_target(method, path)?;
    validate_http_token_field("Authorization", token)?;
    validate_http_token_field("X-Lab-Actor", actor)?;

    let (host, port) = parse_loopback_api(api_url)?;
    let connect_host = if host == "[::1]" { "::1" } else { host.as_str() };
    let mut stream = TcpStream::connect((connect_host, port))
        .map_err(|e| format!("ELab sunucusuna bağlanılamadı ({host}:{port}): {e}"))?;
    // Sending files or asking GitHub answers only when it is done; files may be of any size.
    let answer_wait = match (method, path) {
        ("GET", _) => Some(Duration::from_secs(10)),
        (_, "/api/files/send") => None,
        _ => Some(Duration::from_secs(600)),
    };
    let _ = stream.set_read_timeout(answer_wait);
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let payload = match body {
        Some(v) => serde_json::to_vec(v).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };

    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {token}\r\nX-Lab-Actor: {actor}\r\nConnection: close\r\n"
    );
    if !payload.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", payload.len()));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .and_then(|()| stream.write_all(&payload))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("istek gönderilemedi: {e}"))?;

    let mut raw = Vec::new();
    stream
        .take(MAX_HTTP_RESPONSE_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("yanıt okunamadı: {e}"))?;
    if raw.len() as u64 > MAX_HTTP_RESPONSE_BYTES {
        return Err("HTTP yanıtı 8 MB sınırını aştı".into());
    }
    parse_http_response(&raw)
}

pub fn parse_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "bozuk HTTP yanıtı".to_owned())?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| "geçersiz HTTP başlığı".to_owned())?;
    let mut lines = head.lines();
    let status_line = lines.next().ok_or_else(|| "eksik durum satırı".to_owned())?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("geçersiz HTTP durum kodu: {status_line}"))?;

    let is_chunked = lines.any(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("transfer-encoding:") && low.contains("chunked")
    });
    let raw_body = &raw[split + 4..];
    let body = if is_chunked {
        decode_chunked(raw_body)?
    } else {
        raw_body.to_vec()
    };
    Ok(HttpResponse { status, body })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut saw_terminator = false;
    while let Some(pos) = data.windows(2).position(|w| w == b"\r\n") {
        let len_str = std::str::from_utf8(&data[..pos])
            .map_err(|_| "geçersiz chunk uzunluğu".to_owned())?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len = usize::from_str_radix(len_str, 16)
            .map_err(|_| format!("geçersiz hex chunk boyutu: {len_str}"))?;
        data = &data[pos + 2..];
        if len == 0 {
            saw_terminator = true;
            break;
        }
        let Some(end) = len.checked_add(2) else {
            return Err("geçersiz chunk boyutu".to_owned());
        };
        if data.len() < end {
            return Err("eksik chunk gövdesi".to_owned());
        }
        if &data[len..end] != b"\r\n" {
            return Err("geçersiz chunk sonlandırıcısı".to_owned());
        }
        out.extend_from_slice(&data[..len]);
        data = &data[end..];
    }
    if !saw_terminator {
        return Err("eksik chunk bitiş işareti".to_owned());
    }
    Ok(out)
}

/// Polls `/api/approvals/{id}` up to 65 seconds after receiving `202 Accepted`.
/// Returns `Ok(true)` if approved, `Ok(false)` if denied/expired.
pub fn poll_approval(api_url: &str, token: &str, actor: &str, approval_id: &str) -> Result<bool, String> {
    let deadline = Instant::now() + Duration::from_secs(65);
    let path = format!("/api/approvals/{approval_id}");
    while Instant::now() < deadline {
        let resp = request_json(api_url, "GET", &path, token, actor, None)?;
        if resp.status != 200 {
            return Err(format!("onay sorgusu başarısız (HTTP {})", resp.status));
        }
        let v = resp.json()?;
        match v.get("state").and_then(Value::as_str) {
            Some("approved") => return Ok(true),
            Some("denied") | Some("expired") => return Ok(false),
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_guard_blocks_remote_hosts_to_prevent_token_ssrf() {
        assert_eq!(parse_loopback_api("http://127.0.0.1:7080").unwrap(), ("127.0.0.1".into(), 7080));
        assert_eq!(parse_loopback_api("http://localhost:7080").unwrap(), ("localhost".into(), 7080));
        assert_eq!(parse_loopback_api("http://[::1]:7080").unwrap(), ("[::1]".into(), 7080));
        assert!(parse_loopback_api("http://192.168.1.10:7080").is_err());
        assert!(parse_loopback_api("http://evil.example.com:7080").is_err());
        assert!(parse_loopback_api("https://127.0.0.1:7080").is_err());
    }

    #[test]
    fn parses_plain_and_chunked_http_responses() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        let r = parse_http_response(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.json().unwrap()["ok"], true);

        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n{\"ok\":true}\r\n0\r\n\r\n";
        let r2 = parse_http_response(chunked).unwrap();
        assert_eq!(r2.json().unwrap()["ok"], true);
    }

    #[test]
    fn rejects_http_crlf_whitespace_and_path_smuggling_before_connecting() {
        // Method validation
        assert!(validate_http_request_target("GET", "/api/info").is_ok());
        assert!(validate_http_request_target("get", "/api/info").is_err());
        assert!(validate_http_request_target("GET\r\nX: 1", "/api/info").is_err());
        // Path validation (blocks spaces, CRLF, missing leading slash)
        assert!(validate_http_request_target("GET", "api/info").is_err());
        assert!(validate_http_request_target("GET", "/api/hosts/PC-01 HTTP/1.1\r\nHost: x").is_err());
        assert!(validate_http_request_target("GET", "/api/hosts/PC-01\r\nX-Inject: 1").is_err());
        // Header field validation
        assert!(validate_http_token_field("Authorization", "good-token_123").is_ok());
        assert!(validate_http_token_field("Authorization", "bad\r\nX-Evil: 1").is_err());
        assert!(validate_http_token_field("X-Lab-Actor", "cli\nfake").is_err());
        // End-to-end `request_json` must fail validation immediately without touching the network.
        let err = request_json("http://127.0.0.1:1", "GET", "/api/hosts/a b", "tok", "cli", None).unwrap_err();
        assert!(err.contains("geçersiz HTTP yolu"));
    }
}
