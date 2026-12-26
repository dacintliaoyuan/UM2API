//! A compact page title row with aligned right-side actions.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

#[derive(IntoElement)]
pub struct PageHeader {
    id: SharedString,
    title: SharedString,
    actions: Option<AnyElement>,
}

impl PageHeader {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            actions: None,
        }
    }

    pub fn actions(mut self, actions: impl IntoElement) -> Self {
        self.actions = Some(actions.into_any_element());
        self
    }
}

impl RenderOnce for PageHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let title = self.title.clone();
        h_flex()
            .id(self.id)
            .test_support()
            .aria_label(title.clone())
            .w_full()
            .min_w_0()
            .items_center()
            .justify_between()
            .gap_3()
            .flex_wrap()
            .child(
                div()
                    .min_w_0()
                    .text_size(crate::app::theme::metric(cx, 20., 20.))
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child(title),
            )
            .when_some(self.actions, |this, actions| this.child(actions))
    }
}
