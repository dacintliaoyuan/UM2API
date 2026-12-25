//! Shared empty and loading state views (#239).
//!
//! Keeps empty states compact (no tall blank placeholders) while preserving
//! distinct semantics for no data, no filter matches, and read failures.
//! Loading states split cleanly into two roles:
//! - `skeleton_loading`: skeleton bar + label for primary status cards;
//! - `loading_state`: compact text label for inline sections and drawers.

use gpui_kit::component::{v_flex, ActiveTheme as _};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{div, px, AnyElement, App, IntoElement, ParentElement, SharedString, Styled};

/// Semantic category for an empty view so pages never collapse failures into
/// legal empty results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmptyKind {
    NoData,
    NoMatch,
    Failed,
}

/// Shared empty state view with stable id, accessible label, semantic tone and
/// optional recovery action.
pub(crate) fn empty_state(
    id: impl Into<gpui_kit::ElementId>,
    aria_label: impl Into<SharedString>,
    kind: EmptyKind,
    message: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let color = match kind {
        EmptyKind::Failed => cx.theme().danger,
        EmptyKind::NoData | EmptyKind::NoMatch => cx.theme().muted_foreground,
    };
    v_flex()
        .id(id)
        .test_support()
        .aria_label(aria_label)
        .w_full()
        .items_center()
        .justify_center()
        .gap_3()
        .py_6()
        .child(div().text_sm().text_color(color).child(message.into()))
        .when_some(action, |this, action| this.child(action))
        .into_any_element()
}

/// Compact inline empty state for cards (such as overview sections) that should
/// never reserve empty vertical space (#228 / #239).
pub(crate) fn inline_empty(
    id: impl Into<gpui_kit::ElementId>,
    aria_label: impl Into<SharedString>,
    kind: EmptyKind,
    message: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let color = match kind {
        EmptyKind::Failed => cx.theme().danger,
        EmptyKind::NoData | EmptyKind::NoMatch => cx.theme().muted_foreground,
    };
    div()
        .id(id)
        .test_support()
        .aria_label(aria_label)
        .text_sm()
        .text_color(color)
        .child(message.into())
        .into_any_element()
}

/// Shared loading state view with a compact skeleton bar for primary cards (#239).
pub(crate) fn skeleton_loading(
    id: impl Into<gpui_kit::ElementId>,
    message: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let message = message.into();
    div()
        .id(id)
        .test_support()
        .aria_label(message.clone())
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .h(px(12.))
                .w(px(112.))
                .rounded_sm()
                .bg(cx.theme().muted),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(message),
        )
        .into_any_element()
}

/// Shared compact loading state view used across inline sections and drawers (#239).
pub(crate) fn loading_state(
    id: impl Into<gpui_kit::ElementId>,
    message: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let message = message.into();
    div()
        .id(id)
        .test_support()
        .aria_label(message.clone())
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(message)
        .into_any_element()
}
