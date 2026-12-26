//! Shell controls share the same config and completed read as the pages.
use super::{theme, ConsoleApp};
use crate::config::AutoRefresh;
use gpui_kit::base::{Selectable as _, StyledExt as _};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, AnyElement, Context, TestSupportExt as _, Window};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Popup {
    Details,
    Interval,
}

const INTERVALS: [AutoRefresh; 5] = [
    AutoRefresh::Five,
    AutoRefresh::Fifteen,
    AutoRefresh::Thirty,
    AutoRefresh::Sixty,
    AutoRefresh::Off,
];

impl ConsoleApp {
    fn open_status_popup(&mut self, popup: Popup, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = (self.popup != Some(popup)).then_some(popup);
        self.status_cursor = INTERVALS
            .iter()
            .position(|mode| *mode == self.services.config_snapshot().settings.auto_refresh)
            .unwrap_or(0);
        if self.popup.is_some() {
            self.status_focus.focus(window, cx);
        }
        cx.notify();
    }
    fn apply_interval(&mut self, mode: AutoRefresh, cx: &mut Context<Self>) {
        self.popup = None;
        let mut config = self.services.config_snapshot();
        if config.settings.auto_refresh != mode {
            config.settings.auto_refresh = mode;
            self.persist_preferences(config, cx);
            self.services.bump_refresh();
        }
        cx.notify();
    }

    pub(super) fn status_key(&mut self, ev: &gpui_kit::KeyDownEvent, cx: &mut Context<Self>) {
        let Some(popup) = self.popup else { return };
        if super::components::has_shortcut_modifier(ev) {
            return;
        }
        match ev.keystroke.key.as_str() {
            "escape" => self.popup = None,
            "up" if popup == Popup::Interval => {
                self.status_cursor = (self.status_cursor + INTERVALS.len() - 1) % INTERVALS.len()
            }
            "down" if popup == Popup::Interval => {
                self.status_cursor = (self.status_cursor + 1) % INTERVALS.len()
            }
            "enter" if popup == Popup::Interval => {
                self.apply_interval(INTERVALS[self.status_cursor], cx)
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
    pub(super) fn status_bar(
        &self,
        interval: AutoRefresh,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let gw = self
            .services
            .gateway
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let state = format!("网关{}", gw.state.value());
        let time = self
            ._overview
            .read(cx)
            .last_refresh()
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|at| {
                (at + chrono::Duration::hours(8))
                    .format("%H:%M:%S")
                    .to_string()
            });
        let stamp = time
            .map(|time| format!("总览检查 {time}"))
            .unwrap_or_else(|| "尚未检查".into());
        let label = if interval == AutoRefresh::Off {
            "自动刷新已关闭".to_owned()
        } else {
            format!("每 {} s 刷新", interval.seconds())
        };
        let short = window.viewport_size().width < window.rem_size() * 36.;
        // An unqualified “已关闭” next to the port reads as a stopped gateway.
        let caption = if short && interval != AutoRefresh::Off {
            format!("每 {} s", interval.seconds())
        } else {
            label.trim_end_matches(" 刷新").to_owned()
        };
        let mono = cx.theme().mono_font_family.clone();
        let acrylic = theme::is_acrylic(cx);
        let bar_bg = if acrylic {
            cx.theme().status_bar.opacity(0.84)
        } else {
            cx.theme().status_bar
        };
        let bar_border = if acrylic {
            theme::panel_border(cx)
        } else {
            cx.theme().status_bar_border
        };
        let bar_muted = if acrylic {
            cx.theme().foreground.opacity(0.82)
        } else {
            cx.theme().muted_foreground
        };
        h_flex()
            .id("console-status-bar")
            .test_support()
            .aria_label("底部状态栏")
            .h(px(28.))
            .w_full()
            .flex_shrink_0()
            .px_2()
            .items_center()
            .justify_between()
            .gap_1()
            .bg(bar_bg)
            .border_t_1()
            .border_color(bar_border)
            .text_xs()
            .line_height(theme::metric(cx, 16., 16.))
            .text_color(bar_muted)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child({
                        let gateway_focus = window
                            .use_keyed_state("status-gateway-focus", cx, |_, cx| cx.focus_handle())
                            .read(cx)
                            .clone();
                        let gateway_focused =
                            super::components::is_keyboard_focused(&gateway_focus, window);
                        h_flex()
                            .id("status-gateway")
                            .h(px(26.))
                            .test_support()
                            .role(gpui_kit::Role::Button)
                            .aria_label(format!("{state}，查看详情"))
                            .track_focus(&gateway_focus.tab_index(0).tab_stop(true))
                            .when(gateway_focused, |s| s.bg(cx.theme().secondary_hover))
                            .cursor_pointer()
                            .gap_1()
                            .items_center()
                            .rounded_sm()
                            .hover(|s| s.bg(cx.theme().secondary_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_status_popup(Popup::Details, window, cx)
                            }))
                            .child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(theme::tone_color(gw.state.tone(), cx.theme())),
                            )
                            .child(div().text_color(cx.theme().foreground).child(state))
                    })
                    .child(
                        div()
                            .id("status-port")
                            .test_support()
                            .aria_label(gw.port.to_string())
                            .font_family(mono.clone())
                            .child(format!("· {}", gw.port)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id("status-last-refresh")
                            .test_support()
                            .aria_label(stamp.clone())
                            .font_family(mono.clone())
                            .when(!short, |el| el.child(stamp)),
                    )
                    .child({
                        let refresh_focus = window
                            .use_keyed_state("status-refresh-focus", cx, |_, cx| cx.focus_handle())
                            .read(cx)
                            .clone();
                        let refresh_focused =
                            super::components::is_keyboard_focused(&refresh_focus, window);
                        let item = h_flex()
                            .id("status-bar-refresh-toggle")
                            .h(px(26.))
                            .test_support()
                            .role(gpui_kit::Role::Button)
                            .aria_label(label.clone())
                            .track_focus(&refresh_focus.tab_index(0).tab_stop(true))
                            .when(refresh_focused, |s| s.bg(cx.theme().secondary_hover))
                            .cursor_pointer()
                            .rounded_sm()
                            .px_1()
                            .hover(|s| s.bg(cx.theme().secondary_hover))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_status_popup(Popup::Interval, window, cx)
                            }))
                            .font_family(mono)
                            .child(
                                div()
                                    .id("status-refresh-caption")
                                    .test_support()
                                    .aria_label(caption.clone())
                                    .child(caption),
                            );
                        super::components::inline_action(
                            "status-bar-refresh-toggle",
                            gpui_kit::component::IconName::ChevronUp,
                            move |icon| item.child(icon.size(px(14.))),
                        )
                    }),
            )
    }

    pub(super) fn status_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(reason) = &self.save_error {
            return Some(
                h_flex()
                    .absolute()
                    .bottom_10()
                    .right_2()
                    .max_w_full()
                    .rounded_md()
                    .bg(cx.theme().popover)
                    .p_2()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(format!("本次已生效，偏好未保存：{reason}")),
                    )
                    .child(
                        Button::new("dismiss-save-error")
                            .compact()
                            .label("关闭")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_error = None;
                                cx.notify()
                            }))
                            .secondary(),
                    )
                    .into_any_element(),
            );
        }
        let popup = self.popup?;
        let panel = v_flex()
            .id("status-popup")
            .track_focus(&self.status_focus)
            .absolute()
            .bottom_8()
            .occlude()
            .rounded_lg()
            .gap_1()
            .p_2()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_sm();
        let panel =
            match popup {
                Popup::Details => {
                    let status = self
                        .services
                        .gateway
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    panel
                        .id("gateway-details")
                        .test_support()
                        .left_2()
                        .max_w_full()
                        .aria_label("本机网关详情")
                        .child(
                            h_flex()
                                .gap_3()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_semibold()
                                        .child(format!("本机网关 · {}", status.state.value())),
                                )
                                .child(
                                    super::components::icon_button(
                                        "gateway-details-close",
                                        gpui_kit::component::IconName::Close,
                                        "关闭网关详情",
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.popup = None;
                                            cx.notify()
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(status.base_url.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(status.card().detail),
                        )
                        .when(
                            matches!(status.state, crate::gateway::GatewayState::PortInUse { .. }),
                            |panel| {
                                panel.child(
                                    Button::new("status-port-settings")
                                        .compact()
                                        .label("检查端口并查看推荐")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_gateway_settings(cx)
                                        })),
                                )
                            },
                        )
                }
                Popup::Interval => {
                    let mut choices = panel
                        .id("refresh-intervals")
                        .test_support()
                        .right_2()
                        .gap_0()
                        .child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(
                                    self._overview
                                        .read(cx)
                                        .last_refresh()
                                        .and_then(chrono::DateTime::from_timestamp_millis)
                                        .map(|at| {
                                            (at + chrono::Duration::hours(8))
                                                .format("总览检查 %H:%M:%S")
                                                .to_string()
                                        })
                                        .unwrap_or_else(|| "尚未检查".into()),
                                ),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("自动刷新"),
                        );
                    let active = self.services.config_snapshot().settings.auto_refresh;
                    for (index, mode) in INTERVALS.into_iter().enumerate() {
                        let seconds = mode.seconds();
                        choices = choices.child(
                            Button::new(format!("status-refresh-{seconds}"))
                                .compact()
                                .ghost()
                                .selected(mode == active)
                                .h(theme::metric(cx, 32., 28.))
                                .when(index == self.status_cursor, |b| {
                                    b.bg(cx.theme().secondary_hover)
                                })
                                .w_full()
                                .child(div().flex_1())
                                .when(mode == active, |b| {
                                    b.child(
                                        gpui_kit::component::Icon::from(
                                            gpui_kit::component::IconName::Check,
                                        )
                                        .size(px(14.)),
                                    )
                                })
                                .accessibility_label(if seconds == 0 {
                                    "关闭自动刷新".to_owned()
                                } else {
                                    format!("每 {seconds} s 刷新")
                                })
                                .label(if seconds == 0 {
                                    "关闭".to_string()
                                } else {
                                    format!("每 {seconds} s")
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.apply_interval(mode, cx);
                                })),
                        );
                    }
                    choices
                }
            };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("status-dismiss")
                        .absolute()
                        .inset_0()
                        .bottom(px(28.))
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.popup = None;
                            cx.notify()
                        })),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}
