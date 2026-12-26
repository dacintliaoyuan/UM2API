//! Request diagnostics: the selected-range KPI cards, the collapsible trend and
//! model-speed analysis, and the virtual request table with its right-side detail
//! drawer.
//!
//! The page owns no request logic of its own: `RequestNav` holds the displayed
//! page, the pending read and the open detail, and every filter change starts one
//! query against the same snapshot. The page only renders that state and starts the
//! reads on the background executor.

mod capture;
mod detail;
mod filters;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::v_flex;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::{ActiveTheme as _, IconName, Size as ComponentSize};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, linear_color_stop, linear_gradient, point, px, AnyElement, App, Bounds, Context, Div,
    Entity, HitboxBehavior, IntoElement, ParentElement, Pixels, Point, Render, ScrollEvent,
    ScrollHandle, SharedString, Stateful, Styled, Subscription, Task, TextAlign, WeakEntity,
    Window,
};

use crate::app::components::{
    copy_button::CopyButton, drawer::Drawer, export_button, icon_button, kpi_card::KpiCard,
    page_header::PageHeader, refresh_button, section_card::SectionCard,
    selectable::SelectableNotice,
};
use crate::app::services::Services;
use crate::app::theme;
use crate::app::RequestPreset;
use crate::config::RequestResult;
use crate::overview::Tone;
use crate::usage::{
    export_request_rows_with_cancel, export_requests_csv_with_cancel, read_request_logs,
    request_id_is_linkable, Coverage, MetricCard, ModelSpeed, Range, RequestChart,
    RequestDetailRead, RequestFilters, RequestLogs, RequestNav, RequestPage, RequestRead,
    RequestReadOutcome, RequestRow, RequestSummary,
};
use gpui_kit::base::Disableable as _;

/// The injected read sources. Production uses the instance ledger and service log;
/// tests point both at a temp directory and may start with a prepared nav.
pub struct RequestSources {
    pub ledger: PathBuf,
    pub history_log: PathBuf,
    pub nav: RequestNav,
}

/// The page's view of the last query. `Failed` keeps the previous rows visible
/// and offers a retry; `Loading` keeps them visible and disables paging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryState {
    Idle,
    Loading { silent: bool },
    Failed,
}

struct DetailState {
    technical_open: bool,
    logs_open: bool,
    scroll: ScrollHandle,
    opened: std::time::Instant,
    read: Arc<RequestDetailRead>,
    logs: Option<RequestLogs>,
    logs_read: Option<Arc<()>>,
    captured: capture::Detail,
    copy: Option<Entity<CopyButton>>,
    diagnostic: Entity<CopyButton>,
}

fn result_tone(result: &str) -> Tone {
    match result {
        "成功" => Tone::Good,
        "失败" => Tone::Bad,
        "截断" | "已取消" | "客户端断开" => Tone::Warn,
        _ => Tone::Neutral,
    }
}

struct RequestsTableDelegate {
    summary_width: Option<Pixels>,
    now: i64,
    order: Option<(usize, bool)>,
    rows: Vec<RequestRow>,
    page: Option<WeakEntity<RequestsPage>>,
    load_more_revision: std::cell::Cell<Option<u64>>,
}

impl RequestsTableDelegate {
    fn sort(&mut self) {
        let Some((col, descending)) = self.order else {
            return;
        };
        self.rows.sort_by(|left, right| {
            let (a, b) = if descending {
                (right, left)
            } else {
                (left, right)
            };
            match col {
                0 => a.at_ms.cmp(&b.at_ms),
                1 => a.model.cmp(&b.model),
                2 => a.result.cmp(&b.result),
                3 => a.first_ms.cmp(&b.first_ms),
                4 => a.duration_ms.cmp(&b.duration_ms),
                5 => a
                    .speed_raw
                    .partial_cmp(&b.speed_raw)
                    .unwrap_or(std::cmp::Ordering::Equal),
                6 => a.tokens_raw.cmp(&b.tokens_raw),
                _ => a.request_id.cmp(&b.request_id),
            }
            .then_with(|| a.key.cmp(&b.key))
        });
    }
}

impl TableDelegate for RequestsTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        if self.summary_width.is_some() {
            1
        } else {
            8
        }
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn has_more(&self, cx: &App) -> bool {
        let Some(page) = self.page.as_ref().and_then(|weak| weak.upgrade()) else {
            return false;
        };
        let page = page.read(cx);
        if !page.can_load_earlier() {
            return false;
        }
        let Some(revision) = page.displayed_revision() else {
            return false;
        };
        self.load_more_revision.set(Some(revision));
        true
    }

    fn load_more_threshold(&self) -> usize {
        2
    }

    fn load_more(&mut self, _window: &mut Window, cx: &mut Context<TableState<Self>>) {
        let Some(revision) = self.load_more_revision.take() else {
            return;
        };
        let Some(page) = self.page.as_ref().and_then(|weak| weak.upgrade()) else {
            return;
        };
        page.update(cx, |page, cx| {
            if page.displayed_revision() == Some(revision) {
                page.load_earlier_from_scroll(cx);
            }
        });
    }

    fn column(&self, col_ix: usize, cx: &App) -> Column {
        if let Some(width) = self.summary_width {
            return Column::new("summary", "排序")
                .width(width)
                .resizable(false)
                .movable(false);
        }
        let column = match col_ix {
            0 => Column::new("time", "时间").width(px(132.)),
            1 => Column::new("model", "模型").width(px(180.)),
            2 => Column::new("result", "结果").width(px(92.)),
            3 => Column::new("first_token", "首字耗时")
                .width(px(112.))
                .text_right(),
            4 => Column::new("duration", "耗时").width(px(100.)).text_right(),
            5 => Column::new("rate", "输出速度（整次平均）")
                .width(theme::metric(cx, 166., 166.))
                .text_right(),
            6 => Column::new("tokens", "Token").width(px(106.)).text_right(),
            _ => Column::new("request_id", "请求 ID").width(px(300.)),
        };
        column.resizable(false).movable(false)
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if self.summary_width.is_some() {
            let (key, reverse) = self.order.unwrap_or((0, true));
            let choices = [
                "时间",
                "模型",
                "结果",
                "首字耗时",
                "耗时",
                "整次平均 · tokens/s",
                "Tokens",
                "请求 ID",
            ];
            let picker = crate::app::components::picker::picker(
                "requests-sort",
                "排序",
                Some(key),
                choices
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (Some(i), name.to_string(), i.to_string())),
                cx.listener(move |table, col: &Option<usize>, _, cx| {
                    let d = table.delegate_mut();
                    d.order = col.map(|i| (i, false));
                    d.sort();
                    table.clear_selection(cx);
                    cx.notify();
                }),
            );
            return h_flex()
                .items_center()
                .gap_2()
                .text_xs()
                .child("排序")
                .child(picker)
                .child(
                    icon_button(
                        "requests-direction",
                        if reverse {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronUp
                        },
                        if reverse {
                            "改为升序"
                        } else {
                            "改为降序"
                        },
                    )
                    .on_click(cx.listener(move |table, _, _, cx| {
                        let d = table.delegate_mut();
                        d.order = Some((key, !reverse));
                        d.sort();
                        table.clear_selection(cx);
                        cx.notify();
                    })),
                )
                .into_any_element();
        }
        let column = self.column(col_ix, cx);
        let right = column.align == TextAlign::Right;
        let focus = window
            .use_keyed_state(format!("requests-sort-focus-{col_ix}"), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let keyboard_focused = crate::app::components::is_keyboard_focused(&focus, window);
        div()
            .id(format!("requests-sort-{col_ix}"))
            .test_support()
            .role(gpui_kit::Role::Button)
            .aria_label(column.name.clone())
            .when(col_ix == 5, |header| {
                header.aria_description("单位 tokens/s").tooltip(|w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("输出速度（整次平均） · tokens/s")
                        .build(w, cx)
                })
            })
            .track_focus(&focus.tab_index(0).tab_stop(true))
            .when(keyboard_focused, |d| d.bg(cx.theme().secondary_hover))
            .cursor_pointer()
            .on_click(cx.listener(move |table, _, _, cx| {
                let d = table.delegate_mut();
                d.order = Some((col_ix, d.order == Some((col_ix, false))));
                d.sort();
                table.clear_selection(cx);
                cx.notify();
            }))
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .text_xs()
            .font_medium()
            .text_color(cx.theme().table_head_foreground)
            .when(right, |this| this.justify_end().text_right())
            .child(
                div()
                    .id(format!("requests-head-label-{col_ix}"))
                    .test_support()
                    .when(right, |d| d.w_full().text_right())
                    .flex()
                    .items_center()
                    .when(right, |d| d.justify_end())
                    .gap_1()
                    .child(if col_ix == 5 {
                        "整次平均".into()
                    } else {
                        column.name
                    })
                    .when(col_ix == 5, |row| {
                        row.child(
                            div()
                                .id("requests-rate-unit")
                                .test_support()
                                .aria_label("tokens/s")
                                .whitespace_nowrap()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child("tokens/s"),
                        )
                    })
                    .when_some(
                        self.order.filter(|(i, _)| *i == col_ix),
                        |row, (_, desc)| {
                            row.child(
                                gpui_kit::component::Icon::from(if desc {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronUp
                                })
                                .size(px(14.)),
                            )
                        },
                    ),
            )
            .into_any_element()
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        div()
            .id(format!("requests-row-{row_ix}"))
            .h(if self.summary_width.is_some() {
                theme::metric(_cx, 60., 54.)
            } else {
                px(34.)
            })
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(row) = self.rows.get(row_ix) else {
            return div().id("requests-cell-missing").test_support();
        };
        let mono = cx.theme().mono_font_family.clone();
        let time = crate::usage::request_time(row.at_ms, Some(self.now));
        let precise = crate::usage::request_time(row.at_ms, None);
        if self.summary_width.is_some() {
            let detail = format!("{} · 耗时 {}", time, row.short_ms(false));
            let full = format!(
                "{precise} · {} · {} · 首字 {} · 耗时 {} · {}",
                row.model,
                row.result,
                row.first_token,
                row.duration,
                row.request_id.as_deref().unwrap_or("未记录请求 ID")
            );
            return div()
                .id(format!("requests-summary-row-{row_ix}"))
                .test_support()
                .aria_label(full.clone())
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(div().flex_1().truncate().child(row.model.clone()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(theme::tone_color(result_tone(&row.result), cx.theme()))
                                .child(row.result.clone()),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family(mono)
                        .text_color(cx.theme().muted_foreground)
                        .truncate()
                        .child(detail),
                )
                .tooltip(move |w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(w, cx)
                });
        }
        match col_ix {
            0 => div()
                .id(format!("requests-cell-{row_ix}-{col_ix}"))
                .test_support()
                .aria_label(row.at.clone())
                .w_full()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(mono)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(time)
                .tooltip(move |w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(precise.clone()).build(w, cx)
                }),
            1 => div()
                .id(format!("requests-cell-{row_ix}-{col_ix}"))
                .test_support()
                .w_full()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_sm()
                .font_medium()
                .text_color(cx.theme().foreground)
                .child(row.model.clone()),
            2 => {
                let result_tone = result_tone(&row.result);
                let pill_bg = theme::heat_tint(result_tone, cx.theme());
                let pill_fg = theme::tone_color(result_tone, cx.theme());
                div()
                    .id(format!("requests-cell-{row_ix}-{col_ix}"))
                    .test_support()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_sm()
                            .bg(pill_bg)
                            .text_xs()
                            .font_medium()
                            .text_color(pill_fg)
                            .child(row.result.clone()),
                    )
            }
            3 => {
                let heat = match row.first_ms {
                    Some(ms) if ms >= 3000 => Some(Tone::Bad),
                    Some(ms) if ms >= 1000 => Some(Tone::Warn),
                    _ => None,
                };
                let mut cell = div()
                    .id(format!("requests-cell-{row_ix}-{col_ix}"))
                    .test_support()
                    .w_full()
                    .py(px(2.))
                    .rounded_sm()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(mono)
                    .text_xs()
                    .text_color(match heat {
                        Some(tone) => theme::tone_color(tone, cx.theme()),
                        None => cx.theme().foreground,
                    })
                    .text_right()
                    .child(row.short_ms(true));
                if let Some(tone) = heat {
                    cell = cell.bg(theme::heat_tint(tone, cx.theme()));
                }
                cell
            }
            4..=6 => div()
                .id(format!("requests-cell-{row_ix}-{col_ix}"))
                .test_support()
                .w_full()
                .text_right()
                .text_xs()
                .font_family(mono)
                .child(row.measure(col_ix)),
            _ => div()
                .id(format!("requests-cell-{row_ix}-{col_ix}"))
                .test_support()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(mono)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(row.request_id.clone().unwrap_or_else(|| "—".into())),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        let row = self.rows.get(row_ix)?;
        Some(match col_ix {
            0 => crate::usage::request_time(row.at_ms, None).into(),
            1 => row.model.clone().into(),
            2 => row.result.clone().into(),
            3 => row.first_token.clone().into(),
            4 => row.duration.clone().into(),
            5 => row
                .speed_raw
                .map(|_| format!("{} tokens/s", row.measure(5)))
                .unwrap_or_else(|| "—".into())
                .into(),
            6 => row
                .tokens_raw
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into())
                .into(),
            _ => row.request_id.clone().unwrap_or_else(|| "—".into()).into(),
        })
    }
}

const RANGES: [(Range, &str, &str); 6] = [
    (Range::Today, "今天", "today"),
    (Range::Yesterday, "昨天", "yesterday"),
    (Range::Day, "最近 24 小时", "24h"),
    (Range::Week, "近 7 天", "7d"),
    (Range::Month, "近 30 天", "30d"),
    (Range::All, "全部", "all"),
];

const RESULTS: [(RequestResult, &str, &str); 8] = [
    (RequestResult::All, "全部", "all"),
    (RequestResult::Success, "成功", "success"),
    (RequestResult::Failed, "失败", "failed"),
    (RequestResult::Truncated, "截断", "truncated"),
    (RequestResult::Retried, "有重试", "retried"),
    (
        RequestResult::ClientDisconnected,
        "客户端断开",
        "client-disconnected",
    ),
    (RequestResult::Cancelled, "已取消", "cancelled"),
    (RequestResult::Unknown, "未知", "unknown"),
];

fn state_label(loading_earlier: bool, query: &QueryState) -> &'static str {
    if loading_earlier {
        return "";
    }
    match query {
        QueryState::Idle => "空闲",
        QueryState::Loading { silent: true } => "",
        QueryState::Loading { silent: false } => "查询中…",
        QueryState::Failed => "仍显示上次结果",
    }
}

fn footer_state(
    rows: usize,
    loading_earlier: bool,
    query: &QueryState,
    can_append: bool,
) -> &'static str {
    if rows == 0 {
        ""
    } else if loading_earlier {
        "正在加载更早…"
    } else if matches!(query, QueryState::Loading { .. }) || *query == QueryState::Failed {
        ""
    } else if can_append {
        "滚动到底部自动加载更早记录"
    } else {
        "已到最早记录"
    }
}

fn table_wheel_handoff(
    inner_bounds: Bounds<Pixels>,
    inner_offset: Point<Pixels>,
    inner_max: Point<Pixels>,
    outer_offset: Point<Pixels>,
    outer_max: Point<Pixels>,
    pointer: Point<Pixels>,
    delta: Point<Pixels>,
) -> Option<Point<Pixels>> {
    if delta.x.abs() >= delta.y.abs() {
        return None;
    }
    if !inner_bounds.contains(&pointer) {
        return None;
    }
    let inner_max_y = inner_max.y.max(px(0.));
    let inner_y = inner_offset.y.clamp(-inner_max_y, px(0.));
    if (inner_y + delta.y).clamp(-inner_max_y, px(0.)) != inner_y {
        return None;
    }
    let outer_max_y = outer_max.y.max(px(0.));
    let outer_y = outer_offset.y.clamp(-outer_max_y, px(0.));
    let next_y = (outer_y + delta.y).clamp(-outer_max_y, px(0.));
    if next_y == outer_y {
        return None;
    }
    Some(Point {
        x: outer_offset.x,
        y: next_y,
    })
}

pub struct RequestsPage {
    services: Arc<Services>,
    sources: RequestSources,
    filters: RequestFilters,
    now: i64,
    fixed_clock: bool,
    preset: Option<RequestPreset>,
    query: QueryState,
    manual_refresh: bool,
    filters_open: bool,
    search_open: bool,
    view: RequestPage,
    last_read: Option<String>,
    detail: Option<DetailState>,
    leaving: Option<(std::time::Instant, DetailState)>,
    chart_open: bool,
    model_speeds_open: bool,
    notice: Option<String>,
    locate: Option<String>,
    exporting: Option<crate::usage::ExportCancel>,
    failure: Option<String>,
    table: Option<Entity<TableState<RequestsTableDelegate>>>,
    table_subscription: Option<Subscription>,
    keyword_input: Option<Entity<InputState>>,
    keyword_subscription: Option<Subscription>,
    refresh_task: Option<Task<()>>,
    scroll_handle: ScrollHandle,
}

impl RequestsPage {
    pub fn new(cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        let paths = services.paths.clone();
        Self::new_with_sources(
            cx,
            services,
            RequestSources {
                ledger: paths.usage_log,
                history_log: paths.service_log,
                nav: RequestNav::default(),
            },
        )
    }

    pub fn new_with_sources(
        _cx: &mut Context<Self>,
        services: Arc<Services>,
        sources: RequestSources,
    ) -> Self {
        let config = services.config_snapshot();
        let filters = RequestFilters {
            source: Default::default(),
            range: Range::from_index(config.settings.request_range.index()),
            model: String::new(),
            result: config.settings.request_result.index(),
            keyword: String::new(),
        };
        Self {
            services,
            sources,
            filters,
            now: Utc::now().timestamp_millis(),
            fixed_clock: false,
            preset: None,
            query: QueryState::Idle,
            manual_refresh: false,
            filters_open: false,
            search_open: false,
            view: empty_page(),
            last_read: None,
            detail: None,
            leaving: None,
            chart_open: !config.settings.request_chart_collapsed.unwrap_or(false),
            model_speeds_open: !config
                .settings
                .request_model_speeds_collapsed
                .unwrap_or(true),
            notice: None,
            locate: None,
            exporting: None,
            failure: None,
            table: None,
            table_subscription: None,
            keyword_input: None,
            keyword_subscription: None,
            refresh_task: None,
            scroll_handle: ScrollHandle::new(),
        }
    }

    /// Starts the page's own refresh loop. The shell calls this once when the
    /// page is constructed; tests call `refresh_now` directly instead.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        self.refresh_now(cx);
        let weak = cx.entity().downgrade();
        self.refresh_task = Some(cx.spawn(async move |_, cx| loop {
            let Some(this) = weak.upgrade() else {
                break;
            };
            let seconds = this.update(cx, |this, _| {
                this.services
                    .config_snapshot()
                    .settings
                    .auto_refresh
                    .seconds()
            });
            // `Off` still wakes up so the loop can pick up a later settings
            // change; the tick itself skips the read. Re-reading after the wait
            // also skips a refresh when the interval was turned off during it.
            let wait = if seconds <= 0 { 5 } else { seconds as u64 };
            cx.background_executor()
                .timer(Duration::from_secs(wait))
                .await;
            let Some(this) = weak.upgrade() else {
                break;
            };
            let seconds = this.update(cx, |this, _| {
                this.services
                    .config_snapshot()
                    .settings
                    .auto_refresh
                    .seconds()
            });
            if seconds <= 0 {
                continue;
            }
            let paused = this.update(cx, |this, _| this.services.is_paused());
            if paused {
                continue;
            }
            this.update(cx, |this, cx| {
                this.auto_refresh(cx);
            });
        }));
    }

    /// Reads the current filter's first page again. The overview failure signal
    /// calls this before navigating; tests use it to drive one read at a time.
    pub(crate) fn discard_records(&mut self, cx: &mut Context<Self>) {
        self.sources.nav.discard_displayed();
        self.leaving = None;
        self.detail = None;
        self.view = empty_page();
        self.last_read = None;
        self.refresh_now(cx);
    }

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.fixed_clock = false;
        let now = Utc::now().timestamp_millis();
        self.manual_query(now, cx);
    }

    /// Reads the displayed page at an explicit instant. The page clock is fixed
    /// at this instant for later filter changes, so a test can pin it to a
    /// Beijing noon and a filter change never crosses midnight on its own.
    pub fn refresh_at(&mut self, now: i64, cx: &mut Context<Self>) {
        self.fixed_clock = true;
        self.manual_query(now, cx);
    }

    fn manual_query(&mut self, now: i64, cx: &mut Context<Self>) {
        self.now = now;
        let read = self.sources.nav.query(self.filters.clone(), now);
        self.start_read(read, false, cx);
    }

    fn can_auto_refresh(&self, cx: &App) -> bool {
        if self.detail.is_some() || self.leaving.is_some() || self.query != QueryState::Idle {
            return false;
        }
        if self.sources.nav.has_loaded_earlier() {
            return false;
        }
        let Some(table) = &self.table else {
            return false;
        };
        table
            .read(cx)
            .vertical_scroll_handle
            .0
            .borrow()
            .base_handle
            .offset()
            .y
            == px(0.)
    }

    fn auto_refresh(&mut self, cx: &mut Context<Self>) {
        if !self.can_auto_refresh(cx) {
            return;
        }
        let now = if self.fixed_clock {
            self.now
        } else {
            Utc::now().timestamp_millis()
        };
        self.now = now;
        let Some(read) = self.sources.nav.refresh(now) else {
            return;
        };
        self.start_read(read, true, cx);
    }

    pub(crate) fn locate(
        &mut self,
        id: Option<String>,
        preset: Option<RequestPreset>,
        now: i64,
        cx: &mut Context<Self>,
    ) {
        self.filters.source = Default::default();
        self.filters.range = preset
            .map(|p| Range::from_index(p.range.index()))
            .unwrap_or(Range::All);
        self.filters.result = preset.map(|p| p.result.index()).unwrap_or(0);
        self.filters.model.clear();
        self.filters.keyword = id.clone().unwrap_or_default();
        self.keyword_input = None;
        self.keyword_subscription = None;
        self.locate = Some(id.unwrap_or_default());
        self.preset = preset;
        self.now = now;
        self.query_now(now, cx);
    }

    pub fn apply_preset(&mut self, preset: RequestPreset, cx: &mut Context<Self>) {
        self.preset = Some(preset);
        self.filters.range = Range::from_index(preset.range.index());
        self.filters.result = preset.result.index();
        self.query_now(Utc::now().timestamp_millis(), cx);
    }

    pub fn preset(&self) -> Option<RequestPreset> {
        self.preset
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub(crate) fn sync_source(&mut self, cx: &mut Context<Self>) {
        let next = self.services.request_source();
        if next != self.filters.source {
            self.filters.source = next;
            self.query_now(self.now, cx);
        }
    }

    pub fn filters(&self) -> &RequestFilters {
        &self.filters
    }

    pub fn rows(&self) -> &[RequestRow] {
        self.sources.nav.rows()
    }

    pub fn kpi_cards(&self) -> Vec<MetricCard> {
        self.view.summary.diagnostics()
    }

    pub(crate) fn apply_import(&mut self, filters: bool, cx: &mut Context<Self>) {
        let settings = self.services.config_snapshot().settings;
        self.chart_open = !settings.request_chart_collapsed.unwrap_or(false);
        self.model_speeds_open = !settings.request_model_speeds_collapsed.unwrap_or(true);
        if filters {
            self.filters.range = Range::from_index(settings.request_range.index());
            self.filters.result = settings.request_result.index();
            self.preset = None;
            self.locate = None;
            self.query_now(self.now, cx);
        }
        cx.notify();
    }

    pub fn chart_open(&self) -> bool {
        self.chart_open
    }

    pub fn model_speeds_open(&self) -> bool {
        self.model_speeds_open
    }

    pub fn toggle_chart(&mut self, cx: &mut Context<Self>) {
        self.chart_open = !self.chart_open;
        let mut config = self.services.config_snapshot();
        config.settings.request_chart_collapsed = Some(!self.chart_open);
        if let Err(error) = self.services.save_config(&config) {
            self.notice = Some(format!("图表已切换，本次选择未保存。{error}"));
        }
        cx.notify();
    }

    pub fn toggle_model_speeds(&mut self, cx: &mut Context<Self>) {
        self.model_speeds_open = !self.model_speeds_open;
        let mut config = self.services.config_snapshot();
        config.settings.request_model_speeds_collapsed = Some(!self.model_speeds_open);
        if let Err(error) = self.services.save_config(&config) {
            self.notice = Some(format!("按模型表已切换，本次选择未保存。{error}"));
        }
        cx.notify();
    }

    pub fn detail_request_id(&self) -> Option<&str> {
        self.detail
            .as_ref()
            .and_then(|detail| detail.read.row.request_id.as_deref())
    }

    pub fn detail_log_text(&self) -> Option<String> {
        self.detail
            .as_ref()
            .and_then(|detail| detail.logs.as_ref())
            .map(|logs| logs.lines.join("\n"))
    }

    pub fn detail_log_message(&self) -> Option<&str> {
        self.detail
            .as_ref()
            .and_then(|detail| detail.logs.as_ref())
            .map(|logs| logs.message.as_str())
    }

    pub fn detail_logs_loading(&self) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|detail| detail.logs_read.is_some())
    }

    pub fn detail_diagnostic_text(&self, cx: &App) -> Option<String> {
        let diagnostic = self.detail.as_ref()?.diagnostic.clone();
        Some(diagnostic.read(cx).text().to_string())
    }

    /// Exports every request of the displayed filter, not only the loaded page.
    /// The read and the write run off the UI thread; the status line reports the
    /// real count or the reason the export was refused.
    pub fn export_csv(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.exporting {
            job.cancel();
            cx.notify();
            return;
        }
        let Some((filters, now)) = self.sources.nav.export_snapshot() else {
            self.notice = Some("请等待当前筛选查询成功后再导出".to_string());
            cx.notify();
            return;
        };
        let cancel = crate::app::components::export_job(cx);
        self.exporting = Some(cancel.clone());
        self.notice = None;
        let ledger = self.sources.ledger.clone();
        let path = crate::config::usage_export_path(
            &self.services.config_snapshot(),
            &self.services.paths.instance_dir,
        )
        .with_file_name("requests.csv");
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_spawn(async move {
                    let rows = export_request_rows_with_cancel(&ledger, &filters, now, &cancel)?;
                    export_requests_csv_with_cancel(&rows, &path, &cancel)
                })
                .await;
            this.update(cx, |this, cx| {
                this.exporting = None;
                this.notice = Some(match outcome {
                    Ok(message) => message,
                    Err(reason) => reason.to_string(),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn set_range(&mut self, range: Range, cx: &mut Context<Self>) {
        if self.filters.range == range {
            return;
        }
        self.filters.range = range;
        self.query_now(self.now, cx);
    }

    pub fn set_result(&mut self, result: RequestResult, cx: &mut Context<Self>) {
        if self.filters.result == result.index() {
            return;
        }
        self.filters.result = result.index();
        self.query_now(self.now, cx);
    }

    pub fn set_model_filter(&mut self, model: Option<&str>, cx: &mut Context<Self>) {
        let next = model.unwrap_or_default().to_string();
        if self.filters.model == next {
            return;
        }
        self.filters.model = next;
        self.query_now(self.now, cx);
    }

    pub fn set_keyword_filter(&mut self, keyword: &str, cx: &mut Context<Self>) {
        if self.filters.keyword == keyword {
            return;
        }
        self.filters.keyword = keyword.to_string();
        self.query_now(self.now, cx);
    }

    pub fn open_detail(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(read) = self.sources.nav.open_detail(key) else {
            return;
        };
        let request_id = read.row.request_id.clone();
        let copy = request_id.as_ref().map(|request_id| {
            cx.new(|cx| {
                CopyButton::new("requests-detail-copy", request_id.clone(), cx).named("复制请求 ID")
            })
        });
        let read = Arc::new(read);
        self.leaving = None;
        self.detail = Some(DetailState {
            technical_open: false,
            logs_open: false,
            scroll: ScrollHandle::new(),
            opened: std::time::Instant::now(),
            read: Arc::clone(&read),
            logs: None,
            logs_read: None,
            captured: Default::default(),
            diagnostic: cx.new(|cx| {
                CopyButton::new(
                    "copy-request-diagnostic",
                    diagnostic_report(&read.row, None),
                    cx,
                )
                .diagnostic("复制诊断信息")
            }),
            copy,
        });
        self.start_detail_log_read(read, cx);
        cx.notify();
    }

    pub fn reread_detail_logs(&mut self, cx: &mut Context<Self>) {
        let Some(read) = self.detail.as_ref().map(|detail| Arc::clone(&detail.read)) else {
            return;
        };
        self.start_detail_log_read(read, cx);
    }

    fn start_detail_log_read(&mut self, read: Arc<RequestDetailRead>, cx: &mut Context<Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if !self.sources.nav.accepts_detail(&read)
            || !Arc::ptr_eq(&detail.read, &read)
            || detail.logs_read.is_some()
        {
            return;
        }
        let request_id = read.row.request_id.clone();
        if !request_id_is_linkable(request_id.as_deref()) {
            let logs =
                read_request_logs(&self.sources.history_log, request_id.as_deref(), self.now);
            detail.diagnostic.update(cx, |button, cx| {
                button.set_text(diagnostic_report(&read.row, Some(&logs)), cx)
            });
            detail.logs = Some(logs);
            cx.notify();
            return;
        }
        let operation = Arc::new(());
        detail.logs_read = Some(operation.clone());
        if let Some(previous) = detail.logs.as_ref() {
            detail.logs = Some(previous.as_previous_loading());
        }
        let diagnostic = detail.diagnostic.clone();
        let display = detail.logs.clone();
        diagnostic.update(cx, |button, cx| {
            button.set_text(diagnostic_report(&read.row, display.as_ref()), cx)
        });
        let log = self.sources.history_log.clone();
        let now = self.now;
        cx.spawn(async move |this, cx| {
            let logs = cx
                .background_spawn(
                    async move { read_request_logs(&log, request_id.as_deref(), now) },
                )
                .await;
            this.update(cx, |this, cx| {
                this.apply_detail_logs(&read, &operation, logs, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn close_detail(&mut self, cx: &mut Context<Self>) {
        self.sources.nav.close_detail();
        self.hide_capture(cx);
        self.leaving = self
            .detail
            .take()
            .map(|detail| (cx.background_executor().now(), detail));
        if let Some((started, _)) = &self.leaving {
            let started = *started;
            let timer = cx
                .background_executor()
                .timer(Duration::from_millis(Drawer::EXIT_MS));
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |page, cx| {
                    if page
                        .leaving
                        .as_ref()
                        .is_some_and(|(start, _)| *start == started)
                    {
                        page.leaving = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        if let Some(table) = &self.table {
            table.update(cx, |table, cx| table.clear_selection(cx));
        }
        cx.notify();
    }

    fn query_now(&mut self, now: i64, cx: &mut Context<Self>) {
        self.now = now;
        let read = self.sources.nav.query(self.filters.clone(), now);
        self.start_read(read, false, cx);
    }

    fn start_read(&mut self, read: RequestRead, silent: bool, cx: &mut Context<Self>) {
        self.manual_refresh = false;
        self.query = QueryState::Loading { silent };
        if self.exporting.is_none() {
            self.notice = None;
        }
        self.failure = None;
        let ledger = self.sources.ledger.clone();
        let read_for_load = read.clone();
        cx.spawn(async move |this, cx| {
            let page = cx
                .background_spawn(async move { read_for_load.load(&ledger) })
                .await;
            this.update(cx, |this, cx| this.finish_read(&read, page, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_read(&mut self, read: &RequestRead, page: RequestPage, cx: &mut Context<Self>) {
        let Some(outcome) = self.sources.nav.finish(read, page) else {
            return;
        };
        self.manual_refresh = false;
        self.query = QueryState::Idle;
        match outcome {
            RequestReadOutcome::Replaced { reset_scroll } => {
                self.last_read = Some(chrono::Local::now().format("%H:%M:%S").to_string());
                self.failure = None;
                self.sync_page(cx);
                if reset_scroll {
                    self.scroll_handle.set_offset(point(px(0.), px(0.)));
                    if let Some(table) = &self.table {
                        table.update(cx, |table, cx| table.scroll_to_row(0, cx));
                    }
                }
                if self.sources.nav.selected_request().is_none() {
                    self.detail = None;
                }
                if let Some(target) = self.locate.take() {
                    let rows = self.sources.nav.rows();
                    let key = if target.is_empty() {
                        if rows.len() == 1 {
                            Some(rows[0].key.clone())
                        } else {
                            None
                        }
                    } else {
                        rows.iter()
                            .find(|row| row.request_id.as_deref() == Some(&target))
                            .map(|r| r.key.clone())
                    };
                    if let Some(key) = key {
                        self.open_detail(&key, cx);
                    } else if !target.is_empty() {
                        self.notice = Some("未找到对应请求，记录可能已清理".into());
                    }
                }
            }
            RequestReadOutcome::Appended { .. } => {
                self.failure = None;
                self.sync_page(cx);
            }
            RequestReadOutcome::HistoryEnd => {
                self.failure = None;
                self.sync_page(cx);
            }
            RequestReadOutcome::Failed(message) => {
                self.query = QueryState::Failed;
                self.failure = Some(message);
            }
        }
        cx.notify();
    }

    fn apply_detail_logs(
        &mut self,
        read: &Arc<RequestDetailRead>,
        operation: &Arc<()>,
        logs: RequestLogs,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if !self.sources.nav.accepts_detail(read)
            || !Arc::ptr_eq(&detail.read, read)
            || !detail
                .logs_read
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, operation))
        {
            // The drawer closed or moved to another request after this read
            // started; the old request's events are dropped.
            return;
        }
        detail.logs_read = None;
        let previous = detail.logs.clone();
        let display = if logs.state == crate::usage::RequestLogsState::Failed {
            previous
                .map(|previous| previous.as_previous_after_failure(&logs.message))
                .or(Some(logs))
        } else {
            Some(logs)
        };
        detail.diagnostic.update(cx, |button, cx| {
            button.set_text(diagnostic_report(&read.row, display.as_ref()), cx)
        });
        detail.logs = display;
        cx.notify();
    }

    fn sync_page(&mut self, cx: &mut Context<Self>) {
        if let Some(page) = self.sources.nav.current_page() {
            self.view = page.clone();
        }
        let rows = self.sources.nav.rows().to_vec();
        if let Some(table) = &self.table {
            table.update(cx, |table, _| {
                table.delegate_mut().now = self.now;
                if table.delegate().order.is_some() || table.delegate().rows != rows {
                    table.delegate_mut().rows = rows;
                    table.delegate_mut().sort();
                }
                table.delegate_mut().load_more_revision.set(None);
            });
        }
    }

    fn ensure_keyword_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.keyword_input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索请求 ID、模型或错误")
                .default_value(self.filters.keyword.clone())
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && !input.read(cx).is_composing() {
                    let keyword = input.read(cx).value().to_string();
                    this.set_keyword_filter(&keyword, cx);
                }
            });
        self.keyword_input = Some(input);
        self.keyword_subscription = Some(subscription);
    }

    fn ensure_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let width = window.viewport_size().width;
        let summary_width = (width < theme::metric(cx, 840., 840.)).then(|| {
            let rail = if width < px(theme::SIDEBAR_COLLAPSE_WIDTH) {
                theme::metric(cx, theme::SIDEBAR_ICON_WIDTH, theme::SIDEBAR_ICON_WIDTH)
            } else {
                theme::metric(cx, 256., 256.)
            };
            (width - rail - theme::metric(cx, 104., 86.)).max(px(225.))
        });
        if self.table.is_none() {
            let delegate = RequestsTableDelegate {
                summary_width,
                now: self.now,
                order: None,
                rows: self.sources.nav.rows().to_vec(),
                page: Some(cx.entity().downgrade()),
                load_more_revision: std::cell::Cell::new(None),
            };
            let table = cx.new(|cx| {
                TableState::new(delegate, window, cx)
                    .row_selectable(true)
                    .col_selectable(false)
                    .sortable(false)
                    .col_movable(false)
                    .col_resizable(false)
            });
            let subscription =
                cx.subscribe_in(&table, window, |this, table, event: &TableEvent, _, cx| {
                    if let TableEvent::SelectRow(row_ix) = event {
                        if let Some(key) = table
                            .read(cx)
                            .delegate()
                            .rows
                            .get(*row_ix)
                            .map(|row| row.key.clone())
                        {
                            this.open_detail(&key, cx);
                        }
                    }
                });
            self.table = Some(table);
            self.table_subscription = Some(subscription);
        }
        let rows = self.sources.nav.rows().to_vec();
        if let Some(table) = &self.table {
            table.update(cx, |table, cx| {
                table.delegate_mut().now = self.now;
                if table.delegate().summary_width != summary_width {
                    table.delegate_mut().summary_width = summary_width;
                    table.refresh(cx);
                }
                if table.delegate().order.is_some() || table.delegate().rows != rows {
                    table.delegate_mut().rows = rows;
                    table.delegate_mut().sort();
                }
                table.delegate_mut().load_more_revision.set(None);
            });
        }
    }

    fn refresh_action(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        refresh_button(id, "请求列表", self.manual_refresh, cx)
            .disabled(matches!(self.query, QueryState::Loading { .. }) && !self.manual_refresh)
            .on_click(cx.listener(|page, _, _, cx| {
                page.refresh_now(cx);
                page.manual_refresh = matches!(page.query, QueryState::Loading { .. });
            }))
    }

    fn kpi_row(&self, narrow: bool) -> AnyElement {
        let cards = self.view.summary.diagnostics();
        div()
            .id("requests-kpis")
            .test_support()
            .grid()
            .grid_cols(if narrow { 6 } else { 5 })
            .gap_1()
            .w_full()
            .children(cards.into_iter().enumerate().map(|(index, card)| {
                let key = ["requests", "failed", "duration", "first-token", "speed"][index.min(4)];
                div()
                    .min_w_0()
                    .when(narrow, |cell| cell.col_span(if index < 3 { 2 } else { 3 }))
                    .child(KpiCard::new(format!("requests-kpi-{key}"), card))
            }))
            .into_any_element()
    }

    fn analysis_card(&self, narrow: bool, short: bool, cx: &mut Context<Self>) -> AnyElement {
        let chart_open = self.chart_open;
        let speeds_open = self.model_speeds_open;
        let state_label = if chart_open { "已展开" } else { "已收起" };
        let speeds_state_label = if speeds_open {
            "已展开"
        } else {
            "已收起"
        };
        let chart_toggle = icon_button(
            "requests-chart-toggle",
            if chart_open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            },
            if chart_open {
                "收起请求趋势图"
            } else {
                "展开请求趋势图"
            },
        )
        .on_click(cx.listener(|page, _, _, cx| page.toggle_chart(cx)));
        let speeds_toggle = Button::new("requests-model-speeds-toggle")
            .ghost()
            .compact()
            .icon(if speeds_open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .label("按模型对比")
            .accessibility_label(if speeds_open {
                "收起按模型表"
            } else {
                "展开按模型表"
            })
            .on_click(cx.listener(|page, _, _, cx| page.toggle_model_speeds(cx)));
        let header_controls = h_flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .id("requests-model-speeds-state")
                    .test_support()
                    .aria_label(speeds_state_label)
                    .child(speeds_toggle),
            )
            .child(
                div()
                    .id("requests-chart-state")
                    .test_support()
                    .aria_label(state_label)
                    .child(chart_toggle),
            );
        let mut card =
            SectionCard::new("requests-analysis", "请求分析").header_right(header_controls);
        if chart_open {
            card = card.child(self.chart_body(narrow, short, cx));
        }
        if speeds_open {
            card = card.child(self.model_speeds(narrow, cx));
        }
        card.into_any_element()
    }

    fn chart_body(&self, narrow: bool, short: bool, cx: &mut Context<Self>) -> AnyElement {
        // 保留全天的横轴，尚未到来的时段不绘制、不参与悬停读数。
        let points = &self.view.chart.points;
        let samples = points
            .iter()
            .map_while(|point| point.request_count.map(|n| (point.label.clone(), n)))
            .collect::<Vec<_>>();
        let series_color = cx.theme().chart_2;
        let mut body = v_flex()
            .id("requests-chart-body")
            .test_support()
            .aria_label("已展开")
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().size(px(7.)).rounded_full().bg(series_color))
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(cx.theme().foreground)
                            .id("requests-trend-title")
                            .test_support()
                            .aria_label("请求趋势")
                            .child("请求趋势 · 所选范围"),
                    ),
            );
        if samples.is_empty() {
            body = body.child(
                div()
                    .h(px(140.))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("所选范围没有趋势数据。"),
            );
        } else {
            // Count ticks must be integers. A spline can dip below zero beside a lone request.
            let peak = samples
                .iter()
                .map(|(_, n)| *n)
                .max()
                .unwrap_or_default()
                .max(1) as u64;
            let intervals = peak.min(4);
            let step = peak.div_ceil(intervals);
            let upper = step * intervals;
            body = body.child(
                div()
                    .id("requests-chart-chart")
                    .test_support()
                    .aria_label(format!("请求数，0 到 {upper}，每格 {step} 次"))
                    .h(px(if short { 84. } else { 120. }))
                    .w_full()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background.opacity(0.45))
                    .p_2()
                    .child(
                        AreaChart::new(samples)
                            .point_count(points.len())
                            .id("requests-chart-bars")
                            .accessibility_label("所选范围请求趋势")
                            .x(|(label, _)| SharedString::from(label.clone()))
                            .y(|(_, n)| *n as f64)
                            .name("请求数")
                            .stroke(series_color)
                            .fill(linear_gradient(
                                0.,
                                linear_color_stop(series_color.opacity(0.32), 0.),
                                linear_color_stop(series_color.opacity(0.02), 1.),
                            ))
                            .linear()
                            .y_domain(0., upper as f64)
                            .y_padding(0., 0.)
                            .y_tick_count(intervals as usize + 1)
                            .y_tick_format(|value| format!("{value:.0}"))
                            .grid(true)
                            .y_axis(true)
                            .x_tick_count(if narrow { 3 } else { 6 })
                            .appear(false),
                    ),
            );
        }
        body.into_any_element()
    }

    fn model_speeds(&self, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        let speeds = self.view.model_speeds.clone();
        let mut section = v_flex()
            .id("requests-model-speeds")
            .test_support()
            .w_full()
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("按模型 · 输出速度（整次平均）"),
            );
        let mono = cx.theme().mono_font_family.clone();
        if speeds.is_empty() {
            section = section.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("所选范围没有按模型的速度数据。"),
            );
        } else if narrow {
            for (index, speed) in speeds.into_iter().enumerate() {
                let totals = format!("请求 {} · 输出 {} Token", speed.requests, speed.output);
                let speed_text = if matches!(speed.speed.as_str(), "暂无" | "—" | "-") {
                    speed.speed.clone()
                } else {
                    format!("{} tokens/s", speed.speed)
                };
                let rate = format!(
                    "输出速度（整次平均） {speed_text} · 首字耗时 {}",
                    speed.first_token
                );
                section = section.child(
                    v_flex()
                        .id(format!("requests-model-speed-{index}"))
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .py_2()
                        .gap_1()
                        .border_t_1()
                        .border_color(cx.theme().table_row_border)
                        .child(div().text_sm().font_medium().truncate().child(speed.model))
                        .child(
                            v_flex()
                                .id(format!("requests-model-readings-{index}"))
                                .test_support()
                                .aria_label(format!("{totals} · {rate}"))
                                .w_full()
                                .text_xs()
                                .font_family(mono.clone())
                                .child(totals)
                                .child(rate),
                        ),
                );
            }
        } else {
            section = section.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(div().flex_1().child("模型"))
                    .child(div().w(px(64.)).text_right().child("请求"))
                    .child(div().w(px(96.)).text_right().child("输出 Token"))
                    .child(div().w(px(136.)).text_right().child("输出速度（整次平均）"))
                    .child(div().w(px(90.)).text_right().child("首字耗时")),
            );
            section = section.children(speeds.into_iter().enumerate().map(
                |(index, speed): (usize, ModelSpeed)| {
                    h_flex()
                        .id(format!("requests-model-speed-{index}"))
                        .test_support()
                        .w_full()
                        .gap_2()
                        .px_2()
                        .py(px(6.))
                        .text_sm()
                        .border_t_1()
                        .border_color(cx.theme().table_row_border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_medium()
                                .child(speed.model),
                        )
                        .child(
                            div()
                                .w(px(64.))
                                .text_right()
                                .font_family(mono.clone())
                                .text_xs()
                                .child(speed.requests),
                        )
                        .child(
                            div()
                                .w(px(96.))
                                .text_right()
                                .font_family(mono.clone())
                                .text_xs()
                                .child(speed.output),
                        )
                        .child(
                            div()
                                .w(px(136.))
                                .text_right()
                                .font_family(mono.clone())
                                .text_xs()
                                // 速度只是读数，颜色留给状态语义（#240）。
                                .text_color(cx.theme().foreground)
                                .child(speed.speed),
                        )
                        .child(
                            div()
                                .w(px(90.))
                                .text_right()
                                .font_family(mono.clone())
                                .text_xs()
                                .child(speed.first_token),
                        )
                },
            ));
        }
        section.into_any_element()
    }

    fn table_card(&self, covered: bool, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.sources.nav.rows();
        let status_text = format!("已加载 {} 条", rows.len());
        let loading_earlier = self.sources.nav.loading_earlier();
        let state_label = if self.query == QueryState::Failed && self.displayed_revision().is_none()
        {
            "读取失败"
        } else {
            state_label(loading_earlier, &self.query)
        };
        let state_color = if self.query == QueryState::Failed {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        let weak = cx.entity().downgrade();
        let retry = crate::app::components::retry_button(
            "requests-retry",
            "重试读取请求列表",
            move |_, _, cx| {
                if let Some(this) = weak.upgrade() {
                    this.update(cx, |this, cx| this.retry_now(cx));
                }
            },
        );
        let scope_summary = {
            let result_label = RequestResult::from_index(self.filters.result).label();
            let mut parts = vec![
                self.filters.range.label().to_string(),
                self.filters.source.label().to_string(),
                result_label.to_string(),
            ];
            let model = self.filters.model.trim();
            if !model.is_empty() {
                parts.push(format!("模型 {model}"));
            }
            let keyword = self.filters.keyword.trim();
            if !keyword.is_empty() {
                parts.push(format!("关键词「{keyword}」"));
            }
            parts.join(" · ")
        };
        let table_header_right = h_flex()
            .flex_wrap()
            .min_w_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("requests-table-scope")
                    .test_support()
                    .aria_label(format!("当前筛选范围：{scope_summary}"))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(scope_summary),
            )
            .child(
                div()
                    .id("requests-status")
                    .test_support()
                    .aria_label(status_text.clone())
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(status_text),
            )
            .child(
                div()
                    .id("requests-state")
                    .test_support()
                    .aria_label(state_label)
                    .text_xs()
                    .text_color(state_color)
                    .when(!state_label.is_empty() && state_label != "空闲", |line| {
                        line.child(
                            match self
                                .last_read
                                .as_ref()
                                .filter(|_| self.query == QueryState::Failed)
                            {
                                Some(at) => format!("{state_label} · {at}"),
                                None => state_label.to_owned(),
                            },
                        )
                    }),
            )
            .when(self.query == QueryState::Failed, |this| this.child(retry));
        let mut card = SectionCard::new("requests-table-card", "请求列表")
            .header_right(table_header_right)
            .when_some(self.failure.clone(), |this, failure| {
                this.child(
                    div()
                        .id("requests-failure")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(failure),
                )
            })
            .when(
                !rows.is_empty()
                    && !self.view.message.is_empty()
                    && self.view.coverage != Coverage::Complete,
                |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(self.view.message.clone()),
                    )
                },
            );
        if rows.is_empty() {
            if matches!(self.query, QueryState::Loading { .. }) {
                card = card.child(crate::app::components::state_view::skeleton_loading(
                    "requests-loading",
                    "正在读取请求记录…",
                    cx,
                ));
            } else if self.query == QueryState::Idle {
                card = card.child(self.empty_state(cx));
            }
        } else if let Some(table) = &self.table {
            let outer = self.scroll_handle.clone();
            let table_for_canvas = table.clone();
            card = card.child(
                div()
                    .id("requests-table")
                    .test_support()
                    .relative()
                    .h(px(320.))
                    .w_full()
                    .child(
                        gpui_kit::canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, cx| {
                                // A covered table must never forward scroll to the page,
                                // even before the drawer panel has finished sliding in.
                                if covered {
                                    return;
                                }
                                let view = window.current_view();
                                let inner = table_for_canvas
                                    .read(cx)
                                    .vertical_scroll_handle
                                    .0
                                    .borrow()
                                    .base_handle
                                    .clone();
                                let outer = outer.clone();
                                window.on_mouse_event(
                                    move |event: &ScrollEvent, phase, window, cx| {
                                        if !phase.capture() || !hitbox.should_handle_scroll(window)
                                        {
                                            return;
                                        }
                                        let delta = event.delta.pixel_delta(window.line_height());
                                        if let Some(offset) = table_wheel_handoff(
                                            inner.bounds(),
                                            inner.offset(),
                                            inner.max_offset(),
                                            outer.offset(),
                                            outer.max_offset(),
                                            event.position,
                                            delta,
                                        ) {
                                            outer.set_offset(offset);
                                            cx.notify(view);
                                            cx.stop_propagation();
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        DataTable::new(table)
                            .stripe(false)
                            .bordered(false)
                            .scroll_bounce(false)
                            .with_size(ComponentSize::Size(
                                if table.read(cx).delegate().summary_width.is_some() {
                                    theme::metric(cx, 60., 54.)
                                } else {
                                    px(34.)
                                },
                            ))
                            .header_row_height(px(32.))
                            .accessibility_label("请求列表"),
                    ),
            );
        }
        card = card.child(self.pagination(cx));
        card.into_any_element()
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        let weak = cx.entity().downgrade();
        let expand_weak = weak.clone();
        let expand = Button::new("requests-empty-expand")
            .small()
            .label("扩大时间范围")
            .on_click(move |_, _, cx| {
                if let Some(this) = expand_weak.upgrade() {
                    this.update(cx, |this, cx| this.expand_range(cx));
                }
            })
            .secondary();
        let refresh = self.refresh_action("requests-empty-refresh", cx);
        let mut message = if self.view.message.is_empty() {
            "所选范围没有请求记录。".to_string()
        } else {
            self.view.message.clone()
        };
        let kind = if self.query == QueryState::Failed {
            crate::app::components::state_view::EmptyKind::Failed
        } else if !self.filters.keyword.trim().is_empty()
            || !self.filters.model.trim().is_empty()
            || self.filters.result != RequestResult::All.index()
        {
            crate::app::components::state_view::EmptyKind::NoMatch
        } else {
            crate::app::components::state_view::EmptyKind::NoData
        };
        let filtered = matches!(kind, crate::app::components::state_view::EmptyKind::NoMatch);
        if filtered {
            message = "没有符合当前条件的请求。可清除筛选后再试。".into();
        } else if self.view.coverage == Coverage::Empty {
            message = "暂无请求。请在总览复制模型 API 地址，配置客户端并发送一次请求。".into();
        }
        crate::app::components::state_view::empty_state(
            "requests-empty",
            "空态",
            kind,
            message,
            Some(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .when(filtered, |actions| {
                        actions.child(
                            Button::new("requests-empty-clear")
                                .small()
                                .label("清除筛选")
                                .on_click(cx.listener(|p, _, w, cx| p.clear_filters(w, cx))),
                        )
                    })
                    .when(self.filters.range != Range::All, |actions| {
                        actions.child(expand)
                    })
                    .child(refresh)
                    .into_any_element(),
            ),
            cx,
        )
    }

    fn expand_range(&mut self, cx: &mut Context<Self>) {
        self.filters.range = Range::All;
        self.query_now(self.now, cx);
    }

    fn can_load_earlier(&self) -> bool {
        self.query == QueryState::Idle && self.sources.nav.can_append()
    }

    fn displayed_revision(&self) -> Option<u64> {
        self.sources.nav.displayed_revision()
    }

    fn retry_now(&mut self, cx: &mut Context<Self>) {
        let Some(read) = self.sources.nav.retry() else {
            return;
        };
        self.start_read(read, false, cx);
    }

    fn load_earlier_from_scroll(&mut self, cx: &mut Context<Self>) {
        if !self.can_load_earlier() {
            return;
        }
        if let Some(read) = self.sources.nav.append() {
            self.start_read(read, false, cx);
        }
    }

    fn pagination(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.sources.nav.rows().len();
        let loading_earlier = self.sources.nav.loading_earlier();
        let footer_state = footer_state(
            rows,
            loading_earlier,
            &self.query,
            self.sources.nav.can_append(),
        );
        let show = rows > 0;
        // The empty state keeps only 「扩大时间范围 / 刷新」. The footer element
        // stays addressable for tests but renders no children, so it is invisible
        // and takes zero height instead of reserving a row with `.invisible()`.
        div()
            .id("requests-pagination")
            .test_support()
            .w_full()
            .when(show, |this| {
                this.child(
                    h_flex().h(px(20.)).items_center().justify_start().child(
                        div()
                            .id("requests-footer-state")
                            .test_support()
                            .aria_label(footer_state)
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(footer_state),
                    ),
                )
            })
            .into_any_element()
    }

    fn detail_logs_header(
        &self,
        detail: &DetailState,
        collapsible: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let label = detail
            .logs
            .as_ref()
            .map(RequestLogs::label)
            .unwrap_or_else(|| "原始日志".into());
        let heading = if collapsible {
            Button::new("request-logs-toggle")
                .ghost()
                .compact()
                .icon(if detail.logs_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .label(label.clone())
                .on_click(cx.listener(|page, _, _, cx| {
                    if let Some(detail) = page.detail.as_mut() {
                        detail.logs_open = !detail.logs_open;
                        cx.notify();
                    }
                }))
                .into_any_element()
        } else {
            div()
                .text_sm()
                .font_medium()
                .child(label.clone())
                .into_any_element()
        };
        let mut header = h_flex()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap_2()
            .child(
                div()
                    .id("requests-drawer-logs-label")
                    .test_support()
                    .aria_label(label)
                    .child(heading),
            );
        let can_reread = request_id_is_linkable(detail.read.row.request_id.as_deref())
            && detail.logs.as_ref().map_or(true, RequestLogs::can_reread);
        if can_reread {
            header = header.child(
                Button::new("requests-detail-logs-reload")
                    .small()
                    .compact()
                    .label(if detail.logs_read.is_some() {
                        "读取中…"
                    } else {
                        "重新读取"
                    })
                    .disabled(detail.logs_read.is_some())
                    .on_click(cx.listener(|page, _, _, cx| {
                        page.reread_detail_logs(cx);
                    }))
                    .secondary(),
            );
        }
        header
    }

    fn drawer(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (detail, id, exit) = if let Some(detail) = &self.detail {
            (detail, "requests-drawer", None)
        } else {
            let (start, detail) = self.leaving.as_ref()?;
            if Drawer::exit_progress(*start, window, cx) >= 1. {
                return None;
            }
            (detail, "requests-drawer-leaving", Some(*start))
        };
        let mut children = vec![detail::content(detail, cx)];
        // 缺失、读取失败、数据损坏及保留上次结果的说明必须始终可见。
        let result = detail.logs.as_ref();
        let collapsible = detail.logs_read.is_none()
            && result.is_some_and(|logs| {
                logs.state == crate::usage::RequestLogsState::Ready && !logs.lines.is_empty()
            });
        let message = result
            .map_or("正在读取关联运行日志…", |logs| {
                logs.message.as_str()
            })
            .to_owned();
        let logs = v_flex().id("requests-drawer-logs").test_support().child(
            v_flex()
                .id("requests-drawer-logs-message")
                .test_support()
                .aria_label(message.clone())
                .gap_2()
                .child(self.detail_logs_header(detail, collapsible, cx))
                .when(!collapsible || detail.logs_open, |body| {
                    body.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(message),
                    )
                    .when_some(
                        result.filter(|logs| !logs.lines.is_empty()),
                        |body, logs| {
                            body.child(
                                div()
                                    .id("request-log-lines")
                                    .test_support()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_sm()
                                    .child(logs.lines.join("\n")),
                            )
                        },
                    )
                }),
        );
        if exit.is_none() {
            if let Some(body) = self.capture_section(detail, cx) {
                children.push(body);
            }
        }
        children.push(logs.into_any_element());
        let weak = cx.entity().downgrade();
        Some(
            Drawer::new(id, "请求详情", &detail.scroll)
                .opened(detail.opened, exit)
                .on_close(move |_, cx| {
                    if let Some(this) = weak.upgrade() {
                        this.update(cx, |this, cx| this.close_detail(cx));
                    }
                })
                .children(children)
                .into_any_element(),
        )
    }
}

fn diagnostic_report(row: &RequestRow, logs: Option<&RequestLogs>) -> String {
    let clean = crate::logs::diagnostic_text;
    let mut report = format!(
        "桌面版 {}\n模型 {}\n请求 ID {}\n结果 {}\nHTTP {}\n错误 {}\n重试 {}",
        env!("CARGO_PKG_VERSION"),
        clean(&row.model),
        clean(row.request_id.as_deref().unwrap_or("未知")),
        clean(&row.result),
        row.http_status.as_deref().unwrap_or("未知"),
        clean(row.error_code.as_deref().unwrap_or("无记录")),
        row.retries
            .as_ref()
            .map(|v| v.len().to_string())
            .unwrap_or_else(|| "未知".into())
    );
    match logs {
        Some(logs) => {
            report.push_str("\n原始日志：");
            report.push_str(&clean(&logs.message));
            for line in &logs.lines {
                report.push('\n');
                report.push_str(&clean(line));
            }
        }
        None => {
            report.push_str("\n原始日志：正在读取关联运行日志…");
        }
    }
    report
}

fn empty_page() -> RequestPage {
    RequestPage {
        rows: Vec::new(),
        earlier: None,
        coverage: Coverage::Empty,
        message: String::new(),
        summary: RequestSummary::default(),
        model_speeds: Vec::new(),
        chart: RequestChart::default(),
        models: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    fn bounds() -> Bounds<Pixels> {
        Bounds::new(point(px(100.), px(200.)), size(px(400.), px(300.)))
    }

    #[test]
    fn top_state_hides_auto_refresh_and_loading_earlier() {
        assert_eq!(state_label(false, &QueryState::Idle), "空闲");
        assert_eq!(
            state_label(false, &QueryState::Loading { silent: false }),
            "查询中…"
        );
        assert_eq!(
            state_label(false, &QueryState::Loading { silent: true }),
            ""
        );
        assert_eq!(state_label(false, &QueryState::Failed), "仍显示上次结果");
        assert_eq!(
            state_label(true, &QueryState::Loading { silent: false }),
            ""
        );
    }

    #[test]
    fn footer_state_derives_from_the_loaded_page_and_loading_state() {
        assert_eq!(footer_state(0, false, &QueryState::Idle, false), "");
        assert_eq!(
            footer_state(60, true, &QueryState::Loading { silent: false }, false),
            "正在加载更早…"
        );
        assert_eq!(
            footer_state(60, false, &QueryState::Loading { silent: false }, true),
            ""
        );
        assert_eq!(footer_state(60, false, &QueryState::Failed, false), "");
        assert_eq!(
            footer_state(60, false, &QueryState::Idle, true),
            "滚动到底部自动加载更早记录"
        );
        assert_eq!(
            footer_state(60, false, &QueryState::Idle, false),
            "已到最早记录"
        );
    }

    #[test]
    fn wheel_handoff_moves_outer_only_at_the_matching_inner_edge() {
        let inside = point(px(200.), px(300.));
        let inner_max = point(px(0.), px(600.));
        let outer_max = point(px(0.), px(200.));
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(0.)),
                inner_max,
                point(px(0.), px(-40.)),
                outer_max,
                inside,
                point(px(0.), px(60.)),
            ),
            Some(point(px(0.), px(0.)))
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(-600.)),
                inner_max,
                point(px(0.), px(-40.)),
                outer_max,
                inside,
                point(px(0.), px(-60.)),
            ),
            Some(point(px(0.), px(-100.)))
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(-600.)),
                inner_max,
                point(px(0.), px(-180.)),
                outer_max,
                inside,
                point(px(0.), px(-60.)),
            ),
            Some(point(px(0.), px(-200.)))
        );
    }

    #[test]
    fn wheel_handoff_leaves_inner_movement_including_a_large_step_to_the_edge() {
        let inside = point(px(200.), px(300.));
        let inner_max = point(px(0.), px(600.));
        let outer_max = point(px(0.), px(200.));
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(0.)),
                inner_max,
                point(px(0.), px(-40.)),
                outer_max,
                inside,
                point(px(0.), px(-6000.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(-600.)),
                inner_max,
                point(px(0.), px(-40.)),
                outer_max,
                inside,
                point(px(0.), px(6000.)),
            ),
            None
        );
    }

    #[test]
    fn wheel_handoff_ignores_horizontal_zero_immobile_outside_and_overscroll() {
        let inside = point(px(200.), px(300.));
        let at_bottom = point(px(0.), px(-600.));
        let inner_max = point(px(0.), px(600.));
        let outer = point(px(-24.), px(-40.));
        let outer_max = point(px(0.), px(200.));
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                outer,
                outer_max,
                inside,
                point(px(30.), px(-30.)),
            ),
            None,
            "正好斜向时不是竖向为主"
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                outer,
                outer_max,
                inside,
                point(px(-80.), px(-20.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                outer,
                outer_max,
                inside,
                point(px(0.), px(0.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                outer,
                outer_max,
                inside,
                point(px(-80.), px(0.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                point(px(0.), px(0.)),
                outer_max,
                inside,
                point(px(0.), px(60.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                point(px(0.), px(-200.)),
                outer_max,
                inside,
                point(px(0.), px(-60.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                at_bottom,
                inner_max,
                outer,
                outer_max,
                point(px(50.), px(300.)),
                point(px(0.), px(-60.)),
            ),
            None
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(0.)),
                point(px(0.), px(0.)),
                outer,
                outer_max,
                inside,
                point(px(0.), px(-60.)),
            ),
            Some(point(px(-24.), px(-100.)))
        );
        assert_eq!(
            table_wheel_handoff(
                bounds(),
                point(px(0.), px(-660.)),
                inner_max,
                outer,
                outer_max,
                inside,
                point(px(0.), px(-60.)),
            ),
            Some(point(px(-24.), px(-100.)))
        );
    }
}

impl Render for RequestsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_keyword_input(window, cx);
        self.ensure_table(window, cx);

        let refresh = self.refresh_action("requests-refresh", cx);
        let export = export_button(
            "requests-export",
            "导出全部筛选结果为 CSV",
            self.exporting.as_ref(),
            self.sources.nav.export_snapshot().is_some(),
            "条",
            cx.listener(|page, _, _, cx| page.export_csv(cx)),
        );
        let narrow = window.viewport_size().width < crate::app::theme::metric(cx, 840., 840.);
        let actions = h_flex()
            .gap_1()
            .flex_wrap()
            .child(self.filter_actions(narrow, cx))
            .child(export)
            .child(refresh);
        let filters = self.filters_card(narrow, cx);
        let kpis = self.kpi_row(narrow);
        let analysis = self.analysis_card(
            narrow,
            window.viewport_size().height < theme::metric(cx, 710., 660.),
            cx,
        );
        // The rendered drawer owns the wheel until its final frame, including exit.
        let drawer = self.drawer(window, cx);
        let table = self.table_card(drawer.is_some(), cx);
        let notice = self.notice.clone();

        let body = v_flex()
            .w_full()
            .gap(theme::section_gap(cx))
            .when_some(notice, |this, notice| {
                this.child(SelectableNotice::new(
                    "requests-notice",
                    notice,
                    cx.theme().muted_foreground,
                ))
            })
            .child(filters)
            .when(
                !self.sources.nav.rows().is_empty()
                    || (self.displayed_revision().is_some()
                        && self.view.coverage == Coverage::Partial),
                |body| {
                    body.child(SectionCard::new("requests-summary", "所选范围").child(kpis))
                        .child(analysis)
                },
            )
            .child(table);
        // The table takes vertical wheel input in capture, before bubble.
        // Register our listener first without taking pointer clicks.
        let shield = drawer.as_ref().map(|_| {
            // During exit the panel still scrolls, even though it no longer
            // occludes pointer events. Forward only the content area's wheel.
            let leaving = self
                .leaving
                .as_ref()
                .map(|(_, detail)| detail.scroll.clone());
            gpui_kit::canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |_, hitbox, window, _| {
                    let view = window.current_view();
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                        if !phase.capture() || !hitbox.should_handle_scroll(window) {
                            return;
                        }
                        if let Some(handle) = leaving
                            .as_ref()
                            .filter(|h| h.bounds().contains(&event.position))
                        {
                            let mut pos = handle.offset();
                            let delta = event.delta.pixel_delta(window.line_height());
                            pos.y =
                                (pos.y + delta.y).clamp(-handle.max_offset().y.max(px(0.)), px(0.));
                            handle.set_offset(pos);
                            cx.notify(view);
                        }
                        cx.stop_propagation();
                    });
                },
            )
            .absolute()
            .inset_0()
            .size_full()
        });
        let mut root = v_flex()
            .id("page-requests")
            .children(shield)
            .test_support()
            .aria_label("请求诊断")
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .px(crate::app::theme::page_margin(cx))
                    .pt_4()
                    .pb_2()
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.6))
                    .child(PageHeader::new("page-requests-header", "请求诊断").actions(actions)),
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
                            .id("page-requests-scroll")
                            .test_support()
                            .size_full()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .px(crate::app::theme::page_margin(cx))
                            .pb_5()
                            .pt_2()
                            .child(body),
                    )
                    .child(crate::app::components::scroll_rail(
                        "page-requests-scroll-rail",
                        &self.scroll_handle,
                    )),
            );
        if let Some(drawer) = drawer {
            root = root.child(drawer);
        }
        root
    }
}
