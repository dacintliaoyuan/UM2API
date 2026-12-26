//! A crisp elevated card container (porcelain-white in light mode, softly
//! lifted slate in dark mode) with an optional header action slot.

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window,
};

#[derive(IntoElement)]
pub struct SectionCard {
    id: SharedString,
    title: SharedString,
    header_right: Option<AnyElement>,
    children: Vec<gpui_kit::AnyElement>,
}

impl SectionCard {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            header_right: None,
            children: Vec::new(),
        }
    }

    pub fn header_right(mut self, actions: impl IntoElement) -> Self {
        self.header_right = Some(actions.into_any_element());
        self
    }
}

impl ParentElement for SectionCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui_kit::AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for SectionCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let title = self.title.clone();
        v_flex()
            .id(self.id)
            .test_support()
            .aria_label(title.clone())
            .w_full()
            .min_w_0()
            .gap(crate::app::theme::metric(cx, 10., 8.))
            .rounded_lg()
            .bg(crate::app::theme::panel_surface(cx))
            .p(crate::app::theme::metric(cx, 16., 10.))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .min_w_0()
                            .text_size(crate::app::theme::metric(cx, 16., 16.))
                            .font_semibold()
                            .text_color(cx.theme().foreground)
                            .child(title),
                    )
                    .when_some(self.header_right, |this, right| this.child(right)),
            )
            .children(self.children)
    }
}
