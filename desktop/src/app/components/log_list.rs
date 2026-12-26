//! Run-log row presentation for the log page (#172).
//!
//! The page owns the live/history/login-round state machines; this component
//! renders one row of each kind. Every row is read-only text with a stable id so a
//! window test can click it to expand the already-sanitized detail.

use chrono::{DateTime, Local};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, IconName, Theme,
};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, AnyElement, App, ClickEvent, Div, Hsla, ParentElement, SharedString, Stateful, Styled,
    Window,
};

use crate::app::theme;
use crate::log_history::HistoryRow;
use crate::login_rounds::LoginRoundRow;
use crate::logstream::{format_log_time, StreamLine};

/// The list delegate and the row must reserve the same space at every zoom.
#[derive(Clone, Copy)]
pub struct RowLayout {
    stacked: bool,
    summary: f32,
    detail: f32,
}

impl RowLayout {
    pub fn new(stacked: bool, cx: &App) -> Self {
        Self {
            stacked,
            summary: if stacked {
                theme::metric(cx, 56., 52.)
            } else {
                theme::metric(cx, 38., 36.)
            }
            .as_f32(),
            detail: theme::metric(cx, 112., 112.).as_f32(),
        }
    }

    pub fn summary_height(self) -> f32 {
        self.summary
    }

    pub fn height(self, expanded: bool) -> f32 {
        self.summary + if expanded { self.detail } else { 0. }
    }
}

/// The semantic colour for a log level.
pub fn level_color(level: &str, theme: &Theme) -> Hsla {
    match level.trim().to_ascii_lowercase().as_str() {
        "error" | "错误" => theme.danger,
        "warn" | "warning" | "警告" => theme.warning,
        "info" | "信息" => theme.foreground,
        "debug" | "调试" => theme.muted_foreground,
        _ => theme.foreground,
    }
}

fn level_label(level: &str) -> &'static str {
    crate::log_history::level_label(level)
}

fn row_shell<F>(
    id: SharedString,
    height: Option<f32>,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
    on_activate: F,
) -> Stateful<Div>
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let focus = window
        .use_keyed_state(format!("{id}-focus"), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let keyboard_focused = super::is_keyboard_focused(&focus, window);
    let row = div()
        .id(id)
        .role(gpui_kit::Role::Button)
        .track_focus(&focus.tab_index(0).tab_stop(true))
        .hover(|d| d.bg(theme.muted.opacity(0.5)))
        .when(keyboard_focused, |d| d.bg(theme.secondary_hover))
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .on_click(move |_: &ClickEvent, window, cx| on_activate(window, cx));
    match height {
        Some(height) => row.h(px(height)),
        None => row,
    }
}

fn summary_row(
    layout: RowLayout,
    time: String,
    level: String,
    level_color: Hsla,
    source: String,
    text: String,
    mono: SharedString,
    theme: &Theme,
) -> Div {
    let metadata = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .text_xs()
        .child(
            div()
                .w(px(108.))
                .flex_shrink_0()
                .whitespace_nowrap()
                .font_family(mono.clone())
                .text_color(theme.muted_foreground)
                .child(time),
        )
        .child(
            div()
                .w(px(36.))
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(level_color)
                .child(level),
        )
        .child(
            div()
                .w(px(48.))
                .flex_shrink_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(source),
        );
    div()
        .flex()
        .when(layout.stacked, |r| {
            r.flex_col().justify_center().gap_1().px_1()
        })
        .when(!layout.stacked, |r| {
            r.flex_row().items_center().gap_3().px_3()
        })
        .w_full()
        .min_w_0()
        .h(px(layout.summary))
        .flex_shrink_0()
        .border_b_1()
        .border_color(theme.border)
        .child(metadata)
        .child(
            div()
                .when(!layout.stacked, |text| text.flex_1())
                .when(layout.stacked, |text| text.w_full())
                .min_w_0()
                .truncate()
                .font_family(mono)
                .text_xs()
                .text_color(theme.foreground)
                .child(text),
        )
}

fn detail_body(
    layout: RowLayout,
    id: SharedString,
    detail: String,
    mono: SharedString,
    theme: &Theme,
) -> AnyElement {
    div()
        .id(id)
        .test_support()
        .aria_label(detail.clone())
        .h(px(layout.detail))
        .w_full()
        .min_w_0()
        .overflow_y_scroll()
        .bg(theme.background.opacity(0.6))
        .rounded_md()
        .pt_2()
        .px_3()
        .pb_2()
        .font_family(mono)
        .text_xs()
        .text_color(theme.foreground)
        .child(detail)
        .into_any_element()
}

/// Renders one live tail row. The caller supplies the click handler because it
/// owns the expanded-row state.
pub fn render_live_row<F>(
    layout: RowLayout,
    line: &StreamLine,
    now: DateTime<Local>,
    expanded: bool,
    mono: SharedString,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
    on_activate: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + Clone + 'static,
{
    let time = format_log_time(line.entry.at, now);
    let level = level_label(&line.entry.level);
    let label = SharedString::from(format!("{} {} {}", time.label, level, line.entry.text));
    let offset = line.id.offset;
    let mut row = row_shell(
        format!("logs-live-row-{offset}").into(),
        Some(layout.height(expanded)),
        theme,
        window,
        cx,
        on_activate,
    )
    .child(summary_row(
        layout,
        time.label,
        level.to_string(),
        level_color(&line.entry.level, theme),
        "本机".to_string(),
        line.entry.text.clone(),
        mono.clone(),
        theme,
    ));
    if expanded {
        row = row.child(detail_body(
            layout,
            format!("logs-live-detail-{offset}").into(),
            line.detail.clone(),
            mono,
            theme,
        ));
    }
    row.test_support().aria_label(label).into_any_element()
}

/// Renders one history row.
pub fn render_history_row<F>(
    layout: RowLayout,
    row: &HistoryRow,
    now: DateTime<Local>,
    expanded: bool,
    mono: SharedString,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
    on_activate: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + Clone + 'static,
{
    let time = format_log_time(row.at, now);
    let label = SharedString::from(format!(
        "{} {} {} {}",
        time.label, row.level, row.source, row.text
    ));
    let mut shell = row_shell(
        format!("logs-history-row-{}", row.key).into(),
        None,
        theme,
        window,
        cx,
        on_activate,
    )
    .child(summary_row(
        layout,
        time.label,
        row.level.clone(),
        level_color(&row.level, theme),
        row.source.clone(),
        row.text.clone(),
        mono.clone(),
        theme,
    ));
    if expanded {
        shell = shell.child(
            div()
                .id(format!("logs-history-detail-{}", row.key))
                .test_support()
                .aria_label(row.detail.clone())
                .w_full()
                .min_w_0()
                .px_3()
                .bg(theme.background.opacity(0.6))
                .rounded_md()
                .pt_2()
                .pb_3()
                .font_family(mono)
                .text_xs()
                .text_color(theme.foreground)
                .child(row.detail.clone()),
        );
    }
    shell.test_support().aria_label(label).into_any_element()
}

/// Renders one read-only UM login-round row.
pub fn render_round_row<F>(
    row: &LoginRoundRow,
    expanded: bool,
    mono: SharedString,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
    on_activate: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + Clone + 'static,
{
    let reason = crate::login_rounds::reason_label(&row.reason);
    let browser_failure = crate::account::browser_launch_failure_reason(&row.reason);
    let state_color = if browser_failure.is_some() {
        theme.muted_foreground
    } else {
        theme::tone_color(row.state_tone, theme)
    };
    let label = SharedString::from(format!(
        "第 {} 轮 {} {} {} {}",
        row.round, row.state, row.trigger, row.outcome, row.reason
    ));
    let mut shell = row_shell(
        format!("logs-rounds-row-{}", row.key).into(),
        None,
        theme,
        window,
        cx,
        on_activate,
    )
    .child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .child(
                gpui_kit::component::Icon::from(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(14.)),
            )
            .w_full()
            .min_w_0()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .w(px(156.))
                    .flex_shrink_0()
                    .font_family(mono.clone())
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(row.at.clone()),
            )
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .text_xs()
                    .child(format!("第 {} 轮", row.round)),
            )
            .child(
                div()
                    .w(px(56.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(state_color)
                    .child(row.state.clone()),
            )
            .child(
                div()
                    .w(px(72.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(row.trigger.clone()),
            )
            .child(
                div()
                    .w(px(72.))
                    .flex_shrink_0()
                    .text_xs()
                    .child(row.outcome.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(106.))
                    .truncate()
                    .text_xs()
                    .text_color(if browser_failure.is_some() {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(match browser_failure {
                        Some((short, _)) => short.to_string(),
                        None => reason.to_owned(),
                    }),
            ),
    );
    if expanded {
        let raw = window.use_keyed_state(format!("login-raw-{}", row.key), cx, |_, _| false);
        let show_raw = *raw.read(cx);
        let field = |name: &'static str, value: String| {
            h_flex()
                .gap_2()
                .child(div().text_color(theme.muted_foreground).child(name))
                .child(div().child(value))
        };
        shell = shell.child(
            v_flex()
                .gap_2()
                .id(format!("logs-rounds-detail-{}", row.key))
                .test_support()
                .aria_label("登录轮次详情")
                .rounded_md()
                .bg(theme.background.opacity(0.55))
                .pt_2()
                .when_some(browser_failure, |panel, (_, hint)| {
                    panel.child(div().text_color(theme.danger).pb_2().child(hint))
                })
                .w_full()
                .min_w_0()
                .px_3()
                .pb_3()
                .text_xs()
                .text_color(theme.foreground)
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap_3()
                        .child(field("登录方式", row.mode.clone()))
                        .child(field("提交次数", row.submit.clone()))
                        .child(field("上游响应", row.upstream.clone())),
                )
                .when(
                    browser_failure.is_none() && reason.chars().count() > 10,
                    |panel| panel.child(div().whitespace_normal().child(reason.to_owned())),
                )
                .child(
                    h_flex().child(
                        Button::new(format!("logs-rounds-raw-{}", row.key))
                            .ghost()
                            .compact()
                            .icon(if show_raw {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label("技术详情")
                            .accessibility_label(if show_raw {
                                "收起登录技术详情"
                            } else {
                                "展开登录技术详情"
                            })
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                raw.update(cx, |state, _| *state = !*state);
                                window.refresh();
                            }),
                    ),
                )
                .when(show_raw, |panel| {
                    panel.child(
                        div()
                            .id(format!("logs-rounds-fields-{}", row.key))
                            .test_support()
                            .aria_label(row.detail.clone())
                            .font_family(mono)
                            .whitespace_normal()
                            .child(row.detail.clone()),
                    )
                }),
        );
    }
    shell.test_support().aria_label(label).into_any_element()
}
