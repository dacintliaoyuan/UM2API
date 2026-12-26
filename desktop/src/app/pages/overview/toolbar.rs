//! The gateway address shortcut and read-only actions remain in the header.
use super::OverviewPage;
use crate::app::components::{address_chip::AddressChip, icon_button, refresh_button};
use crate::app::theme;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    popover::Popover,
    v_flex, Disableable as _, IconName,
};
use gpui_kit::prelude::*;
use gpui_kit::{div, px, Context, IntoElement, ParentElement, Styled, TestSupportExt as _};

impl OverviewPage {
    fn more_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.entity().downgrade();
        let probing = self.probe_state.is_running();
        Popover::new("overview-more-popover")
            .p_1()
            .trigger(icon_button("overview-more", IconName::Ellipsis, "更多操作"))
            .content(move |_, _, cx| {
                let probe = page.clone();
                let maintenance = page.clone();
                v_flex()
                    .min_w(px(130.))
                    .child(
                        Button::new("overview-connectivity-probe-button")
                            .ghost()
                            .w_full()
                            .child(gpui_kit::div().flex_1())
                            .icon(IconName::Globe)
                            .disabled(probing)
                            .label(if probing {
                                "测试中…"
                            } else {
                                "测试连接"
                            })
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                probe
                                    .update(cx, |page, cx| page.run_connectivity_probe(cx))
                                    .ok();
                            })),
                    )
                    .child(
                        Button::new("overview-maintenance-toggle-button")
                            .ghost()
                            .w_full()
                            .child(gpui_kit::div().flex_1())
                            .icon(IconName::Settings)
                            .label("网关维护")
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                maintenance
                                    .update(cx, |page, cx| page.toggle_maintenance(window, cx))
                                    .ok();
                            })),
                    )
            })
    }

    pub(super) fn toolbar(
        &self,
        width: gpui_kit::Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Includes the page title and horizontal padding at the current zoom.
        let compact = width < theme::metric(cx, 620., 590.);
        let probing = self.probe_state.is_running();
        let mut actions = h_flex()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .flex_wrap()
            .child(AddressChip::new(
                "overview-address-base",
                self.copy_base.read(cx).text().to_owned(),
                self.copy_base.clone(),
            ));
        if !compact {
            actions = actions
                .child(
                    div()
                        .id("overview-connectivity-probe")
                        .test_support()
                        .aria_label("一键本地测试连接")
                        .child(
                            Button::new("overview-connectivity-probe-button")
                                .compact()
                                .disabled(probing)
                                .label(if probing {
                                    "测试中…"
                                } else {
                                    "测试连接"
                                })
                                .on_click(
                                    cx.listener(|page, _, _, cx| page.run_connectivity_probe(cx)),
                                )
                                .secondary(),
                        ),
                )
                .child(
                    div()
                        .id("overview-maintenance")
                        .test_support()
                        .aria_label("网关维护")
                        .child(
                            Button::new("overview-maintenance-toggle-button")
                                .compact()
                                .label("网关维护")
                                .on_click(cx.listener(|page, _, window, cx| {
                                    page.toggle_maintenance(window, cx)
                                }))
                                .secondary(),
                        ),
                );
        }
        actions.child(
            h_flex()
                .gap_1()
                .min_w_0()
                .flex_wrap()
                .child(
                    div()
                        .id("overview-refresh")
                        .test_support()
                        .aria_label("刷新总览")
                        .child(
                            refresh_button(
                                "overview-refresh-button",
                                "总览",
                                self.manual_refresh,
                                cx,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.manual_refresh = true;
                                page.refresh_now(cx);
                                cx.notify();
                            })),
                        ),
                )
                .when(compact, |row| row.child(self.more_actions(cx))),
        )
    }
}
