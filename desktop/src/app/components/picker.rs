//! A compact single-choice popover. Use the whole control as its trigger.
use gpui_kit::base::Selectable as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    popover::Popover,
    v_flex, IconName, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{px, App, IntoElement, ParentElement, Styled, Window};
use gpui_kit::{Entity, FocusHandle, Focusable as _, ScrollHandle, Subscription};
use std::rc::Rc;

struct Menu {
    input: Option<Entity<InputState>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    cursor: usize,
    needle: String,
    _listener: Option<Subscription>,
}

fn searchable(n: usize) -> bool {
    n > 10
}

impl Menu {
    fn new(count: usize, cursor: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = searchable(count)
            .then(|| cx.new(|cx| InputState::new(window, cx).placeholder("搜索选项")));
        let focus = input
            .as_ref()
            .map(|field| field.focus_handle(cx))
            .unwrap_or_else(|| cx.focus_handle());
        let scroll = ScrollHandle::new();
        let listener = input.as_ref().map(|input| {
            cx.subscribe_in(
                input,
                window,
                |this, field, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) && !field.read(cx).is_composing() {
                        this.needle = field.read(cx).value().trim().to_lowercase();
                        this.cursor = 0;
                        this.scroll.scroll_to_item(0);
                        window.refresh();
                    }
                },
            )
        });
        let handle = focus.clone();
        let track = scroll.clone();
        window.defer(cx, move |win, cx| {
            handle.focus(win, cx);
            track.scroll_to_item(cursor);
            win.refresh();
        });
        Self {
            input,
            focus,
            scroll,
            cursor,
            needle: String::new(),
            _listener: listener,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn filter_only_long_menus() {
        assert!(!super::searchable(10));
        assert!(super::searchable(11));
    }
}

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

    let choices = Rc::new(choices.into_iter().collect::<Vec<_>>());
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
            let selected = choices
                .iter()
                .position(|(key, _, _)| *key == value)
                .unwrap_or(0);
            let menu = window.use_keyed_state(format!("{id}-menu-state"), cx, |w, cx| {
                Menu::new(choices.len(), selected, w, cx)
            });
            let m = menu.read(cx);
            let filtered = Rc::new(
                choices
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, label, _))| {
                        m.needle.is_empty() || label.to_lowercase().contains(&m.needle)
                    })
                    .map(|(i, _)| i)
                    .collect::<Vec<_>>(),
            );
            let cursor = m.cursor.min(filtered.len().saturating_sub(1));
            let keys = filtered.clone();
            let options = choices.clone();
            let choose = change.clone();
            let keyboard = menu.clone();
            let mut body = v_flex()
                .id(format!("{id}-panel"))
                .min_w(px(152.))
                .max_w(px(300.))
                .when(m.input.is_none(), |p| p.track_focus(&m.focus))
                .capture_key_down(cx.listener(
                    move |popup, ev: &gpui_kit::KeyDownEvent, window, cx| {
                        let key = ev.keystroke.key.as_str();
                        let state = keyboard.read(cx);
                        if keys.is_empty()
                            || state
                                .input
                                .as_ref()
                                .is_some_and(|i| i.read(cx).is_composing())
                        {
                            return;
                        }
                        let pos = state.cursor.min(keys.len() - 1);
                        let next = match key {
                            "down" => (pos + 1) % keys.len(),
                            "up" => (pos + keys.len() - 1) % keys.len(),
                            "enter" => {
                                cx.stop_propagation();
                                popup.dismiss(window, cx);
                                if keys[pos] != selected {
                                    choose(&options[keys[pos]].0, window, cx);
                                }
                                return;
                            }
                            _ => return,
                        };
                        cx.stop_propagation();
                        keyboard.update(cx, |state, _| {
                            state.cursor = next;
                            state.scroll.scroll_to_item(next);
                        });
                        window.refresh();
                    },
                ));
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
            if let Some(field) = &m.input {
                body = body.child(
                    div().w(px(242.)).mb_1().child(
                        gpui_kit::component::input::Input::new(field)
                            .id(format!("{id}-search"))
                            .aria_label("搜索选项")
                            .small()
                            .prefix(IconName::Search),
                    ),
                );
            }
            let mut list = v_flex()
                .id(format!("{id}-options"))
                .overflow_y_scroll()
                .track_scroll(&m.scroll)
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .max_h(window.viewport_size().height * 0.54);
            if filtered.is_empty() {
                list = list.child(div().p_2().text_sm().child("没有匹配选项"));
            }
            for (position, index) in filtered.iter().copied().enumerate() {
                let (key, text, suffix) = &choices[index];
                let active = *key == value;
                let chosen = key.clone();
                let change = change.clone();
                let button = Button::new(format!("{id}-{suffix}"))
                    .ghost()
                    .small()
                    .w_full()
                    .h(crate::app::theme::metric(cx, 32., 28.))
                    .flex_shrink_0()
                    .label(text.clone())
                    .child(div().flex_1())
                    .child(div().w(px(16.)).when(active, |s| {
                        s.child(gpui_kit::component::Icon::from(IconName::Check).size(px(14.)))
                    }))
                    .tooltip(text.clone())
                    .selected(active)
                    .on_click(cx.listener(move |popup, _, window, cx| {
                        popup.dismiss(window, cx);
                        if !active {
                            change(&chosen, window, cx);
                        }
                    }));
                list = list.child(
                    div()
                        .flex_shrink_0()
                        .rounded_md()
                        .when(cursor == position, |row| row.bg(cx.theme().secondary_hover))
                        .child(button),
                );
            }
            body = body.child(list);
            body
        })
}
