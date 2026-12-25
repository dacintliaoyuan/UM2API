//! The model catalog page (#173): the authoritative UM catalog and the model
//! speed test.
//!
//! Refreshing the catalog is a read-only action and never starts a test. The
//! history starts collapsed.

mod speed;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::list::{List, ListState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, Context, Entity, IntoElement, ParentElement, Render, Styled, Window};

use crate::app::components::copy_button::CopyButton;
use crate::app::components::model_table::{
    table_header, Column, ModelTableDelegate, ModelTableEntry,
};
use crate::app::components::page_header::PageHeader;
use crate::app::components::picker::picker;
use crate::app::components::probe_panel::ProbePanel;
use crate::app::components::refresh_button;
use crate::app::services::Services;
use crate::models::{
    catalog_failure, refresh_catalog, CatalogReader, CatalogView, HttpCatalogReader,
};
use crate::overview::Tone;

/// The read seam the page uses. The real HTTP client is the default; the window
/// tests inject a fake.
#[derive(Clone)]
pub struct ModelSources {
    pub catalog: Arc<dyn CatalogReader>,
}

impl ModelSources {
    pub fn http() -> Self {
        Self {
            catalog: Arc::new(HttpCatalogReader::new()),
        }
    }
}

pub struct ModelsPage {
    page_scroll: gpui_kit::ScrollHandle,
    columns_scroll: gpui_kit::ScrollHandle,
    speed: speed::Speed,
    now: fn() -> i64,
    services: Arc<Services>,
    sources: ModelSources,
    catalog: Option<CatalogView>,
    selection: Vec<String>,
    catalog_loading: bool,
    manual_catalog_refresh: bool,
    copy_buttons: HashMap<String, Entity<CopyButton>>,
    copy_error: Option<String>,
    history_expanded: bool,
    sort: Option<Column>,
    descending: bool,
    started: bool,
    list_state: Option<Entity<ListState<ModelTableDelegate>>>,
}

impl ModelsPage {
    pub fn new(cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self::new_with_sources(cx, services, ModelSources::http())
    }

    pub fn new_with_sources(
        _cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: ModelSources,
    ) -> Self {
        Self::with_clock(services, sources, || chrono::Utc::now().timestamp_millis())
    }

    pub fn with_clock(services: Arc<Services>, sources: ModelSources, now: fn() -> i64) -> Self {
        Self {
            page_scroll: Default::default(),
            columns_scroll: Default::default(),
            speed: speed::Speed::load(&services.paths.instance_dir.join("model-speed.jsonl")),
            now,
            services,
            sources,
            catalog: None,
            selection: Vec::new(),
            catalog_loading: false,
            manual_catalog_refresh: false,
            copy_buttons: HashMap::new(),
            copy_error: None,
            history_expanded: false,
            sort: None,
            descending: false,
            started: false,
            list_state: None,
        }
    }

    /// Starts the page refresh loop. `ConsoleApp` calls this once after it builds
    /// the page; tests call it explicitly before asserting.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        self.refresh_now(cx);
        self.spawn_refresh_loop(cx);
    }

    /// Reads the catalog once, without starting a test.
    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.read_catalog(cx);
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub(crate) fn recent_issues(&self) -> crate::recent_issues::ModelIssues {
        if !self.services.gateway_running() {
            // 网关停机时没有发起模型读取，避免把同一次停机再计为刷新失败。
            return crate::recent_issues::ModelIssues::new(None);
        }
        crate::recent_issues::ModelIssues::new(self.catalog.as_ref())
    }

    pub(crate) fn testing(&self) -> bool {
        self.speed.running
    }

    pub(crate) fn reload_test_history(&mut self, cx: &mut Context<Self>) {
        if self.testing() {
            return;
        }
        let standard = self.speed.standard;
        self.speed =
            speed::Speed::load(&self.services.paths.instance_dir.join("model-speed.jsonl"));
        self.speed.standard = standard;
        self.sync_table(cx);
        cx.notify();
    }

    fn spawn_refresh_loop(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            let (seconds, enabled) = this
                .update(cx, |this, _| {
                    let seconds = this
                        .services
                        .config_snapshot()
                        .settings
                        .auto_refresh
                        .seconds();
                    if seconds > 0 {
                        (seconds as u64, true)
                    } else {
                        // 「关闭自动刷新」 keeps the loop parked; manual refresh
                        // still reads on demand.
                        (30, false)
                    }
                })
                .unwrap_or((5, true));
            cx.background_executor()
                .timer(Duration::from_secs(seconds))
                .await;
            let alive = this
                .update(cx, |this, cx| {
                    if enabled && !this.services.is_paused() {
                        this.read_catalog(cx);
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
        })
        .detach();
    }

    fn read_catalog(&mut self, cx: &mut Context<Self>) {
        // Manual refresh and the timer use the same full read. Share an in-flight
        // request so a slower preceding result cannot overwrite a newer snapshot.
        if self.catalog_loading {
            cx.notify();
            return;
        }
        if !self.services.gateway_running() {
            self.manual_catalog_refresh = false;
            self.catalog_loading = false;
            self.catalog = Some(catalog_failure(
                "本机网关未运行，暂不读取模型目录".to_string(),
                self.catalog.as_ref(),
            ));
            self.sync_table(cx);
            cx.notify();
            return;
        }
        let token = match self.services.control_token() {
            Ok(token) => token,
            Err(reason) => {
                self.manual_catalog_refresh = false;
                self.catalog_loading = false;
                self.catalog = Some(catalog_failure(reason, self.catalog.as_ref()));
                self.sync_table(cx);
                cx.notify();
                return;
            }
        };
        let reader = Arc::clone(&self.sources.catalog);
        let base = self.services.base_url();
        let previous = self.catalog.clone();
        self.catalog_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let view = cx
                .background_spawn(async move {
                    refresh_catalog(reader.as_ref(), &base, &token, previous.as_ref())
                })
                .await;
            this.update(cx, |this, cx| {
                this.catalog = Some(view);
                this.catalog_loading = false;
                this.manual_catalog_refresh = false;
                this.prune_selection();
                this.sync_table(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stop_probe(&mut self, cx: &mut Context<Self>) {
        if self.speed.running {
            self.speed.stopping = true;
            self.speed.status = "已请求停止，当前请求结束后停止测速".into();
            cx.notify();
        }
    }

    pub(crate) fn show_history(&mut self, cx: &mut Context<Self>) {
        self.history_expanded = true;
        cx.notify();
    }
    fn batch_finished(&self, cx: &mut Context<Self>) {
        if self
            .services
            .config_snapshot()
            .settings
            .notifications
            .allows("batch")
        {
            cx.show_system_notification(
                crate::app::notify::Notification {
                    tag: "batch",
                    title: "模型批量测试已完成".into(),
                    body: "点击查看模型测试历史".into(),
                }
                .system(),
            );
        }
    }
    fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.history_expanded = !self.history_expanded;
        cx.notify();
    }

    fn toggle_model(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.testing() || id.is_empty() {
            return;
        }
        match self.selection.iter().position(|model| model == id) {
            Some(index) => {
                self.selection.remove(index);
            }
            None => {
                if self.has_catalog_model(id) {
                    self.selection.push(id.to_string());
                }
            }
        }
        self.sync_table(cx);
        cx.notify();
    }

    fn select_all_models(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .catalog
            .as_ref()
            .map(|catalog| {
                catalog
                    .models
                    .iter()
                    .map(|model| model.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.selection = ids;
        self.sync_table(cx);
        cx.notify();
    }

    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selection.clear();
        self.sync_table(cx);
        cx.notify();
    }

    fn copy_button_for(&mut self, id: &str, cx: &mut Context<Self>) -> Entity<CopyButton> {
        if let Some(button) = self.copy_buttons.get(id) {
            return button.clone();
        }
        let weak = cx.entity().downgrade();
        let button_id = format!("model-copy-{id}");
        let name = format!("复制模型 ID · {id}");
        let text = id.to_string();
        let button = cx.new(|cx| {
            CopyButton::new(button_id, text, cx)
                .named(name)
                .copied_named("已复制模型 ID")
                .on_error(move |error, cx| {
                    if let Some(page) = weak.upgrade() {
                        page.update(cx, |page, cx| {
                            page.copy_error = error;
                            cx.notify();
                        });
                    }
                })
        });
        self.copy_buttons.insert(id.to_string(), button.clone());
        button
    }

    fn has_catalog_model(&self, id: &str) -> bool {
        self.catalog
            .as_ref()
            .is_some_and(|catalog| catalog.models.iter().any(|model| model.id == id))
    }

    fn prune_selection(&mut self) {
        let catalog = self.catalog.as_ref();
        self.selection.retain(|id| {
            catalog.is_some_and(|catalog| catalog.models.iter().any(|model| &model.id == id))
        });
    }

    fn table_entries(&mut self, cx: &mut Context<Self>) -> Vec<ModelTableEntry> {
        let mut entries = Vec::new();
        let models: Vec<_> = self
            .catalog
            .as_ref()
            .map(|c| {
                c.models
                    .iter()
                    .map(|m| (m.id.clone(), m.name.clone(), m.context.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let testing = self.testing();
        for (id, name, context) in models {
            let last = self
                .speed
                .samples
                .iter()
                .rev()
                .find(|sample| sample.model == id);
            let first = last.and_then(|s| s.first());
            let rate = last.and_then(|s| s.rate());
            let selected = self.selection.iter().any(|selected| selected == &id);
            let copy = self.copy_button_for(&id, cx);
            entries.push(ModelTableEntry {
                first,
                rate,
                id,
                name,
                context,
                selected,
                testing,
                copy,
            });
        }
        if let Some(column) = self.sort {
            column.sort(&mut entries, self.descending);
        }
        entries
    }

    fn empty_table_label(&self) -> String {
        match &self.catalog {
            None => "尚未读取模型目录".to_string(),
            Some(catalog) if catalog.empty => "UM 目录是空的：无模型".to_string(),
            Some(catalog) if catalog.tone == Tone::Bad && catalog.models.is_empty() => {
                "读取模型目录失败".to_string()
            }
            Some(_) => "没有可显示的模型".to_string(),
        }
    }

    fn empty_table_kind(&self) -> crate::app::components::state_view::EmptyKind {
        if self.catalog.as_ref().is_some_and(|c| c.tone == Tone::Bad) {
            crate::app::components::state_view::EmptyKind::Failed
        } else {
            crate::app::components::state_view::EmptyKind::NoData
        }
    }

    fn ensure_list_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ListState<ModelTableDelegate>> {
        if let Some(state) = &self.list_state {
            return state.clone();
        }
        let entries = self.table_entries(cx);
        let empty_label = self.empty_table_label();
        let empty_kind = self.empty_table_kind();
        let weak = cx.entity().downgrade();
        let on_toggle: Rc<dyn Fn(&str, &mut Window, &mut gpui_kit::App)> =
            Rc::new(move |id, _window, cx| {
                if let Some(page) = weak.upgrade() {
                    page.update(cx, |page, cx| page.toggle_model(id, cx));
                }
            });
        let delegate = ModelTableDelegate::new(entries, empty_label, empty_kind, Some(on_toggle));
        let state = cx.new(|cx| ListState::new(delegate, window, cx));
        self.list_state = Some(state.clone());
        state
    }

    fn sync_table(&mut self, cx: &mut Context<Self>) {
        let entries = self.table_entries(cx);
        let empty_label = self.empty_table_label();
        let empty_kind = self.empty_table_kind();
        let Some(list) = self.list_state.clone() else {
            return;
        };
        list.update(cx, |state, cx| {
            let entries_changed = state.delegate().entries() != entries.as_slice();
            if entries_changed {
                state.delegate_mut().set_entries(entries);
            }
            state
                .delegate_mut()
                .set_empty_state(empty_label, empty_kind);
            if entries_changed {
                cx.notify();
            }
        });
    }
}

impl Render for ModelsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_state = self.ensure_list_state(window, cx);
        let catalog_status = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.status.clone())
            .unwrap_or_else(|| "尚未读取模型目录".to_string());
        let catalog_tone = self
            .catalog
            .as_ref()
            .map(|catalog| catalog.tone)
            .unwrap_or(Tone::Neutral);
        // Clipboard failures are local to the copy action. Keep the last
        // catalog result intact for both the table and the overview.
        let danger = cx.theme().danger;
        let warning = |id: &'static str, reason: String| {
            div()
                .id(id)
                .test_support()
                .aria_label(reason.clone())
                .w_full()
                .text_sm()
                .text_color(danger)
                .whitespace_normal()
                .child(reason)
        };
        let model_count = self.catalog.as_ref().map_or(0, |c| c.models.len());

        let speed = &self.speed;
        let history: Vec<_> = speed.samples.iter().rev().map(|s| s.history()).collect();
        let mut status = speed.status.clone();
        if let Some(error) = &speed.error {
            if !status.is_empty() {
                status.push_str(" · ");
            }
            status.push_str(error);
        }
        let mode = if speed.running {
            use gpui_kit::component::{Disableable as _, Sizable as _};
            Button::new("models-speed-mode-menu")
                .small()
                .compact()
                .disabled(true)
                .label(if speed.standard {
                    "标准测速 · 3 次"
                } else {
                    "快速测速 · 1 次"
                })
                .dropdown_caret(true)
                .secondary()
                .into_any_element()
        } else {
            picker(
                "models-speed-mode",
                "测速模式",
                speed.standard,
                [
                    (false, "快速测速 · 1 次".to_owned(), "quick".to_owned()),
                    (true, "标准测速 · 3 次".to_owned(), "standard".to_owned()),
                ],
                cx.listener(|page, standard, _, cx| {
                    if !page.speed.running {
                        page.speed.standard = *standard;
                        cx.notify();
                    }
                }),
            )
            .into_any_element()
        };
        let weak = cx.entity().downgrade();
        let on_speed = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.start_speed(cx));
            }
        };
        let selection_count = self.selection.len();
        let history_expanded = self.history_expanded;

        let weak = cx.entity().downgrade();
        let refresh = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| {
                    page.manual_catalog_refresh = true;
                    page.read_catalog(cx);
                });
            }
        };
        let weak = cx.entity().downgrade();
        let on_stop = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.stop_probe(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_select_all = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.select_all_models(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_clear_selection = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.clear_selection(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let on_toggle_history = move |_window: &mut Window, cx: &mut gpui_kit::App| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| page.toggle_history(cx));
            }
        };
        let weak = cx.entity().downgrade();
        let header = table_header(cx, self.sort, self.descending, move |column, cx| {
            if let Some(page) = weak.upgrade() {
                page.update(cx, |page, cx| {
                    page.descending = page.sort == Some(column) && !page.descending;
                    page.sort = Some(column);
                    page.sync_table(cx);
                    cx.notify();
                });
            }
        });
        // A vertical wheel must move the list or page, never the model ID column.
        // Keep the scrollbar outside the moving content so it stays reachable.
        let columns_scroll = self.columns_scroll.clone();
        let catalog_table = div()
            .w_full()
            .rounded_lg()
            .bg(crate::app::theme::panel_surface(cx))
            .overflow_hidden()
            // Let the table take the height left by the tools and history.
            // On short windows the outer page still scrolls to the last row.
            .flex_1()
            .min_h(crate::app::theme::metric(cx, 188., 168.))
            .child(
                div()
                    .id("models-catalog-status")
                    .test_support()
                    .aria_label(catalog_status.clone())
                    .relative()
                    .size_full()
                    .child(gpui_kit::container_query(move |size, _, cx| {
                        let min_width = crate::app::theme::metric(cx, 790., 790.);
                        // The horizontal GPUI track overlays 16 px of its host.
                        let height = if size.width < min_width {
                            size.height - gpui_kit::px(16.)
                        } else {
                            size.height
                        };
                        div()
                            .id("models-table-wrap")
                            .w_full()
                            .h(height)
                            .overflow_x_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&columns_scroll)
                            .child(
                                v_flex().size_full().min_w(min_width).child(header).child(
                                    div()
                                        .id("models-table")
                                        .test_support()
                                        .w_full()
                                        .flex_1()
                                        .min_h_0()
                                        .child(
                                            List::new(&list_state)
                                                .scrollbar_visible(true)
                                                .size_full(),
                                        ),
                                ),
                            )
                    }))
                    .horizontal_scrollbar(&self.columns_scroll),
            );
        v_flex()
            .id("page-models")
            .test_support()
            .aria_label("模型目录")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .px_4()
                    .pt_3()
                    .pb_2()
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.6))
                    .child(
                        PageHeader::new("page-models-header", "模型目录").actions(
                            refresh_button(
                                "models-refresh",
                                "模型目录",
                                self.manual_catalog_refresh,
                                cx,
                            )
                            .on_click(move |_, window, cx| refresh(window, cx)),
                        ),
                    ),
            )
            .child(
                gpui_kit::component::v_flex()
                    .relative()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id("page-models-scroll")
                            .test_support()
                            .size_full()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .track_scroll(&self.page_scroll)
                            .px_4()
                            .py_2()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                ProbePanel::new(
                                    mode,
                                    model_count,
                                    status,
                                    speed.progress.clone(),
                                    speed.running,
                                    speed.stopping,
                                    selection_count,
                                    history,
                                    history_expanded,
                                )
                                .on_stop(on_stop)
                                .on_select_all(on_select_all)
                                .on_clear_selection(on_clear_selection)
                                .on_toggle_history(on_toggle_history)
                                .on_speed(on_speed),
                            )
                            .when(history_expanded, |list| {
                                list.children(
                                    self.speed.samples.iter().rev().enumerate().filter_map(
                                        |(i, sample)| {
                                            if sample.result == "成功" {
                                                return None;
                                            }
                                            let id = sample.request_id.clone()?;
                                            Some(
                                                Button::new(format!("speed-evidence-{i}"))
                                                    .compact()
                                                    .label(format!(
                                                        "{} · {} · 查看请求 {}",
                                                        sample.model, sample.result, id
                                                    ))
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        cx.emit(
                                                            crate::app::evidence::Target::Request(
                                                                id.clone(),
                                                            ),
                                                        )
                                                    }))
                                                    .secondary(),
                                            )
                                        },
                                    ),
                                )
                            })
                            .when(
                                catalog_tone == Tone::Bad || catalog_tone == Tone::Warn,
                                |list| {
                                    list.child(warning("models-catalog-warning", catalog_status))
                                },
                            )
                            .when_some(self.copy_error.clone(), |list, reason| {
                                list.child(warning("models-copy-error", reason))
                            })
                            .child(catalog_table),
                    )
                    .child(crate::app::components::scroll_rail(
                        "page-models-scroll-rail",
                        &self.page_scroll,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::LoadOutcome;
    use crate::config::DesktopConfig;
    use crate::gateway::{GatewayState, GatewayStatus, InstancePaths};
    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{px, size, TestAppContext, VisualTestContext};
    use std::sync::Mutex;

    #[gpui_kit::test]
    fn retrying_a_model_copy_clears_only_the_clipboard_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let paths = InstancePaths::under(dir.path());
        let status = GatewayStatus {
            state: GatewayState::Stopped,
            port: 7999,
            base_url: paths.base_url(7999),
            supervision_log: paths.supervision_log.clone(),
        };
        let services = Arc::new(Services::new(
            paths,
            None,
            DesktopConfig::default(),
            LoadOutcome::Missing,
            Arc::new(Mutex::new(status)),
            Arc::new(Mutex::new(None)),
        ));
        let page = cx.new(|cx| {
            let mut page = ModelsPage::new(cx, services);
            let catalog = crate::models::parse_catalog(&serde_json::json!({
                "models": [{"id":"atlas"}]
            }))
            .unwrap();
            page.catalog = Some(catalog_failure("目录暂时不可用".into(), Some(&catalog)));
            page
        });
        let handle = cx.open_window(size(px(1060.), px(900.)), |window, cx| {
            Root::new(page.clone(), window, cx)
        });
        let mut window = VisualTestContext::from_window(handle.into(), cx);
        window.update(|w, cx| {
            w.render_frame(cx);
            let catalog = w.find("models-catalog-warning").label().unwrap().to_owned();
            assert!(catalog.contains("目录暂时不可用"));
            let copy = page.update(cx, |page, cx| page.copy_button_for("atlas", cx));
            copy.update(cx, |button, cx| {
                button.complete(Err("剪贴板被占用".into()), cx);
            });
            w.render_frame(cx);
            assert_eq!(
                w.find("models-catalog-warning").label(),
                Some(catalog.as_str())
            );
            assert_eq!(
                w.find("models-copy-error").label(),
                Some("复制失败：剪贴板被占用，请重试或手动选中复制")
            );
            assert!(cx.is_test());
            w.click("model-copy-atlas", cx);
            w.render_frame(cx);
            assert_eq!(w.find("model-copy-atlas").label(), Some("已复制模型 ID"));
            assert!(w.try_find("models-copy-error").is_none());
            assert_eq!(
                w.find("models-catalog-warning").label(),
                Some(catalog.as_str())
            );
        });
    }
}
