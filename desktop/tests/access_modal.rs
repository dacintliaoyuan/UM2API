//! Tests for the local loopback connectivity probe (#174, Q7 inline probe).
//!
//! The pure status/state mappers are asserted directly; the window tests mount
//! the overview page on a real GPUI window and inject a fake
//! [`ConnectivityProbe`] so the success, authentication, transport-failure,
//! dismiss, and switched-port branches never touch a live gateway.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use um_desktop::account::{AuthAdmin, AuthStatus, LoadOutcome, VerifyReport};
use um_desktop::app::components::access_modal::{
    report_for_status, ConnectivityProbe, HttpConnectivityProbe, LocalProbeState, ProbeReport,
};
use um_desktop::app::pages::overview::{OverviewPage, OverviewSources};
use um_desktop::app::services::Services;
use um_desktop::config::DesktopConfig;
use um_desktop::gateway::{ControlToken, GatewayState, GatewayStatus, InstancePaths};
use um_desktop::overview::{Probe, Tone};
use um_desktop::recent_issues::LoginRoundsReader;

const BASE_7999: &str = "http://127.0.0.1:7999";
const BASE_8001: &str = "http://127.0.0.1:8001";

#[test]
fn probe_status_maps_success_authentication_and_other_failures() {
    let success = report_for_status(200, 12);
    assert!(success.ok);
    assert_eq!(success.status, Some(200));
    assert_eq!(success.elapsed_ms, 12);

    let authentication = report_for_status(401, 4);
    assert!(!authentication.ok);
    assert_eq!(authentication.status, Some(401));
    assert!(authentication.detail.contains("认证未就绪"));

    let other = report_for_status(500, 7);
    assert!(!other.ok);
    assert_eq!(other.status, Some(500));
    assert!(other.detail.contains("HTTP 500"));
}

#[test]
fn local_probe_state_formats_every_branch() {
    assert!(LocalProbeState::Idle.is_idle());
    assert_eq!(LocalProbeState::Idle.tone(), Tone::Neutral);

    assert!(LocalProbeState::Running.is_running());
    assert!(LocalProbeState::Running.text().contains("正在检测"));
    assert_eq!(LocalProbeState::Running.tone(), Tone::Neutral);

    let ok = LocalProbeState::Done(report_for_status(200, 12));
    assert!(
        ok.text().contains("连接成功")
            && ok.text().contains("HTTP 200")
            && ok.text().contains("12 ms")
    );
    assert_eq!(ok.tone(), Tone::Good);

    let auth = LocalProbeState::Done(report_for_status(401, 4));
    assert!(
        auth.text().contains("连接失败")
            && auth.text().contains("认证未就绪")
            && auth.text().contains("HTTP 401")
    );
    assert_eq!(auth.tone(), Tone::Bad);

    let err = LocalProbeState::Failed("本机网关未运行（连接被拒绝）".to_string());
    assert!(err.text().contains("本机网关未运行"));
    assert_eq!(err.tone(), Tone::Bad);
}

struct FakeProbe {
    result: Mutex<Result<ProbeReport, String>>,
    calls: AtomicUsize,
    urls: Mutex<Vec<String>>,
}

impl FakeProbe {
    fn new(result: Result<ProbeReport, String>) -> Self {
        Self {
            result: Mutex::new(result),
            calls: AtomicUsize::new(0),
            urls: Mutex::new(Vec::new()),
        }
    }

    fn set(&self, result: Result<ProbeReport, String>) {
        *self
            .result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = result;
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last_url(&self) -> Option<String> {
        self.urls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .cloned()
    }
}

impl ConnectivityProbe for FakeProbe {
    fn check(&self, base_url: &str) -> Result<ProbeReport, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.urls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(base_url.to_string());
        self.result
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

struct FakeHealth(Value);

impl Probe for FakeHealth {
    fn get_json(&self, _url: &str) -> Result<Value, String> {
        Ok(self.0.clone())
    }
}

struct FakeAuth;

impl AuthAdmin for FakeAuth {
    fn read_status(&self, _base_url: &str, _token: &ControlToken) -> Result<AuthStatus, String> {
        Err("fixture: 认证状态不参与本测试".to_string())
    }

    fn verify(&self, _base_url: &str, _token: &ControlToken) -> Result<VerifyReport, String> {
        Err("fixture: 核验不参与本测试".to_string())
    }

    fn start_visible_login(
        &self,
        _base_url: &str,
        _token: &ControlToken,
    ) -> Result<AuthStatus, String> {
        Err("fixture: 登录不参与本测试".to_string())
    }
}

struct FakeLoginRounds;

impl LoginRoundsReader for FakeLoginRounds {
    fn read_rounds(&self, _base_url: &str, _token: &str) -> Result<Value, String> {
        Ok(json!({"status": "ok", "rounds": []}))
    }
}

fn overview_sources() -> OverviewSources {
    OverviewSources {
        probe: Arc::new(FakeHealth(json!({
            "status": "ok",
            "models": 0,
            "authentication": {"state": "ready"},
            "upstream": {"name": "UM"},
            "upstream_reachability": {"state": "ok", "upstream_status": 200},
            "recovery": {"state": "idle"},
            "watch": {"state": "idle"},
        }))),
        auth: Arc::new(FakeAuth),
        login_rounds: Arc::new(FakeLoginRounds),
    }
}

fn services(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(Services::new(
        paths,
        None,
        DesktopConfig::default(),
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

fn find(window: &mut VisualTestContext, id: &str) -> gpui_kit::test::ElementSnapshot {
    let id = id.to_string();
    window.update(move |window, _| window.find(id))
}

fn visible(window: &mut VisualTestContext, id: &str) -> bool {
    let id = id.to_string();
    window.update(move |window, _| {
        window
            .find_all(id)
            .iter()
            .any(gpui_kit::test::ElementSnapshot::visible)
    })
}

fn label(window: &mut VisualTestContext, id: &str) -> Option<String> {
    find(window, id).label().map(str::to_string)
}

fn click(window: &mut VisualTestContext, id: &str) {
    let id = id.to_string();
    window.update(move |window, cx| window.click(id, cx));
}

fn frame(window: &mut VisualTestContext) {
    window.update(|window, cx| window.render_frame(cx));
}

fn open_overview(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    probe: Arc<dyn ConnectivityProbe>,
) -> (VisualTestContext, Entity<OverviewPage>) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let sources = overview_sources();
    let mut page = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let entity = cx.new(|cx| {
            OverviewPage::new_with_sources(cx, services.clone(), sources.clone())
                .with_connectivity(probe.clone())
        });
        page = Some(entity.clone());
        Root::new(entity, window, cx)
    };
    let window = cx.open_window(size(px(1200.), px(900.)), build);
    let handle: AnyWindowHandle = window.into();
    let mut window = VisualTestContext::from_window(handle, cx);
    frame(&mut window);
    frame(&mut window);
    (window, page.expect("the window ran its page builder"))
}

fn success_report() -> ProbeReport {
    ProbeReport {
        ok: true,
        status: Some(200),
        elapsed_ms: 12,
        detail: "连接成功（HTTP 200）".to_string(),
    }
}

#[gpui_kit::test]
fn the_overview_header_runs_inline_connectivity_probe_and_reports_every_outcome(
    cx: &mut TestAppContext,
) {
    let dir = TempDir::new("overview-inline-probe");
    let services = services(&dir);
    let probe = Arc::new(FakeProbe::new(Ok(success_report())));
    let (mut window, _page) = open_overview(cx, services.clone(), probe.clone());

    assert!(!visible(&mut window, "overview-connectivity-banner"));
    assert!(window.update(|w, _| w.try_find("overview-address-v1").is_none()));
    assert!(window.update(|w, _| w.try_find("overview-access-config").is_none()));

    click(&mut window, "overview-connectivity-probe-button");
    window.cx.run_until_parked();
    frame(&mut window);
    assert!(visible(&mut window, "overview-connectivity-banner"));
    let status = label(&mut window, "overview-connectivity-status").unwrap_or_default();
    assert!(status.contains("连接成功"), "{status}");
    assert!(status.contains("HTTP 200"), "{status}");
    assert!(status.contains("12 ms"), "{status}");
    assert_eq!(probe.calls(), 1);
    assert_eq!(probe.last_url().as_deref(), Some(BASE_7999));

    click(&mut window, "overview-connectivity-close");
    frame(&mut window);
    assert!(!visible(&mut window, "overview-connectivity-banner"));

    probe.set(Ok(report_for_status(401, 4)));
    click(&mut window, "overview-connectivity-probe-button");
    window.cx.run_until_parked();
    frame(&mut window);
    let status = label(&mut window, "overview-connectivity-status").unwrap_or_default();
    assert!(status.contains("认证未就绪"), "{status}");
    assert!(status.contains("HTTP 401"), "{status}");

    probe.set(Err("本机网关未运行（连接被拒绝）".to_string()));
    services.set_port(8001);
    click(&mut window, "overview-connectivity-probe-button");
    window.cx.run_until_parked();
    frame(&mut window);
    let status = label(&mut window, "overview-connectivity-status").unwrap_or_default();
    assert!(status.contains("本机网关未运行"), "{status}");
    assert_eq!(probe.calls(), 3);
    assert_eq!(probe.last_url().as_deref(), Some(BASE_8001));
}

#[test]
fn the_production_probe_uses_a_three_second_timeout() {
    assert_eq!(
        HttpConnectivityProbe::new().timeout(),
        Duration::from_secs(3)
    );
}

#[test]
fn the_production_probe_reports_a_closed_port_as_not_running() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
    let port = listener
        .local_addr()
        .expect("read the loopback port")
        .port();
    drop(listener);

    let probe = HttpConnectivityProbe::with_timeout(Duration::from_secs(1));
    let error = probe
        .check(&format!("http://127.0.0.1:{port}"))
        .expect_err("a closed loopback port must fail");
    assert!(error.contains("本机网关未运行"), "{error}");
}
