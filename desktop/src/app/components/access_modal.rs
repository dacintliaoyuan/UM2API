//! Controlled loopback connectivity probe used by the overview header bar and
//! the settings gateway row.
//!
//! The probe only calls `GET <base>/v1/models`; it never reads or writes any
//! external client's configuration file.

use std::time::{Duration, Instant};

/// One local connectivity probe result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub ok: bool,
    pub status: Option<u16>,
    pub elapsed_ms: u128,
    pub detail: String,
}

/// The loopback probe seam; the window tests inject a fake.
pub trait ConnectivityProbe: Send + Sync {
    fn check(&self, base_url: &str) -> Result<ProbeReport, String>;
}

/// The production probe: one short `GET <base>/v1/models`.
pub struct HttpConnectivityProbe {
    agent: ureq::Agent,
    timeout: Duration,
}

impl HttpConnectivityProbe {
    pub fn new() -> Self {
        Self::with_timeout(Duration::from_secs(3))
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            agent: crate::local_http::agent(timeout),
            timeout,
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

impl Default for HttpConnectivityProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectivityProbe for HttpConnectivityProbe {
    fn check(&self, base_url: &str) -> Result<ProbeReport, String> {
        let url = format!("{}/v1/models", base_url.trim_end_matches('/'));
        let started = Instant::now();
        match self.agent.get(&url).call() {
            Ok(response) => Ok(report_for_status(
                response.status(),
                started.elapsed().as_millis(),
            )),
            Err(ureq::Error::Status(status, _)) => {
                Ok(report_for_status(status, started.elapsed().as_millis()))
            }
            Err(ureq::Error::Transport(error)) => Err(transport_failure(&error)),
        }
    }
}

/// Maps one HTTP status to the visible probe result.
pub fn report_for_status(status: u16, elapsed_ms: u128) -> ProbeReport {
    if (200..300).contains(&status) {
        ProbeReport {
            ok: true,
            status: Some(status),
            elapsed_ms,
            detail: format!("连接成功（HTTP {status}）"),
        }
    } else if (300..400).contains(&status) {
        ProbeReport {
            ok: false,
            status: Some(status),
            elapsed_ms,
            detail: crate::local_http::redirect_error(status),
        }
    } else if status == 401 || status == 403 {
        ProbeReport {
            ok: false,
            status: Some(status),
            elapsed_ms,
            detail: "认证未就绪（网关要求调用密钥）".to_string(),
        }
    } else {
        ProbeReport {
            ok: false,
            status: Some(status),
            elapsed_ms,
            detail: format!("网关返回 HTTP {status}"),
        }
    }
}

fn transport_failure(error: &ureq::Transport) -> String {
    match error.kind() {
        ureq::ErrorKind::ConnectionFailed => "本机网关未运行（连接被拒绝）".to_string(),
        ureq::ErrorKind::Io => "连接本机网关超时或中断".to_string(),
        _ => format!("无法连接本机网关：{error}"),
    }
}

/// Shared inline state for the local connectivity self-check used by the
/// overview header bar and the settings gateway row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LocalProbeState {
    #[default]
    Idle,
    Running,
    Done(ProbeReport),
    Failed(String),
}

impl LocalProbeState {
    pub fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn text(&self) -> String {
        match self {
            Self::Idle => "尚未测试".to_string(),
            Self::Running => "正在检测本机网关连通性…".to_string(),
            Self::Done(report) if report.ok => {
                let status = report
                    .status
                    .map(|status| format!("HTTP {status}"))
                    .unwrap_or_else(|| "无状态码".to_string());
                format!(
                    "连接成功 · {status} · {}",
                    crate::usage::format_ms_i64(report.elapsed_ms as i64)
                )
            }
            Self::Done(report) => {
                let status = report
                    .status
                    .map(|status| format!("HTTP {status}"))
                    .unwrap_or_else(|| "无状态码".to_string());
                let elapsed = crate::usage::format_ms_i64(report.elapsed_ms as i64);
                if report.detail.is_empty() {
                    format!("连接失败 · {status} · {elapsed}，请确认网关已运行且账号已登录后重试")
                } else {
                    format!(
                        "连接失败 · {} · {status} · {elapsed}，请确认网关与登录状态后重试",
                        report.detail
                    )
                }
            }
            Self::Failed(reason) => format!("连接失败：{reason}，请检查本机网关状态后重试"),
        }
    }

    pub fn tone(&self) -> crate::overview::Tone {
        match self {
            Self::Done(report) if report.ok => crate::overview::Tone::Good,
            Self::Done(_) | Self::Failed(_) => crate::overview::Tone::Bad,
            Self::Idle | Self::Running => crate::overview::Tone::Neutral,
        }
    }
}
