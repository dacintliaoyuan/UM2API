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

/// Paint the thumb over the content. Only its painted width changes, never the hit area.
#[derive(gpui_kit::IntoElement)]
struct ScrollRail<H: gpui_kit::component::scroll::ScrollbarHandle + Clone> {
    id: &'static str,
    handle: H,
}

impl<H: gpui_kit::component::scroll::ScrollbarHandle + Clone> gpui_kit::RenderOnce
    for ScrollRail<H>
{
    fn render(
        self,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::App,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
        use gpui_kit::{div, px, ParentElement, Styled};
        let current = self.handle.offset();
        let memory = window.use_keyed_state(format!("{}-motion", self.id), cx, |_, _| {
            (current, None::<std::time::Instant>)
        });
        let scrolling = memory.update(cx, |state, _| {
            if state.0 != current {
                *state = (current, Some(std::time::Instant::now()));
            }
            state.1.is_some_and(|at| at.elapsed().as_millis() < 380)
        });
        if scrolling {
            window.request_animation_frame();
        }
        div().absolute().inset_0().child(
            Scrollbar::vertical(&self.handle)
                .id(self.id)
                .mode(ScrollbarMode::Always)
                .styles(|styles| {
                    styles
                        .thumb(|s| s.width(px(if scrolling { 5. } else { 3. })))
                        .thumb_hover(|s| s.width(px(8.)))
                        .thumb_active(|s| s.width(px(8.)))
                }),
        )
    }
}

pub(crate) fn scroll_rail<H>(id: &'static str, handle: &H) -> impl gpui_kit::IntoElement
where
    H: gpui_kit::component::scroll::ScrollbarHandle + Clone,
{
    ScrollRail {
        id,
        handle: handle.clone(),
    }
}
