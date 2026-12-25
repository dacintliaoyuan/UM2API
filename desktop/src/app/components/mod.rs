//! Reusable console components. The page tickets replace the placeholder
//! modules with their own implementations without touching this file.

pub mod access_modal;
mod action;
pub mod address_chip;
pub mod copy_button;
pub mod drawer;
pub mod kpi_card;
pub mod log_list;
pub mod model_table;
pub mod page_header;
pub(crate) mod picker;
pub mod probe_panel;
pub mod section_card;
pub(crate) mod segmented;
pub mod selectable;
pub(crate) mod state_view;
pub mod status_card;
pub mod status_dot;
pub(crate) mod switch;
pub mod usage_chart;

pub use action::DesktopIcons;
pub(crate) use action::{
    export_button, export_job, filter_button, icon_button, info_button, inline_action,
    refresh_button, retry_button, search_input, text_icon_button,
};

/// Returns true when Ctrl, Alt, or Platform (Meta/Win/Cmd) is held.
pub(crate) fn has_shortcut_modifier(event: &gpui_kit::KeyDownEvent) -> bool {
    let m = &event.keystroke.modifiers;
    m.control || m.alt || m.platform
}

/// Returns true for unmodified Enter or Space activation, leaving Ctrl+Space
/// (IME) and Alt+Space (system window menu) untouched.
pub(crate) fn is_activate_key(event: &gpui_kit::KeyDownEvent) -> bool {
    !has_shortcut_modifier(event) && matches!(event.keystroke.key.as_str(), "enter" | "space")
}

/// Returns true when `focus` currently holds keyboard focus after keyboard input.
pub(crate) fn is_keyboard_focused(
    focus: &gpui_kit::FocusHandle,
    window: &gpui_kit::Window,
) -> bool {
    focus.is_focused(window) && window.last_input_was_keyboard()
}

/// Keep the thumb stationary while the content scrolls. The active page owns
/// the handle, so the scrollbar and mouse wheel share the same offset.
pub(crate) fn scroll_rail<H>(id: &'static str, handle: &H) -> impl gpui_kit::IntoElement
where
    H: gpui_kit::component::scroll::ScrollbarHandle + Clone,
{
    use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
    use gpui_kit::{div, ParentElement, Styled};
    div().absolute().inset_0().child(
        Scrollbar::vertical(handle)
            .id(id)
            .mode(ScrollbarMode::Always),
    )
}
