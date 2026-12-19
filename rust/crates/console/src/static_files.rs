//! The local console page host (`usagesrv.py` root and static fallthrough).
//!
//! The local role hosts the repository's own `web/dist` build output. This module
//! owns the root entry page, the build-identity gate and the dist static
//! fallthrough; the cloud role keeps its existing unknown-path answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::{json, Value};

use um_gateway::http::Response;

use crate::config::Role;
use crate::error::ConsoleError;

pub const INDEX_FILE_NAME: &str = "index.html";
pub const BUILD_IDENTITY_FILE_NAME: &str = "candidate-build.json";
const IDENTITY_LABEL: &str = "web/dist/candidate-build.json";

/// `usagesrv.py::_console_build_identity_error`: `None` means the hosted tree
/// names this process's role, is a production build and carries a source
/// identity. The file is read on every request so a rebuild is seen without a
/// restart.
pub fn build_identity_error(dist_dir: &Path, role: Role, port: u16) -> Option<String> {
    let expected = role.as_str();
    let raw = match std::fs::read(dist_dir.join(BUILD_IDENTITY_FILE_NAME)) {
        Ok(raw) => raw,
        Err(_) => {
            return Some(format!(
                "{IDENTITY_LABEL} 缺失：无法确认托管页面属于 {expected} 角色"
            ));
        }
    };
    let identity: Value = match serde_json::from_slice(&raw) {
        Ok(identity) => identity,
        Err(_) => {
            return Some(format!(
                "{IDENTITY_LABEL} 不是有效 JSON：无法确认托管页面属于 {expected} 角色"
            ));
        }
    };
    let Some(object) = identity.as_object() else {
        return Some(format!(
            "{IDENTITY_LABEL} 不是构建身份对象：无法确认托管页面属于 {expected} 角色"
        ));
    };
    let role_value = object.get("role");
    let identity_role = match role_value.and_then(Value::as_str) {
        Some("local") => Some("local"),
        Some("cloud") => Some("cloud"),
        _ => None,
    };
    let Some(identity_role) = identity_role else {
        return Some(format!(
            "{IDENTITY_LABEL} 的 role 无效（实际={}）：无法确认托管页面属于 {expected} 角色",
            python_repr(role_value)
        ));
    };
    if identity_role != expected {
        return Some(format!(
            "托管页面是 {identity_role} 角色的构建，本进程是 {expected} 角色：拒绝把 {identity_role} 控制台页面托管到 {port} 端口",
        ));
    }
    let line = object.get("line");
    if line.and_then(Value::as_str) != Some("production") {
        return Some(format!(
            "{IDENTITY_LABEL} 的 line={}：候选/非生产构建不能托管到 {port} 端口",
            python_repr(line)
        ));
    }
    let source_hash = object.get("sourceHash");
    let valid_source_hash = source_hash
        .and_then(Value::as_str)
        .map(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .unwrap_or(false);
    if !valid_source_hash {
        return Some(format!(
            "{IDENTITY_LABEL} 缺少有效的 sourceHash（实际={}）：无法确认托管页面来自生产构建",
            python_repr(source_hash)
        ));
    }
    None
}

/// Python's `%r` for the JSON values this identity file can carry.
fn python_repr(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_string(),
        Some(Value::String(text)) => {
            format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
        }
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::Bool(false)) => "False".to_string(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Array(_)) => "[...]".to_string(),
        Some(Value::Object(_)) => "{...}".to_string(),
    }
}

/// `usagesrv.py::do_GET` root branch: verify the build identity, then serve
/// `web/dist/index.html` with `text/html; charset=utf-8` and
/// `Cache-Control: no-store`.
pub fn serve_index(dist_dir: &Path, role: Role, port: u16) -> Response {
    if let Some(reason) = build_identity_error(dist_dir, role, port) {
        return ConsoleError::new(500, json!({"error": reason})).response();
    }
    match std::fs::read(dist_dir.join(INDEX_FILE_NAME)) {
        Ok(body) => Response::new(200, body)
            .with_header("Content-Type", "text/html; charset=utf-8")
            .with_header("Cache-Control", "no-store"),
        Err(_) => ConsoleError::new(
            500,
            json!({"error": "web/dist/index.html 缺失（控制台前端构建产物未就绪）"}),
        )
        .response(),
    }
}

const STATIC_CACHE_MIN_BYTES: u64 = 4096;
const STATIC_CACHE_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const STATIC_CACHE_MAX_TOTAL_BYTES: usize = 32 * 1024 * 1024;

struct StaticCacheEntry {
    len: u64,
    modified: Option<SystemTime>,
    bytes: Vec<u8>,
}

struct StaticAssetCache {
    entries: HashMap<PathBuf, StaticCacheEntry>,
    total_bytes: usize,
}

fn read_static_cached(target: &Path) -> std::io::Result<Vec<u8>> {
    let meta = std::fs::metadata(target)?;
    let len = meta.len();
    if !(STATIC_CACHE_MIN_BYTES..=STATIC_CACHE_MAX_FILE_BYTES).contains(&len) {
        return std::fs::read(target);
    }
    let modified = meta.modified().ok();
    static CACHE: OnceLock<Mutex<StaticAssetCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        Mutex::new(StaticAssetCache {
            entries: HashMap::new(),
            total_bytes: 0,
        })
    });
    if let Ok(guard) = cache.lock() {
        if let Some(entry) = guard.entries.get(target) {
            if entry.len == len && entry.modified == modified {
                return Ok(entry.bytes.clone());
            }
        }
    }
    let bytes = std::fs::read(target)?;
    if let Ok(mut guard) = cache.lock() {
        if let Some(old) = guard.entries.remove(target) {
            guard.total_bytes = guard.total_bytes.saturating_sub(old.bytes.len());
        }
        if bytes.len() <= STATIC_CACHE_MAX_TOTAL_BYTES {
            if guard.total_bytes + bytes.len() > STATIC_CACHE_MAX_TOTAL_BYTES {
                guard.entries.clear();
                guard.total_bytes = 0;
            }
            guard.total_bytes += bytes.len();
            guard.entries.insert(
                target.to_path_buf(),
                StaticCacheEntry {
                    len,
                    modified,
                    bytes: bytes.clone(),
                },
            );
        }
    }
    Ok(bytes)
}

/// `usagesrv.py::_serve_console_static`: serve one regular file under the dist
/// root with the Python MIME map and `Cache-Control: no-store`.
pub fn serve_static(dist_dir: &Path, path: &str) -> Response {
    let name = path.trim_matches('/');
    if name.is_empty() {
        return ConsoleError::unknown_path().response();
    }
    let Ok(root) = std::fs::canonicalize(dist_dir) else {
        return ConsoleError::unknown_path().response();
    };
    let Ok(target) = std::fs::canonicalize(root.join(name)) else {
        return ConsoleError::unknown_path().response();
    };
    if !target.starts_with(&root) || !target.is_file() {
        return ConsoleError::unknown_path().response();
    }
    match read_static_cached(&target) {
        Ok(body) => Response::new(200, body)
            .with_header("Content-Type", static_content_type(&target))
            .with_header("Cache-Control", "no-store"),
        Err(_) => ConsoleError::unknown_path().response(),
    }
}

/// `usagesrv.py::CONSOLE_STATIC_TYPES`, keyed by the lowercased extension.
fn static_content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("glb") => "model/gltf-binary",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("txt") => "text/plain; charset=utf-8",
        Some("md") => "text/markdown; charset=utf-8",
        _ => "application/octet-stream",
    }
}
