//! A compact single-choice popover. Use the whole control as its trigger.
use gpui_kit::base::Selectable as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    popover::Popover,
    v_flex, IconName, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{px, App, IntoElement, ParentElement, Styled, Window};
use std::rc::Rc;

pub(crate) fn picker<T: Clone + PartialEq + 'static>(
    id: &'static str,
    title: &'static str,
    value: T,
    choices: impl IntoIterator<Item = (T, String, String)>,
    change: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    picker_inner(id, title, false, value, choices, change)
}

/// A compact single-choice popover that visibly displays its dimension title in
/// both collapsed and expanded states (#233).
pub(crate) fn labeled_picker<T: Clone + PartialEq + 'static>(
    id: &'static str,
    title: &'static str,
    value: T,
    choices: impl IntoIterator<Item = (T, String, String)>,
    change: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    picker_inner(id, title, true, value, choices, change)
}

fn picker_inner<T: Clone + PartialEq + 'static>(
    id: &'static str,
    title: &'static str,
    show_title: bool,
    value: T,
    choices: impl IntoIterator<Item = (T, String, String)>,
    change: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::div;

    let choices: Vec<_> = choices.into_iter().collect();
    let selected = choices
        .iter()
        .find(|(key, _, _)| *key == value)
        .map(|(_, text, _)| text.as_str())
        .unwrap_or(title);
    let trigger_label = if show_title {
        format!("{title}：{selected}")
    } else {
        selected.to_owned()
    };
    let change = Rc::new(change);
    Popover::new(format!("{id}-popover"))
        .p_1()
        .trigger(
            Button::new(format!("{id}-menu"))
                .small()
                .compact()
                .max_w(px(if show_title { 260. } else { 230. }))
                .label(trigger_label)
                .dropdown_caret(true)
                .accessibility_label(format!("{title}，{selected}"))
                .secondary(),
        )
        .content(move |_, window, cx| {
            let mut body = v_flex()
                .id(format!("{id}-options"))
                .overflow_y_scroll()
                .min_w(px(144.))
                .max_w(px(300.))
                .max_h(window.viewport_size().height * 0.66);
            if show_title {
                body = body.child(
                    div()
                        .id(format!("{id}-dimension"))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(title),
                );
            }
            for (key, text, suffix) in &choices {
                let active = *key == value;
                let chosen = key.clone();
                let change = change.clone();
                body = body.child(
                    Button::new(format!("{id}-{suffix}"))
                        .ghost()
                        .small()
                        .w_full()
                        .label(text.clone())
                        .child(div().flex_1())
                        .when(active, |button| {
                            button.child(
                                gpui_kit::component::Icon::from(IconName::Check).size(px(14.)),
                            )
                        })
                        .tooltip(text.clone())
                        .selected(active)
                        .on_click(cx.listener(move |popup, _, window, cx| {
                            popup.dismiss(window, cx);
                            if !active {
                                change(&chosen, window, cx);
                            }
                        })),
                );
            }
            body
        })
}
