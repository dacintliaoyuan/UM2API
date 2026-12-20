//! Control-token-gated gateway auth client used by the cloud 8002 console.
//!
//! Proxies explicit visible login (`POST /admin/auth/login`), login cancel
//! (`POST /admin/auth/cancel`), and read-only display-state auth observations
//! (`GET /admin/auth/status`) to the loopback share gateway without exposing
//! the control token in responses.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::operation_manager::ActionFailure;

pub const STATUS_TIMEOUT: Duration = Duration::from_secs(10);
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(10);
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(10);

const RECOVERY_STATES: [&str; 5] = ["idle", "waiting", "running", "exhausted", "stopped"];
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
struct AdminResponse {
    status: u16,
    body: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
enum AdminError {
    Unreachable,
    Protocol,
}

struct AdminClient {
    port: u16,
    control_token_file: Option<PathBuf>,
}

impl AdminClient {
    fn new(port: u16, control_token_file: Option<&Path>) -> Self {
        Self {
            port,
            control_token_file: control_token_file.map(Path::to_path_buf),
        }
    }

    fn control_token(&self) -> Result<String, ActionFailure> {
        read_control_token(self.control_token_file.as_deref())
    }

    fn get(&self, path: &str, token: &str, timeout: Duration) -> Result<AdminResponse, AdminError> {
        self.call("GET", path, Some(token), None, timeout)
    }

    fn post_json(
        &self,
        path: &str,
        token: &str,
        payload: &Value,
        timeout: Duration,
    ) -> Result<AdminResponse, AdminError> {
        self.call("POST", path, Some(token), Some(payload), timeout)
    }

    fn post(
        &self,
        path: &str,
        token: &str,
        timeout: Duration,
    ) -> Result<AdminResponse, AdminError> {
        self.call("POST", path, Some(token), None, timeout)
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<AdminResponse, AdminError> {
        let address = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut stream =
            TcpStream::connect_timeout(&address, timeout).map_err(|_| AdminError::Unreachable)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let body = body
            .map(|value| serde_json::to_vec(value).unwrap_or_default())
            .unwrap_or_default();
        let mut raw = Vec::with_capacity(256 + body.len());
        let _ = write!(
            raw,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n",
            self.port
        );
        if let Some(token) = token {
            raw.extend_from_slice(b"X-Admin-Control: ");
            raw.extend_from_slice(token.as_bytes());
            raw.extend_from_slice(b"\r\n");
        }
        if !body.is_empty() {
            raw.extend_from_slice(b"Content-Type: application/json\r\n");
        }
        let _ = write!(raw, "Content-Length: {}\r\n\r\n", body.len());
        raw.extend_from_slice(&body);
        stream
            .write_all(&raw)
            .map_err(|_| AdminError::Unreachable)?;
        stream.flush().map_err(|_| AdminError::Unreachable)?;
        read_admin_response(&mut stream)
    }

    fn read_status(&self, token: &str, timeout: Duration) -> Result<Value, ActionFailure> {
        let response = self
            .get("/admin/auth/status", token, timeout)
            .map_err(status_transport_error)?;
        match response.status {
            200 => {}
            401 | 403 => {
                return Err(ActionFailure::new(
                    "control_denied",
                    "管理控制头被拒绝（控制令牌不匹配）",
                ))
            }
            status => {
                return Err(ActionFailure::new(
                    "status_query_failed",
                    format!("查询失败：chat2api 返回 HTTP {status}，凭据状态未知（未知 ≠ 失效）"),
                ))
            }
        }
        normalize_status(&response.body, status_schema_error)
    }
}

fn normalize_status(
    body: &[u8],
    schema_error: fn() -> ActionFailure,
) -> Result<Value, ActionFailure> {
    let payload: Value = serde_json::from_slice(body).map_err(|_| schema_error())?;
    let object = payload.as_object().ok_or_else(schema_error)?;
    let state = object
        .get("state")
        .and_then(Value::as_str)
        .filter(|state| !state.is_empty())
        .ok_or_else(schema_error)?;
    Ok(json!({
        "state": state,
        "label": text_field(object.get("label")),
        "error": text_field(object.get("error")),
        "recovery": recovery_summary(object.get("recovery")),
        "login_window_deadline_epoch": number_field(object.get("login_window_deadline_epoch")),
        "login_window_s": number_field(object.get("login_window_s")),
        "primary": text_field(object.get("primary")),
        "login": login_summary(object.get("login")),
        "rejected_before_expiry_status": int_field(object.get("rejected_before_expiry_status")),
        "browser_catalog_valid": object.get("browser_catalog_valid").and_then(Value::as_bool).unwrap_or(false),
        "verification_reason": text_field(payload.pointer("/evidence/reason")),
        "verification": payload.get("latest_verification").and_then(|evidence| {
            let source = evidence.get("source")?.as_str()?;
            if !matches!(source, "auth_watch" | "login") {
                return None;
            }
            Some(json!({
                "source": source,
                "verdict": evidence.get("verdict")?.as_str()?,
                "checked_epoch": number_field(evidence.get("checked_epoch"))?,
                "upstream_status": int_field(evidence.get("upstream_status")),
            }))
        }),
        "openwebui_retry_pending": object.get("openwebui_retry_pending").and_then(Value::as_bool).unwrap_or(false),
        "last_failure_reason": text_field(payload.pointer("/recovery/last_failure_reason")),
        "next_watch_epoch": number_field(payload.pointer("/watch/next_round_due")),
    }))
}

/// End THIS login round through the gateway's control-token-gated
/// `POST /admin/auth/cancel`.
pub fn cancel_login(
    gateway_port: u16,
    control_token_file: Option<&Path>,
) -> Result<Value, ActionFailure> {
    let client = AdminClient::new(gateway_port, control_token_file);
    let token = client.control_token()?;
    let response = client
        .post("/admin/auth/cancel", &token, CANCEL_TIMEOUT)
        .map_err(cancel_transport_error)?;
    match response.status {
        200 | 202 => {}
        401 | 403 => {
            return Err(ActionFailure::new(
                "control_denied",
                "管理控制头被拒绝（控制令牌不匹配）",
            ))
        }
        status => {
            return Err(ActionFailure::new(
                "login_cancel_failed",
                format!("登录取消被拒：chat2api 返回 HTTP {status}；服务未停止，登录状态未知"),
            ))
        }
    }
    let payload: Value =
        serde_json::from_slice(&response.body).map_err(|_| cancel_schema_error())?;
    let object = payload.as_object().ok_or_else(cancel_schema_error)?;
    let cancelled = object
        .get("cancelled")
        .and_then(Value::as_bool)
        .ok_or_else(cancel_schema_error)?;
    let state = object
        .get("state")
        .and_then(Value::as_str)
        .filter(|state| !state.is_empty())
        .ok_or_else(cancel_schema_error)?;
    Ok(json!({
        "cancelled": cancelled,
        "state": state,
        "detail": text_field(object.get("detail")),
    }))
}

/// Start (or join) the gateway's explicit visible login round through the
/// control-token-gated `POST /admin/auth/login`.
pub fn start_login(
    gateway_port: u16,
    control_token_file: Option<&Path>,
) -> Result<Value, ActionFailure> {
    let client = AdminClient::new(gateway_port, control_token_file);
    let token = client.control_token()?;
    let response = client
        .post_json(
            "/admin/auth/login",
            &token,
            &json!({"visible": true}),
            LOGIN_TIMEOUT,
        )
        .map_err(start_transport_error)?;
    match response.status {
        200 | 202 => {}
        401 | 403 => {
            return Err(ActionFailure::new(
                "control_denied",
                "管理控制头被拒绝（控制令牌不匹配）",
            ))
        }
        status => {
            return Err(ActionFailure::new(
                "login_start_failed",
                format!("登录未开始：chat2api 返回 HTTP {status}；登录状态未知"),
            ))
        }
    }
    let mut status = normalize_status(&response.body, start_schema_error)?;
    let started = status.get("state").and_then(Value::as_str) == Some("logging_in");
    if let Some(object) = status.as_object_mut() {
        object.insert("started".to_string(), json!(started));
    }
    Ok(status)
}

/// One read-only `/admin/auth/status` observation for the display-state face.
pub fn auth_observation(gateway_port: u16, control_token_file: Option<&Path>) -> Value {
    let client = AdminClient::new(gateway_port, control_token_file);
    match client
        .control_token()
        .and_then(|token| client.read_status(&token, STATUS_TIMEOUT))
    {
        Ok(status) => json!({
            "state": status.get("state").cloned().unwrap_or(Value::Null),
            "label": status.get("label").cloned().unwrap_or(Value::Null),
            "error": status.get("error").cloned().unwrap_or(Value::Null),
            "primary": status.get("primary").cloned().unwrap_or(Value::Null),
            "observed_at": epoch_seconds(),
            "login_window_deadline_epoch": status
                .get("login_window_deadline_epoch")
                .cloned()
                .unwrap_or(Value::Null),
            "read_error": Value::Null,
        }),
        Err(failure) => json!({
            "state": Value::Null,
            "label": Value::Null,
            "error": Value::Null,
            "primary": Value::Null,
            "observed_at": Value::Null,
            "login_window_deadline_epoch": Value::Null,
            "read_error": {
                "code": failure.code,
                "message": failure.message,
            },
        }),
    }
}

fn status_transport_error(error: AdminError) -> ActionFailure {
    match error {
        AdminError::Unreachable => ActionFailure::new(
            "status_unreachable",
            "查询失败：chat2api 服务不可达，凭据状态未知（未知 ≠ 失效）",
        ),
        AdminError::Protocol => status_schema_error(),
    }
}

fn start_transport_error(error: AdminError) -> ActionFailure {
    match error {
        AdminError::Unreachable => ActionFailure::new(
            "login_start_unreachable",
            "登录未开始：chat2api 服务不可达；登录状态未知",
        ),
        AdminError::Protocol => start_schema_error(),
    }
}

fn start_schema_error() -> ActionFailure {
    ActionFailure::new(
        "login_start_schema",
        "登录启动响应不符合契约；请刷新登录状态核对",
    )
}

fn cancel_transport_error(error: AdminError) -> ActionFailure {
    match error {
        AdminError::Unreachable => ActionFailure::new(
            "login_cancel_unreachable",
            "登录取消失败：chat2api 服务不可达；服务未停止，登录状态未知",
        ),
        AdminError::Protocol => cancel_schema_error(),
    }
}

fn cancel_schema_error() -> ActionFailure {
    ActionFailure::new(
        "login_cancel_schema",
        "登录取消响应不符合契约；请刷新登录状态核对",
    )
}

fn read_admin_response(stream: &mut TcpStream) -> Result<AdminResponse, AdminError> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let prev_len = buffer.len();
        let read = stream
            .read(&mut chunk)
            .map_err(|_| AdminError::Unreachable)?;
        if read == 0 {
            return Err(AdminError::Unreachable);
        }
        buffer.extend_from_slice(&chunk[..read]);
        let start = prev_len.saturating_sub(3);
        if let Some(rel) = find_bytes(&buffer[start..], b"\r\n\r\n") {
            break start + rel;
        }
        if buffer.len() > MAX_RESPONSE_BYTES {
            return Err(AdminError::Protocol);
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(AdminError::Protocol)?;
    let mut parts = status_line.split_whitespace();
    let _version = parts.next().ok_or(AdminError::Protocol)?;
    let status = parts
        .next()
        .ok_or(AdminError::Protocol)?
        .parse::<u16>()
        .map_err(|_| AdminError::Protocol)?;
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err(AdminError::Protocol);
        };
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| AdminError::Protocol)?,
            );
        }
        if name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let mut body = buffer[header_end + 4..].to_vec();
    if let Some(length) = content_length {
        while body.len() < length {
            let read = stream
                .read(&mut chunk)
                .map_err(|_| AdminError::Unreachable)?;
            if read == 0 {
                return Err(AdminError::Protocol);
            }
            body.extend_from_slice(&chunk[..read]);
        }
        body.truncate(length);
    } else if chunked {
        body = read_chunked_body(stream, body)?;
    } else {
        loop {
            let read = stream
                .read(&mut chunk)
                .map_err(|_| AdminError::Unreachable)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
            if body.len() > MAX_RESPONSE_BYTES {
                return Err(AdminError::Protocol);
            }
        }
    }
    Ok(AdminResponse { status, body })
}

fn read_chunked_body(stream: &mut TcpStream, mut raw: Vec<u8>) -> Result<Vec<u8>, AdminError> {
    let mut body = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let line_end = loop {
            if let Some(index) = find_bytes(&raw, b"\r\n") {
                break index;
            }
            let read = stream
                .read(&mut chunk)
                .map_err(|_| AdminError::Unreachable)?;
            if read == 0 {
                return Err(AdminError::Protocol);
            }
            raw.extend_from_slice(&chunk[..read]);
            if raw.len() > MAX_RESPONSE_BYTES {
                return Err(AdminError::Protocol);
            }
        };
        let line = String::from_utf8_lossy(&raw[..line_end]).into_owned();
        raw.drain(..line_end + 2);
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| AdminError::Protocol)?;
        if size == 0 {
            return Ok(body);
        }
        while raw.len() < size + 2 {
            let read = stream
                .read(&mut chunk)
                .map_err(|_| AdminError::Unreachable)?;
            if read == 0 {
                return Err(AdminError::Protocol);
            }
            raw.extend_from_slice(&chunk[..read]);
        }
        body.extend_from_slice(&raw[..size]);
        raw.drain(..size + 2);
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(AdminError::Protocol);
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_control_token(path: Option<&Path>) -> Result<String, ActionFailure> {
    let Some(path) = path else {
        return Err(ActionFailure::new(
            "control_token_absent",
            "管理控制令牌文件缺席，无法查询 UM 认证状态",
        ));
    };
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ActionFailure::new(
                "control_token_absent",
                "管理控制令牌文件缺席，无法查询 UM 认证状态",
            ));
        }
        Err(error) => {
            return Err(ActionFailure::new(
                "control_token_unreadable",
                format!(
                    "管理控制令牌文件不可读（{:?}）；状态未知，UM 认证状态查询拒绝执行",
                    error.kind()
                ),
            ));
        }
    };
    let text = match String::from_utf8(raw) {
        Ok(text) => text,
        Err(_) => {
            return Err(ActionFailure::new(
                "control_token_unreadable",
                "管理控制令牌文件不可读（Utf8Error）；状态未知，UM 认证状态查询拒绝执行",
            ));
        }
    };
    let value = text.trim();
    if value.is_empty() {
        return Err(ActionFailure::new(
            "control_token_empty",
            "管理控制令牌文件为空，无法查询 UM 认证状态",
        ));
    }
    if value.contains(['\r', '\n']) {
        return Err(ActionFailure::new(
            "control_token_unreadable",
            "管理控制令牌文件不可读（含换行）；状态未知，UM 认证状态查询拒绝执行",
        ));
    }
    Ok(value.to_string())
}

fn text_field(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn number_field(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    if value.is_boolean() {
        return None;
    }
    let number = value.as_f64()?;
    number.is_finite().then_some(number)
}

fn int_field(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if value.is_boolean() {
        return None;
    }
    value.as_i64()
}

fn recovery_summary(value: Option<&Value>) -> Option<Value> {
    let object = value?.as_object()?;
    let state = object.get("state")?.as_str()?;
    if !RECOVERY_STATES.contains(&state) {
        return None;
    }
    let round = int_field(object.get("round"))?;
    let session_starts = int_field(object.get("session_starts"))?;
    let max_sessions = int_field(object.get("max_sessions"))?;
    Some(json!({
        "state": state,
        "round": round,
        "session_starts": session_starts,
        "max_sessions": max_sessions,
        "next_attempt_epoch": number_field(object.get("next_attempt_epoch")),
        "pause_reason": text_field(object.get("pause_reason")),
        "primary": text_field(object.get("primary")),
    }))
}

fn login_summary(value: Option<&Value>) -> Option<Value> {
    let object = value?.as_object()?;
    let phase = text_field(object.get("phase"));
    let origin = text_field(object.get("origin"));
    let manual_reason = text_field(object.get("manual_reason"));
    if phase.is_none() && origin.is_none() && manual_reason.is_none() {
        return None;
    }
    Some(json!({
        "phase": phase,
        "origin": origin,
        "manual_reason": manual_reason,
    }))
}

fn status_schema_error() -> ActionFailure {
    ActionFailure::new("status_schema", "auth status 响应形状与预期不符")
}

fn epoch_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}
