//! The model speed-test action bar and collapsible history (#173).
//!
//! The page owns the run state; this component renders the explicit speed
//! start/stop actions, the live progress and the history. The history starts
//! collapsed and opens to either the recorded rows or the legal empty state.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Disableable as _, IconName};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

use crate::app::components::status_dot::StatusDot;
use crate::models::ProbeHistoryRow;
use crate::overview::Tone;

type OpenRequest = Rc<dyn Fn(&String, &mut Window, &mut App)>;
type Callback = Rc<dyn Fn(&mut Window, &mut App)>;

/// The speed-test action bar and history card.
#[derive(IntoElement)]
pub struct ProbePanel {
    mode: gpui_kit::AnyElement,
    model_count: usize,
    status: SharedString,
    progress: SharedString,
    running: bool,
    stop_requested: bool,
    selection_count: usize,
    history: Vec<ProbeHistoryRow>,
    history_expanded: bool,
    on_request: Option<OpenRequest>,
    on_speed: Option<Callback>,
    on_stop: Option<Callback>,
    on_select_all: Option<Callback>,
    on_clear_selection: Option<Callback>,
    on_toggle_history: Option<Callback>,
}

impl ProbePanel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mode: impl IntoElement,
        model_count: usize,
        status: impl Into<SharedString>,
        progress: impl Into<SharedString>,
        running: bool,
        stop_requested: bool,
        selection_count: usize,
        history: Vec<ProbeHistoryRow>,
        history_expanded: bool,
    ) -> Self {
        Self {
            mode: mode.into_any_element(),
            model_count,
            status: status.into(),
            progress: progress.into(),
            running,
            stop_requested,
            selection_count,
            history,
            history_expanded,
            on_request: None,
            on_speed: None,
            on_stop: None,
            on_select_all: None,
            on_clear_selection: None,
            on_toggle_history: None,
        }
    }

    pub fn on_request(
        mut self,
        callback: impl Fn(&String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_request = Some(Rc::new(callback));
        self
    }

    pub fn on_speed(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_speed = Some(Rc::new(callback));
        self
    }

    pub fn on_stop(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_stop = Some(Rc::new(callback));
        self
    }

    pub fn on_select_all(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_select_all = Some(Rc::new(callback));
        self
    }

    pub fn on_clear_selection(
        mut self,
        callback: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_clear_selection = Some(Rc::new(callback));
        self
    }

    pub fn on_toggle_history(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_toggle_history = Some(Rc::new(callback));
        self
    }
}

impl RenderOnce for ProbePanel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let muted = cx.theme().muted_foreground;
        let running = self.running;
        let stop_requested = self.stop_requested;
        let selection_count = self.selection_count;
        let history_expanded = self.history_expanded;

        let speed = self.on_speed;
        let stop = self.on_stop;
        let select_all = self.on_select_all;
        let clear_selection = self.on_clear_selection;
        let clear_all = clear_selection.clone();
        let toggle_history = self.on_toggle_history;
        let selected_all = selection_count > 0 && selection_count == self.model_count;
        let selection = h_flex()
            .items_center()
            .gap_2()
            .child(
                Checkbox::new("models-select-all")
                    .checked(selected_all)
                    .indeterminate(selection_count > 0 && !selected_all)
                    .disabled(running || self.model_count == 0)
                    .label("全选")
                    .accessibility_label("全选目录中的模型")
                    .on_change(move |_, window, cx| {
                        let action = if selected_all {
                            &clear_all
                        } else {
                            &select_all
                        };
                        if let Some(action) = action {
                            action(window, cx);
                        }
                    }),
            )
            .when(selection_count > 0, |row| {
                row.child(
                    div()
                        .id("models-selection-count")
                        .test_support()
                        .aria_label(format!("已选 {selection_count} 个模型"))
                        .text_xs()
                        .text_color(muted)
                        .font_family(mono.clone())
                        .child(format!("已选 {selection_count}")),
                )
                .child(
                    super::icon_button("models-clear-selection", IconName::Close, "清空选择")
                        .disabled(running)
                        .on_click(move |_, window, cx| {
                            if let Some(action) = &clear_selection {
                                action(window, cx);
                            }
                        }),
                )
            });
        // 上游禁用态把前景色降到 muted_foreground 的一半透明度，实测只有约
        // 2.4:1，几乎读不出「测速」两个字。禁用时改用完整的 muted_foreground，
        // 并把禁用原因同时写进 tooltip（上游据此生成 aria_description）和可访问名称。
        let speed_disabled = running || selection_count == 0;
        let speed_reason = if running {
            "测速进行中"
        } else {
            "勾选模型后可测速"
        };
        let actions = h_flex()
            .gap_1()
            .child(
                Button::new("models-start-speed")
                    .primary()
                    .small()
                    .compact()
                    .label("测速")
                    .disabled(speed_disabled)
                    .when(speed_disabled, |button| {
                        button
                            .text_color(muted)
                            .tooltip(speed_reason)
                            .accessibility_label(format!("测速，{speed_reason}"))
                    })
                    .on_click(move |_, window, cx| {
                        if let Some(action) = &speed {
                            action(window, cx);
                        }
                    }),
            )
            .when(running, |row| {
                row.child(
                    Button::new("models-stop-probe")
                        .small()
                        .compact()
                        .label("停止")
                        .disabled(stop_requested)
                        .on_click(move |_, window, cx| {
                            if let Some(action) = &stop {
                                action(window, cx);
                            }
                        })
                        .secondary(),
                )
            });
        v_flex()
            .id("models-probe-panel")
            .test_support()
            .aria_label("模型测试")
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .flex_wrap()
                    .gap_1()
                    .child(selection)
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(self.mode)
                            .child(actions)
                            .child(super::text_icon_button(
                                "models-history-toggle",
                                if history_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                },
                                Button::new("models-history-toggle")
                                    .ghost()
                                    .small()
                                    .compact()
                                    .label("历史")
                                    .accessibility_label(if history_expanded {
                                        "收起测试历史"
                                    } else {
                                        "展开测试历史"
                                    })
                                    .on_click(move |_, window, cx| {
                                        if let Some(action) = &toggle_history {
                                            action(window, cx);
                                        }
                                    }),
                            )),
                    ),
            )
            .when(!self.status.is_empty(), |panel| {
                panel.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .pr_1()
                        .child(StatusDot::new("models-probe-dot", Tone::Neutral.into()))
                        .child(
                            div()
                                .id("models-probe-status")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .aria_label(self.status.clone())
                                .text_sm()
                                .child(self.status),
                        ),
                )
            })
            .when(running && !self.progress.is_empty(), |panel| {
                panel.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .id("models-progress")
                                .test_support()
                                .aria_label(self.progress.clone())
                                .font_family(mono.clone())
                                .text_xs()
                                .child(self.progress),
                        ),
                )
            })
            .when(history_expanded, |this| {
                this.child(
                    v_flex()
                        .id("models-history-body")
                        .test_support()
                        .aria_label("测试历史")
                        .w_full()
                        .min_w_0()
                        .gap_2()
                        .when(self.history.is_empty(), |this| {
                            this.child(
                                div()
                                    .id("models-history-empty")
                                    .test_support()
                                    .aria_label("尚未执行测速")
                                    .text_sm()
                                    .text_color(muted)
                                    .child("尚未执行测速"),
                            )
                        })
                        .children(self.history.iter().enumerate().map(|(index, row)| {
                            // 索引按写入顺序计算，新结果插到顶部时不把展开状态移到另一条。
                            let state = window.use_keyed_state(
                                format!("speed-details-{}", self.history.len() - index),
                                cx,
                                |_, _| false,
                            );
                            let expanded = *state.read(cx);
                            let open = self.on_request.clone();
                            v_flex()
                                .id(format!("models-history-row-{index}"))
                                .test_support()
                                .aria_label(format!(
                                    "{} {} {} {}",
                                    row.time, row.model, row.result, row.summary
                                ))
                                .w_full()
                                .min_w_0()
                                .gap_1()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .pt_1()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(
                                            super::icon_button(
                                                format!("models-history-details-{index}"),
                                                if expanded {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                },
                                                format!(
                                                    "{} {} 的测速详情",
                                                    if expanded { "收起" } else { "展开" },
                                                    row.model
                                                ),
                                            )
                                            .on_click(
                                                move |_, window, cx| {
                                                    state.update(cx, |value, _| *value = !*value);
                                                    window.refresh();
                                                },
                                            ),
                                        )
                                        .child(
                                            div()
                                                .w(px(130.))
                                                .text_xs()
                                                .font_family(mono.clone())
                                                .truncate()
                                                .child(row.model.clone()),
                                        )
                                        .child(
                                            StatusDot::new(
                                                format!("models-history-tone-{index}"),
                                                row.tone.into(),
                                            )
                                            .label(row.result.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(mono.clone())
                                                .child(row.reading.clone()),
                                        )
                                        .when_some(row.failed_request.clone(), |bar, id| {
                                            bar.child(
                                                Button::new(format!("speed-evidence-{index}"))
                                                    .small()
                                                    .compact()
                                                    .secondary()
                                                    .label("查看请求")
                                                    .accessibility_label(format!(
                                                        "{} · 查看请求 {}",
                                                        row.model, id
                                                    ))
                                                    .on_click(move |_, window, cx| {
                                                        if let Some(action) = &open {
                                                            action(&id, window, cx)
                                                        }
                                                    }),
                                            )
                                        })
                                        .child(div().flex_1().min_w_0())
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(mono.clone())
                                                .text_color(muted)
                                                .child(row.time.clone()),
                                        ),
                                )
                                .when(expanded, |card| {
                                    card.child(
                                        div()
                                            .id(format!("models-history-summary-{index}"))
                                            .test_support()
                                            .aria_label(row.summary.clone())
                                            .rounded_md()
                                            .bg(cx.theme().muted.opacity(0.5))
                                            .p_2()
                                            .text_xs()
                                            .font_family(mono.clone())
                                            .whitespace_normal()
                                            .child(format!("{}\n{}", row.model, row.summary)),
                                    )
                                })
                        })),
                )
            })
    }
}
