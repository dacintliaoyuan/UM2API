//! Window-level tests for the model catalog page (#173).
//!
//! The page is exercised through the visible GPUI elements: the catalog refresh,
//! the per-row model-id copy, the model selection and the collapsible history.

mod common;

#[path = "common/desktop_identity.rs"]
mod desktop_identity;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TempDir;
use gpui_kit::base::Root;
use gpui_kit::test::{ElementSnapshot, TestWindowExt as _};
use gpui_kit::{
    px, size, AnyWindowHandle, AppContext, Context, Entity, TestAppContext, VisualTestContext,
    Window,
};
use serde_json::{json, Value};

use um_desktop::account::LoadOutcome;
use um_desktop::app::pages::models::{ModelSources, ModelsPage};
use um_desktop::app::services::Services;
use um_desktop::config::DesktopConfig;
use um_desktop::gateway::{ControlToken, GatewayState, GatewayStatus, InstancePaths, Ownership};
use um_desktop::models::CatalogReader;

fn catalog_payload() -> Value {
    json!({
        "models": [
            {
                "id": "fixture-model-a",
                "name": "Fixture A",
                "context": 128000,
                "efforts": ["low", "high"],
                "default_effort": "high",
                "last_test": null,
            },
            {
                "id": "fixture-model-b",
                "name": "Fixture B",
                "context": 64000,
                "efforts": [],
                "default_effort": null,
                "last_test": null,
            },
        ],
    })
}

struct FakeCatalog {
    payload: Mutex<Result<Value, String>>,
}

impl FakeCatalog {
    fn new(payload: Value) -> Self {
        Self {
            payload: Mutex::new(Ok(payload)),
        }
    }
}

impl CatalogReader for FakeCatalog {
    fn read_catalog(
        &self,
        _base_url: &str,
        _token: &ControlToken,
        _fresh: bool,
    ) -> Result<Value, String> {
        self.payload
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

fn find(window: &mut VisualTestContext, id: &str) -> ElementSnapshot {
    let id = id.to_string();
    window.update(move |window, _| window.find(id))
}

fn try_find(window: &mut VisualTestContext, id: &str) -> Option<ElementSnapshot> {
    let id = id.to_string();
    window.update(move |window, _| window.try_find(id))
}

fn click(window: &mut VisualTestContext, id: &str) {
    let id = id.to_string();
    window.update(move |window, cx| window.click(id, cx));
}

fn services(dir: &TempDir) -> Arc<Services> {
    let paths = InstancePaths::under(dir.path());
    paths.ensure_dirs().expect("instance dirs");
    std::fs::write(&paths.control_token, format!("{}\n", "ab".repeat(32))).expect("control token");
    let status = GatewayStatus {
        state: GatewayState::Running {
            ownership: Ownership::Managed,
        },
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

fn open_page(
    cx: &mut TestAppContext,
    services: Arc<Services>,
    sources: ModelSources,
) -> (VisualTestContext, Entity<ModelsPage>, AnyWindowHandle) {
    let mut content = None;
    let build = |window: &mut Window, cx: &mut Context<Root>| {
        let page = cx.new(|_| ModelsPage::with_clock(services.clone(), sources, || 1797062400000));
        content = Some(page.clone());
        Root::new(page, window, cx)
    };
    let window = cx.open_window(size(px(1060.), px(900.)), build);
    let handle = window.into();
    let page = content.expect("the window ran its builder");
    cx.update(|cx| page.update(cx, |page, cx| page.start(cx)));
    let mut window = VisualTestContext::from_window(handle, cx);
    window.update(|window, cx| window.render_frame(cx));
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));
    (window, page, handle)
}

#[gpui_kit::test]
fn manual_refresh_shows_a_busy_action_then_the_failure_and_keeps_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-manual-refresh");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let (mut window, _, _) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: catalog.clone(),
        },
    );
    *catalog.payload.lock().unwrap() = Err("目录服务不可用".into());
    window.update(|w, cx| {
        w.click("models-refresh", cx);
        w.render_frame(cx);
        assert_eq!(w.find("models-refresh").label(), Some("正在刷新模型目录"));
    });
    render(&mut window);
    assert_eq!(
        find(&mut window, "models-refresh").label(),
        Some("刷新模型目录")
    );
    assert!(find(&mut window, "models-catalog-warning")
        .label()
        .unwrap()
        .contains("目录服务不可用"));
    assert!(find(&mut window, "model-row-fixture-model-a").visible());
    *catalog.payload.lock().unwrap() = Ok(catalog_payload());
    window.update(|w, cx| {
        cx.set_reduce_motion(true);
        let icon_width = w.find("models-refresh").bounds().size.width;
        w.click("models-refresh", cx);
        w.render_frame(cx);
        let pending = w.find("models-refresh");
        assert_eq!(pending.label(), Some("正在刷新模型目录"));
        assert_eq!(pending.disabled(), Some(true));
        assert!(
            pending.bounds().size.width > icon_width,
            "静态进度要留出文字空间"
        );
    });
    render(&mut window);
    assert_ne!(find(&mut window, "models-refresh").disabled(), Some(true));
    assert!(try_find(&mut window, "models-catalog-warning").is_none());
}

#[gpui_kit::test]
fn catalog_uses_the_remaining_height_and_reflows_with_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let dir = TempDir::new("catalog-available-height");
    let mut catalog = catalog_payload();
    let items = catalog["models"].as_array_mut().unwrap();
    for suffix in ['c', 'd', 'e', 'f', 'g', 'h'] {
        let mut item = items[0].clone();
        item["id"] = json!(format!("fixture-model-{suffix}"));
        item["name"] = json!(format!("Fixture {suffix}"));
        items.push(item);
    }
    // 历史区只喂测速样本：先落一条测速记录，展开历史时才有一行可重排。
    let service = services(&dir);
    std::fs::write(
        service.paths.instance_dir.join("model-speed.jsonl"),
        format!(
            "{}\n",
            json!({
                "model": "fixture-model-a",
                "standard": false,
                "report": null,
                "time": "2026-12-10 18:00:00",
                "request_id": null,
                "first_ms": 120.0,
                "total_ms": 480.0,
                "output": 17,
                "result": "成功",
            })
        ),
    )
    .expect("speed history");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog)),
    };
    let (mut window, _, handle) = open_page(cx, service, sources);
    let remaining_height = |win: &mut VisualTestContext| {
        win.update(|w, _| {
            let area = w.find("page-models-scroll").bounds();
            let table = w.find("models-table").bounds();
            assert_eq!(
                w.find("models-catalog-status").bounds().bottom(),
                table.bottom(),
                "列放得下时不用留滚动条间隙"
            );
            let gap = area.bottom() - table.bottom();
            assert!(
                gap >= px(0.) && gap <= px(24.),
                "表体需填满可用高度，底部空隙 {gap:?}"
            );
            table.size.height
        })
    };
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(860.)));
    render(&mut window);
    let tall = remaining_height(&mut window);
    assert!(tall > px(400.));
    window.update(|w, _| {
        let table = w.find("models-table").bounds();
        let last = w.find("model-row-fixture-model-h");
        assert!(last.visible() && last.bounds().bottom() <= table.bottom());
    });
    click(&mut window, "models-history-toggle");
    render(&mut window);
    assert!(find(&mut window, "models-history-row-0").visible());
    assert!(remaining_height(&mut window) < tall);
    assert!(try_find(&mut window, "models-history-summary-0").is_none());
    click(&mut window, "models-history-details-0");
    render(&mut window);
    assert!(find(&mut window, "models-history-summary-0")
        .label()
        .unwrap()
        .contains("整次平均"));
    click(&mut window, "models-history-details-0");
    render(&mut window);
    assert!(try_find(&mut window, "models-history-summary-0").is_none());
    click(&mut window, "models-history-toggle");
    render(&mut window);
    assert_eq!(remaining_height(&mut window), tall);
    window
        .cx
        .simulate_window_resize(handle, size(px(1060.), px(610.)));
    render(&mut window);
    let shorter = remaining_height(&mut window);
    assert_eq!(tall - shorter, px(250.));
    window
        .cx
        .simulate_window_resize(handle, size(px(540.), px(420.)));
    render(&mut window);
    window.update(|w, _| {
        let table = w.find("models-table").bounds();
        let area = w.find("models-catalog-status").bounds();
        assert!(table.size.height >= px(120.));
        let rail = area.bottom() - table.bottom();
        assert!(
            rail >= px(12.) && rail <= px(16.),
            "横向滚动条不能压住模型行，预留高度 {rail:?}"
        );
    });
    assert!(find(&mut window, "models-refresh").visible());
}

#[gpui_kit::test]
fn vertical_wheel_over_the_catalog_does_not_hide_the_model_ids(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("catalog-scroll-axis");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog_payload())),
    };
    let (mut window, _, handle) = open_page(cx, services(&dir), sources);
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(1100.)));
    render(&mut window);
    let id_left = |win: &mut VisualTestContext| {
        win.update(|w, _| w.find("model-id-fixture-model-a").bounds().left())
    };
    let original = id_left(&mut window);
    let scroll = |win: &mut VisualTestContext, dx, dy| {
        win.update(|w, cx| {
            w.scroll(
                "models-sort-name",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(dx), px(dy))),
                cx,
            );
        });
        render(win);
    };
    scroll(&mut window, 0., -96.);
    assert_eq!(id_left(&mut window), original);
    scroll(&mut window, -96., 0.);
    assert_eq!(
        id_left(&mut window),
        original,
        "窄窗摘要在横向滚动后必须保持 ID 可见"
    );
    assert!(find(&mut window, "model-summary-fixture-model-a").visible());
}

#[gpui_kit::test]
fn idle_catalog_prioritizes_models_and_actions_in_a_small_window(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-idle");
    let (mut window, _, handle) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: Arc::new(FakeCatalog::new(catalog_payload())),
        },
    );
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(356.)));
    window.update(|w, cx| {
        let mut cfg = DesktopConfig::default();
        cfg.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
        um_desktop::app::theme::apply_metrics(&cfg, w, cx);
        w.render_frame(cx);
        w.render_frame(cx);
        for id in [
            "models-progress",
            "models-budget",
            "models-probe-status",
            "models-clear-selection",
            "models-selection-count",
            "models-catalog-warning",
        ] {
            assert!(w.try_find(id).is_none(), "空闲时隐藏 {id}");
        }
        for id in [
            "models-refresh",
            "models-speed-mode-menu",
            "models-history-toggle",
            "models-select-all",
            "models-start-speed",
            "model-copy-fixture-model-a",
        ] {
            let bounds = w.find(id).bounds();
            assert!(
                bounds.right() <= px(484.) && bounds.bottom() <= px(356.),
                "{id} {bounds:?}"
            );
        }
        assert_eq!(w.find("models-refresh").label(), Some("刷新模型目录"));
        assert!(
            w.find("model-row-fixture-model-a").bounds().bottom() <= px(356.),
            "首屏至少完整显示一个模型"
        );
    });
}

#[gpui_kit::test]
fn identical_names_use_one_line_without_losing_missing_readings(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-single-line");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(json!({"models":[
            {"id":"atlas","name":"atlas","efforts":[]},
            {"id":"lotus","name":"lotus","efforts":[]}
        ]}))),
    };
    let (mut window, _, _) = open_page(cx, services(&dir), sources);
    for (key, name) in [
        ("context", "声明 未知"),
        ("first", "首字耗时 未知"),
        ("rate", "输出速度（整次平均） 未知"),
    ] {
        assert_eq!(
            find(&mut window, &format!("model-{key}-atlas")).label(),
            Some(name)
        );
    }
    window.update(|w, _| {
        let first = w.find("model-row-atlas").bounds();
        let next = w.find("model-row-lotus").bounds();
        let copy = w.find("model-copy-atlas").bounds();
        let id = w.find("model-id-atlas").bounds();
        let sort = w.find("models-sort-name").bounds();
        assert!(next.top() - first.top() <= px(46.), "单行模型应紧凑");
        assert_eq!(
            copy.right(),
            w.find("model-copy-lotus").bounds().right(),
            "复制入口在名称列对齐"
        );
        assert!(sort.left() <= id.left() + px(12.) && sort.right() < copy.right() + px(72.));
    });
}

#[gpui_kit::test]
fn zoomed_catalog_keeps_model_identity_inside_its_row(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-zoom");
    let sources = ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog_payload())),
    };
    let (mut window, _, handle) = open_page(cx, services(&dir), sources);
    window
        .cx
        .simulate_window_resize(handle, size(px(484.), px(720.)));
    window.update(|w, cx| {
        let mut cfg = um_desktop::config::DesktopConfig::default();
        cfg.settings.zoom = um_desktop::config::Zoom::new(150).unwrap();
        um_desktop::app::theme::apply_metrics(&cfg, w, cx);
        w.render_frame(cx);
        w.render_frame(cx);
        let first = w.find("model-row-fixture-model-a").bounds();
        let id = w.find("model-id-fixture-model-a").bounds();
        let next = w.find("model-row-fixture-model-b").bounds();
        assert!(id.bottom() <= first.bottom() && first.bottom() <= next.top());
        assert!(
            id.size.width >= px(144.),
            "模型 ID 可见宽度 {:?}",
            id.size.width
        );
        assert!(w.find("model-copy-fixture-model-a").bounds().right() <= px(484.));
    });
}

#[gpui_kit::test]
fn copying_a_model_id_shows_the_copied_feedback(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-copy");
    let catalog = Arc::new(FakeCatalog::new(catalog_payload()));
    let sources = ModelSources {
        catalog: catalog.clone(),
    };
    let (mut window, _page, _) = open_page(cx, services(&dir), sources);

    click(&mut window, "model-copy-fixture-model-a");
    window.cx.run_until_parked();
    window.update(|window, cx| window.render_frame(cx));

    let copied = find(&mut window, "model-copy-fixture-model-a");
    assert!(copied.visible());
    assert_eq!(copied.label(), Some("已复制模型 ID"));
    window
        .cx
        .executor()
        .advance_clock(Duration::from_millis(1600));
    render(&mut window);

    assert_eq!(
        find(&mut window, "model-copy-fixture-model-a").label(),
        Some("复制模型 ID · fixture-model-a")
    );
}

fn speed_fixture(dir: &TempDir, replies: Vec<String>) -> (Arc<Services>, Arc<Mutex<Vec<Value>>>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let service = services(dir);
    service
        .port
        .store(listener.local_addr().unwrap().port(), Ordering::SeqCst);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for reply in replies {
            desktop_identity::prove(&listener, &"ab".repeat(32));
            let mut stream = desktop_identity::accept(&listener);
            let mut reader = BufReader::new(&stream);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut head).unwrap() > 0);
            }
            let head = head.to_ascii_lowercase();
            assert!(head.starts_with("post /v1/chat/completions "));
            assert!(head.contains("x-model-test: speed"));
            assert!(head.contains(&format!("x-admin-control: {}", "ab".repeat(32))));
            let len = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap();
            let mut bytes = vec![0; len.parse().unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            log.lock()
                .unwrap()
                .push(serde_json::from_slice(&bytes).unwrap());
            write!(stream, "HTTP/1.1 {reply}").unwrap();
        }
    });
    (service, seen)
}

fn speed_reply(output: u64, id: usize) -> String {
    let data = format!(
        "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"delta":{"role":"assistant"}}]}),
        json!({"choices":[{"delta":{"content":"hello"}}]}),
        json!({"choices":[],"usage":{"completion_tokens": output}})
    );
    format!("200 OK\r\nContent-Type: text/event-stream\r\nX-Request-Id: {id:032x}\r\nContent-Length: {}\r\n\r\n{data}",data.len())
}

fn speed_sources() -> ModelSources {
    ModelSources {
        catalog: Arc::new(FakeCatalog::new(catalog_payload())),
    }
}

fn render(w: &mut VisualTestContext) {
    w.cx.run_until_parked();
    w.update(|window, cx| window.render_frame(cx));
}

#[gpui_kit::test]
fn speed_quick_streams_once_per_checked_model_and_reopens_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("speed-quick");
    let (service, seen) = speed_fixture(&dir, vec![speed_reply(9, 1), speed_reply(17, 2)]);
    let (mut w, _, _) = open_page(cx, service.clone(), speed_sources());
    click(&mut w, "models-select-all");
    render(&mut w);
    click(&mut w, "models-start-speed");
    render(&mut w);
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["model"], "fixture-model-a");
    assert_eq!(requests[1]["model"], "fixture-model-b");
    assert_eq!(requests[0]["stream"], true);
    assert_eq!(requests[0]["messages"], requests[1]["messages"]);
    assert!(
        requests[0]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .len()
            > 0
    );
    drop(requests);
    assert!(
        try_find(&mut w, "models-progress").is_none(),
        "结束后隐藏队列"
    );
    let result = find(&mut w, "models-probe-status");
    assert!(
        result.label().unwrap().contains("fixture-model-b")
            && result.label().unwrap().contains("成功")
    );
    assert!(find(&mut w, "model-first-fixture-model-b")
        .label()
        .unwrap()
        .contains("ms"));
    let (mut again, _, _) = open_page(cx, service, speed_sources());
    click(&mut again, "models-history-toggle");
    render(&mut again);
    let row = find(&mut again, "models-history-row-0");
    let label = row.label().unwrap();
    for fact in [
        "快速",
        "fixture-model-b",
        "成功",
        "首字",
        "生成",
        "整次",
        "总耗时",
        "输出 17 Token",
        "00000000000000000000000000000002",
    ] {
        assert!(label.contains(fact), "{label}");
    }
}

#[gpui_kit::test]
fn standard_speed_requires_three_samples_and_records_dispersion(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("standard-speed");
    let (service, seen) = speed_fixture(&dir, (1..=6).map(|i| speed_reply(13, i)).collect());
    let (mut w, _, _) = open_page(cx, service.clone(), speed_sources());
    click(&mut w, "models-select-all");
    render(&mut w);
    click(&mut w, "models-speed-mode-menu");
    render(&mut w);
    click(&mut w, "models-speed-mode-standard");
    render(&mut w);
    click(&mut w, "models-start-speed");
    render(&mut w);
    let rows = seen.lock().unwrap();
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().take(3).all(|r| r["model"] == "fixture-model-a"));
    drop(rows);
    let (mut again, _, _) = open_page(cx, service, speed_sources());
    click(&mut again, "models-history-toggle");
    render(&mut again);
    let row = find(&mut again, "models-history-row-0");
    let text = row.label().unwrap();
    assert!(text.contains("中位数") && text.contains("范围"), "{text}");
}

#[gpui_kit::test]
fn speed_button_explains_disabled_reason_and_keeps_legible_contrast(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let dir = TempDir::new("models-speed-disabled");
    let (mut w, _, _) = open_page(
        cx,
        services(&dir),
        ModelSources {
            catalog: Arc::new(FakeCatalog::new(catalog_payload())),
        },
    );

    // 未选模型时禁用，并提供明确的禁用原因（#225）。
    let disabled_btn = find(&mut w, "models-start-speed");
    assert_eq!(disabled_btn.disabled(), Some(true));
    assert_eq!(disabled_btn.label(), Some("测速，勾选模型后可测速"));

    click(&mut w, "model-row-fixture-model-a");
    render(&mut w);
    assert_eq!(find(&mut w, "models-start-speed").disabled(), None);
    click(&mut w, "model-copy-fixture-model-a");
    render(&mut w);
    assert_eq!(
        find(&mut w, "models-start-speed").disabled(),
        None,
        "复制不应改变选择"
    );
    click(&mut w, "model-row-fixture-model-a");
    render(&mut w);
    assert_eq!(find(&mut w, "models-start-speed").disabled(), Some(true));

    // 勾选模型后恢复可用，标签回归「测速」。
    click(&mut w, "model-select-fixture-model-a");
    render(&mut w);
    let enabled_btn = find(&mut w, "models-start-speed");
    assert_eq!(enabled_btn.disabled(), None);
    assert_eq!(enabled_btn.label(), Some("测速"));

    // 校验浅色与深色模式下禁用态文字色（muted_foreground）对卡片背景的对比度 >= 3.0。
    let contrast = |fg: gpui_kit::Hsla, bg: gpui_kit::Hsla| -> f32 {
        let lum = |c: gpui_kit::Hsla| {
            let r = gpui_kit::Rgba::from(c);
            let lin = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(r.r) + 0.7152 * lin(r.g) + 0.0722 * lin(r.b)
        };
        let (l1, l2) = (lum(fg), lum(bg));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    };
    cx.update(|cx| {
        for mode in [
            um_desktop::config::ThemeMode::Light,
            um_desktop::config::ThemeMode::Dark,
        ] {
            um_desktop::app::theme::apply_theme_mode(mode, None, cx);
            let theme = gpui_kit::component::Theme::global(cx);
            let ratio = contrast(theme.muted_foreground, theme.secondary);
            assert!(
                ratio >= 3.0,
                "{mode:?} 禁用态文字对比度应 >= 3.0，实际 {ratio:.2}"
            );
        }
    });
}
