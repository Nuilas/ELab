// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional HTTP MCP server (JSON-RPC 2.0 over `POST /mcp`) with bearer/header token auth.
//! Configured from Ayarlar → MCP and disabled by default (`hub.mcp_enabled = false`).
//! All tool actions reuse the exact same `SharedHub` allowlist, approval queue, and
//! `decide_approval` execution path as the local REST API (`AGENTS.md` §4.4).

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use elab_pki::constant_time_eq;
use serde_json::{Value, json};

use crate::rest::SharedHub;

const MAX_MCP_BODY_BYTES: usize = 256 * 1024;
const MIN_MCP_TOKEN_LEN: usize = 16;

/// Handle to a running HTTP MCP listener; dropping or replacing it stops the server.
pub struct McpListenerHandle {
    pub bind_addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for McpListenerHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Validates and parses the configured MCP bind IP and port.
pub fn parse_mcp_addr(bind: &str, port: u16) -> Result<SocketAddr, String> {
    if port == 0 {
        return Err("MCP portu 1–65535 arasında olmalı".into());
    }
    let ip: std::net::IpAddr = bind
        .trim()
        .parse()
        .map_err(|_| "MCP adresi geçerli bir IP olmalı (ör. 127.0.0.1)".to_owned())?;
    Ok(SocketAddr::new(ip, port))
}

/// Validates a user-chosen MCP auth token/password.
pub fn validate_mcp_token(token: &str) -> Result<(), &'static str> {
    let t = token.trim();
    if t.len() < MIN_MCP_TOKEN_LEN {
        return Err("MCP şifresi/token en az 16 karakter olmalı");
    }
    if t.len() > 256 || t.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("MCP şifresi/token boşluk veya kontrol karakteri içeremez");
    }
    Ok(())
}

/// Generates a fresh 32-byte (64 hex char) cryptographic MCP token.
pub fn generate_mcp_token() -> String {
    crate::store::generate_token_hex()
}

/// Starts the HTTP MCP listener on `bind:port`.
pub async fn start_mcp_listener(
    shared: SharedHub,
    bind: &str,
    port: u16,
) -> Result<McpListenerHandle, String> {
    let addr = parse_mcp_addr(bind, port)?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| format!("MCP {addr} dinlenemedi: {e}"))?;
    let router = build_mcp_router(shared);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(McpListenerHandle { bind_addr: addr, task })
}

pub fn build_mcp_router(shared: SharedHub) -> Router {
    Router::new()
        .route("/mcp", post(post_mcp))
        .route("/mcp/health", get(get_health))
        .layer(DefaultBodyLimit::max(MAX_MCP_BODY_BYTES))
        .with_state(shared)
}

fn check_mcp_auth(headers: &HeaderMap, expected_token: &str) -> bool {
    if expected_token.len() < MIN_MCP_TOKEN_LEN {
        return false;
    }
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer ").or_else(|| s.strip_prefix("bearer ")))
        .or_else(|| headers.get("x-elab-token").and_then(|v| v.to_str().ok()))
        .map(str::trim);
    let Some(tok) = provided else {
        return false;
    };
    constant_time_eq(tok.as_bytes(), expected_token.as_bytes())
}

async fn get_health(State(st): State<SharedHub>, headers: HeaderMap) -> StatusCode {
    let hub = st.hub.lock().await;
    if !hub.mcp_enabled {
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    if !check_mcp_auth(&headers, &hub.mcp_token) {
        return StatusCode::UNAUTHORIZED;
    }
    StatusCode::OK
}

fn tool_def(name: &str, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
    })
}

fn list_tools_payload(screenshot_enabled: bool, exec_enabled: bool) -> Value {
    let target_props = json!({
        "all": { "type": "boolean" },
        "room": { "type": "string" },
        "hosts": { "type": "array", "items": { "type": "string" } },
        "dry_run": { "type": "boolean" }
    });
    let mut tools = vec![
        tool_def("list_hosts", "Kayıtlı/çevrimiçi bilgisayarları listeler.", json!({ "type": "object", "properties": {} })),
        tool_def("list_alerts", "Aktif uyarıları listeler.", json!({ "type": "object", "properties": {} })),
        tool_def("sites_list", "Engelli site listesini döner.", json!({ "type": "object", "properties": {} })),
        tool_def(
            "lock",
            "Seçili bilgisayarların ekranını kilitler.",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "text": { "type": "string" }
                }
            }),
        ),
        tool_def("unlock", "Kilidi açar (öğretmen onayı gerektirir).", json!({ "type": "object", "properties": target_props })),
        tool_def(
            "message",
            "Ekrana süreli mesaj gönderir.",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "text": { "type": "string" },
                    "timeout": { "type": "integer" }
                },
                "required": ["text"]
            }),
        ),
        tool_def("wake", "Kapalı bilgisayarları Wake-on-LAN ile açar.", json!({ "type": "object", "properties": target_props })),
        tool_def(
            "power",
            "Bilgisayarı kapatır veya yeniden başlatır (öğretmen onayı gerektirir).",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "op": { "type": "string", "enum": ["shutdown", "reboot"] }
                },
                "required": ["op"]
            }),
        ),
        tool_def("show_start", "Öğretmen ekran yayınını başlatır (öğretmen onayı gerektirir).", json!({ "type": "object", "properties": target_props })),
        tool_def("show_stop", "Ekran yayınını durdurur.", json!({ "type": "object", "properties": target_props })),
        tool_def(
            "usb_set",
            "USB depolama kısıtını ayarlar (açmak öğretmen onayı gerektirir).",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "blocked": { "type": "boolean" }
                },
                "required": ["blocked"]
            }),
        ),
        tool_def(
            "internet_set",
            "İnternet erişimini ayarlar (açmak öğretmen onayı gerektirir).",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "blocked": { "type": "boolean" }
                },
                "required": ["blocked"]
            }),
        ),
        tool_def(
            "sites_set",
            "Site engelini açıp kapatır (kapatmak öğretmen onayı gerektirir).",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "enabled": { "type": "boolean" }
                },
                "required": ["enabled"]
            }),
        ),
    ];
    if screenshot_enabled {
        tools.push(tool_def(
            "screenshot",
            "Tek bilgisayarın ekran görüntüsünü ister.",
            json!({
                "type": "object",
                "properties": { "host": { "type": "string" } },
                "required": ["host"]
            }),
        ));
    }
    if exec_enabled {
        tools.push(tool_def(
            "exec",
            "Seçili bilgisayarlarda sabit argümanlı komut çalıştırır (her zaman öğretmen onayı gerektirir).",
            json!({
                "type": "object",
                "properties": {
                    "all": target_props["all"],
                    "room": target_props["room"],
                    "hosts": target_props["hosts"],
                    "dry_run": target_props["dry_run"],
                    "program": { "type": "string" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "timeout_s": { "type": "integer", "minimum": 1, "maximum": 300 }
                },
                "required": ["program"]
            }),
        ));
    }
    json!({ "tools": tools })
}

async fn dispatch_http_tool(st: &SharedHub, token: &str, name: &str, args: &Value) -> Result<Value, String> {
    use axum::extract::{Path, State};
    use axum::http::HeaderValue;
    use axum::response::IntoResponse;

    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:7080"));
    headers.insert(
        "x-elab-token",
        HeaderValue::from_str(token).map_err(|_| "geçersiz token".to_owned())?,
    );
    headers.insert("x-elab-role", HeaderValue::from_static("mcp"));

    let resp = match name {
        "list_hosts" => crate::rest::get_hosts(State(st.clone()), headers)
            .await
            .into_response(),
        "list_alerts" => crate::rest::get_alerts(State(st.clone()), headers)
            .await
            .into_response(),
        "sites_list" => crate::rest::get_sites(State(st.clone()), headers)
            .await
            .into_response(),
        "screenshot" => {
            let host = args
                .get("host")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
                .ok_or_else(|| "geçersiz host kimliği".to_owned())?;
            crate::rest::get_screenshot(State(st.clone()), headers, Path(host.to_owned()))
                .await
                .into_response()
        }
        _ => {
            let action = match name {
                "lock" => "lock",
                "unlock" => "unlock",
                "message" => "message",
                "wake" => "wake",
                "show_start" => "show_start",
                "show_stop" => "show_stop",
                "exec" => "exec",
                "power" => match args.get("op").and_then(Value::as_str) {
                    Some("shutdown") => "shutdown",
                    Some("reboot") => "reboot",
                    _ => return Err("power için op (shutdown | reboot) gerekli".into()),
                },
                "usb_set" => match args.get("blocked").and_then(Value::as_bool) {
                    Some(true) => "usb_block",
                    Some(false) => "usb_unblock",
                    None => return Err("usb_set için blocked (true | false) gerekli".into()),
                },
                "internet_set" => match args.get("blocked").and_then(Value::as_bool) {
                    Some(true) => "internet_off",
                    Some(false) => "internet_on",
                    None => return Err("internet_set için blocked (true | false) gerekli".into()),
                },
                "sites_set" => match args.get("enabled").and_then(Value::as_bool) {
                    Some(true) => "sites_on",
                    Some(false) => "sites_off",
                    None => return Err("sites_set için enabled (true | false) gerekli".into()),
                },
                _ => return Err(format!("bilinmeyen araç: {name}")),
            };
            let params = match name {
                "lock" => json!({ "text": args.get("text").and_then(Value::as_str) }),
                "message" => json!({
                    "text": args.get("text").and_then(Value::as_str).unwrap_or(""),
                    "timeout": args.get("timeout").and_then(Value::as_u64),
                }),
                "exec" => json!({
                    "program": args.get("program").and_then(Value::as_str).unwrap_or(""),
                    "args": args.get("args").cloned().unwrap_or_else(|| json!([])),
                    "timeout_s": args.get("timeout_s").and_then(Value::as_u64).unwrap_or(30),
                }),
                _ => json!({}),
            };
            let targets = json!({
                "all": args.get("all").and_then(Value::as_bool).unwrap_or(false),
                "room": args.get("room").and_then(Value::as_str),
                "ids": args.get("hosts").or_else(|| args.get("ids")).cloned().unwrap_or_else(|| json!([]))
            });
            let body = json!({
                "action": action,
                "targets": targets,
                "dry_run": args.get("dry_run").and_then(Value::as_bool).unwrap_or(false),
                "params": params,
            });
            let req: crate::rest::ActionReq =
                serde_json::from_value(body).map_err(|e| format!("geçersiz parametre: {e}"))?;
            crate::rest::post_action(State(st.clone()), headers, Json(req))
                .await
                .into_response()
        }
    };
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| e.to_string())?;
    let parsed: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    if status.is_success() || status == StatusCode::ACCEPTED {
        Ok(parsed)
    } else {
        let msg = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or(status.canonical_reason().unwrap_or("hata"));
        Err(format!("{status}: {msg}"))
    }
}

async fn post_mcp(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let (enabled, token, screenshot_enabled, exec_enabled) = {
        let hub = st.hub.lock().await;
        (
            hub.mcp_enabled,
            hub.mcp_token.clone(),
            hub.mcp_screenshot_enabled,
            hub.mcp_exec_enabled,
        )
    };
    if !enabled {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "MCP sunucusu kapalı" })),
        );
    }
    if !check_mcp_auth(&headers, &token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "geçersiz veya eksik MCP token" })),
        );
    }

    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "elab-mcp", "version": env!("CARGO_PKG_VERSION") }
        })),
        "notifications/initialized" | "ping" => Ok(json!({})),
        "tools/list" => Ok(list_tools_payload(screenshot_enabled, exec_enabled)),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match dispatch_http_tool(&st, &token, name, &args).await {
                Ok(v) => Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string()) }]
                })),
                Err(e) => Ok(json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": e }]
                })),
            }
        }
        _ => Err((-32601, format!("bilinmeyen metod: {method}"))),
    };

    let body = match result {
        Ok(res) => json!({ "jsonrpc": "2.0", "id": id, "result": res }),
        Err((code, msg)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } }),
    };
    (StatusCode::OK, Json(body))
}

/// Ensures `McpListenerHandle` matches the current `hub` MCP configuration.
pub async fn reconcile_mcp_listener(
    slot: &mut Option<McpListenerHandle>,
    shared: SharedHub,
) -> String {
    let (enabled, bind, port) = {
        let h = shared.hub.lock().await;
        (h.mcp_enabled, h.mcp_bind.clone(), h.mcp_port)
    };
    if !enabled {
        *slot = None;
        return "Kapalı".into();
    }
    let desired = match parse_mcp_addr(&bind, port) {
        Ok(a) => a,
        Err(e) => {
            *slot = None;
            return format!("Hata: {e}");
        }
    };
    if slot.as_ref().is_some_and(|h| h.bind_addr == desired && !h.task.is_finished()) {
        return format!("Dinleniyor: {desired}/mcp");
    }
    *slot = None;
    match start_mcp_listener(shared, &bind, port).await {
        Ok(handle) => {
            let msg = format!("Dinleniyor: {}/mcp", handle.bind_addr);
            *slot = Some(handle);
            msg
        }
        Err(e) => format!("Hata: {e}"),
    }
}

/// Convenience helper for `server-ui` to share an `Arc<tokio::sync::Mutex<Option<McpListenerHandle>>>`.
pub type SharedMcpListener = Arc<tokio::sync::Mutex<Option<McpListenerHandle>>>;
