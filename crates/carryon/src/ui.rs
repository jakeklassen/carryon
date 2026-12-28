//! Pieces the pages share.

use gpui_kit::{
    App, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _,
    component::{
        ActiveTheme as _,
        input::{Input, InputState},
    },
    div,
};

pub(crate) fn title(name: &str, note: &'static str, muted: Hsla) -> impl IntoElement {
    div()
        .flex()
        .items_baseline()
        .gap_2()
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name.to_string()),
        )
        .child(div().text_sm().text_color(muted).child(note))
}

pub(crate) fn note_text(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub(crate) fn field(
    id: &'static str,
    label: &'static str,
    input: &Entity<InputState>,
) -> impl IntoElement {
    div()
        .id(id)
        .aria_label(label)
        .test_support()
        .flex_1()
        .min_w_0()
        .child(Input::new(input))
}

/// Text a screen reader announces when it changes.
pub(crate) fn status_line(id: &'static str, text: String, color: Hsla) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(text.clone())
        .test_support()
        .text_sm()
        .text_color(color)
        .child(text)
}
