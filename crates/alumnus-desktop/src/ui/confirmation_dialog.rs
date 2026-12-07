use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, Pixels, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _, FocusableExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::{Dialog, DialogClose, DialogDescription, DialogEntrance, DialogTitle},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{CANVAS, CONTROL_RADIUS, FIELD_HEIGHT, SURFACE, TEXT, TEXT_BASE, TEXT_LG, icon};
use crate::tr;

const RADIUS: Pixels = px(20.);

pub(crate) fn dialog_frame(dialog: Dialog) -> Dialog {
    dialog
        .centered()
        .entrance(DialogEntrance::FadeSlide)
        .w(px(500.))
        .p_0()
        .border_0()
        .rounded(RADIUS)
        .overflow_hidden()
        .bg(CANVAS.rgb())
        .text_color(TEXT.rgb())
        .overlay_closable(false)
        .close_button(false)
}

pub(crate) fn dialog_heading(
    title: String,
    close_label: String,
    focus: Option<&FocusHandle>,
    disabled: bool,
    window: &Window,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .min_h(px(76.))
        .px(px(28.))
        .rounded_tl(RADIUS)
        .rounded_tr(RADIUS)
        .bg(SURFACE.rgb())
        .child(
            DialogTitle::new()
                .flex_1()
                .text_size(px(TEXT_LG))
                .child(title),
        )
        .child(
            div()
                .size(px(24.))
                .child(DialogClose::new().trigger(|button| {
                    button
                        .ghost()
                        .size(px(24.))
                        .when_some(focus, |button, focus| button.track_focus(focus))
                        .focus_ring(window.last_input_was_keyboard())
                        .icon(icon(IconName::X, 18.))
                        .accessibility_label(close_label)
                        .disabled(disabled)
                })),
        )
}

#[derive(Clone)]
pub(super) struct ConfirmationDialog {
    close_focus: FocusHandle,
    cancel_focus: FocusHandle,
    confirm_focus: FocusHandle,
}

#[derive(Clone)]
pub(crate) struct Confirmation {
    pub title: String,
    pub description: String,
    pub action_id: &'static str,
    pub action_label: String,
    pub enabled: bool,
    pub destructive: bool,
}

impl ConfirmationDialog {
    pub fn new(cx: &mut App) -> Self {
        Self {
            close_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            confirm_focus: cx.focus_handle(),
        }
    }

    pub fn build(
        &self,
        dialog: Dialog,
        confirmation: Confirmation,
        messages: &NativeI18n,
        detail: impl Fn() -> Option<AnyElement> + 'static,
        confirm: impl Fn(&mut Window, &mut App) -> bool + 'static,
        dismiss: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Dialog {
        let close_label = messages.format(&tr!("close"));
        let cancel_label = messages.format(&tr!("cancel"));
        let focus = self.clone();
        let keyboard_focus = focus.clone();
        let confirm = Rc::new(confirm);
        let keyboard = confirm.clone();
        dialog_frame(dialog)
            .on_ok(move |_, window, cx| {
                if keyboard_focus.confirm_focus.is_focused(window) {
                    confirmation.enabled && keyboard(window, cx)
                } else {
                    keyboard_focus.close_focus.is_focused(window)
                        || keyboard_focus.cancel_focus.is_focused(window)
                }
            })
            .on_close(move |_, window, cx| dismiss(window, cx))
            .content(move |content, window, _| {
                let submit = confirm.clone();
                let detail = detail();
                let has_detail = detail.is_some();
                content
                    .gap_0()
                    .child(dialog_heading(
                        confirmation.title.clone(),
                        close_label.clone(),
                        Some(&focus.close_focus),
                        false,
                        window,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .px(px(30.))
                            .pt(px(if has_detail { 24. } else { 28. }))
                            .pb(px(if has_detail { 20. } else { 30. }))
                            .child(
                                DialogDescription::new()
                                    .text_size(px(TEXT_BASE))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(TEXT.rgb())
                                    .child(confirmation.description.clone()),
                            )
                            .children(detail.map(|detail| div().mt(px(16.)).child(detail)))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .justify_end()
                                    .mt(px(if has_detail { 34. } else { 18. }))
                                    .child(
                                        Button::new("cancel-confirmation")
                                            .ghost()
                                            .h(px(FIELD_HEIGHT))
                                            .label(cancel_label.clone())
                                            .track_focus(&focus.cancel_focus)
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new(confirmation.action_id)
                                            .label(confirmation.action_label.clone())
                                            .when_else(
                                                confirmation.destructive,
                                                |button| button.danger(),
                                                |button| button.primary(),
                                            )
                                            .text_size(px(TEXT_BASE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .h(px(FIELD_HEIGHT))
                                            .min_w(px(84.))
                                            .px(px(16.))
                                            .rounded(px(CONTROL_RADIUS))
                                            .disabled(!confirmation.enabled)
                                            .track_focus(&focus.confirm_focus)
                                            .on_click(move |_, window, cx| {
                                                if submit(window, cx) {
                                                    window.close_dialog(cx);
                                                }
                                            }),
                                    ),
                            ),
                    )
            })
    }
}

pub(crate) fn confirm_discard<P: 'static>(
    window: &mut Window,
    cx: &mut Context<P>,
    messages: Rc<NativeI18n>,
    discard: impl FnOnce(&mut P, &mut Window, &mut Context<P>) + 'static,
) {
    confirm_action(
        window,
        cx,
        messages.clone(),
        Confirmation {
            title: messages.format(&tr!("discard_required_title")),
            description: messages.format(&tr!("discard_required_description")),
            action_id: "confirm-discard-draft",
            action_label: messages.format(&tr!("discard_changes")),
            enabled: true,
            destructive: true,
        },
        discard,
    );
}

pub(crate) fn confirm_action<P: 'static>(
    window: &mut Window,
    cx: &mut Context<P>,
    messages: Rc<NativeI18n>,
    prompt: Confirmation,
    action: impl FnOnce(&mut P, &mut Window, &mut Context<P>) + 'static,
) {
    confirm_action_with_detail(window, cx, messages, prompt, || None, action);
}

pub(crate) fn confirm_action_with_detail<P: 'static>(
    window: &mut Window,
    cx: &mut Context<P>,
    messages: Rc<NativeI18n>,
    prompt: Confirmation,
    detail: impl Fn() -> Option<AnyElement> + Clone + 'static,
    action: impl FnOnce(&mut P, &mut Window, &mut Context<P>) + 'static,
) {
    let owner = cx.weak_entity();
    let confirmation = ConfirmationDialog::new(cx);
    let action = Rc::new(RefCell::new(Some(action)));
    let prompt = Rc::new(prompt);
    // A dropdown restores focus on dismissal. Open the dialog after that dismissal.
    window.defer(cx, move |window, cx| {
        if window.has_active_dialog(cx) {
            return;
        }
        window.open_dialog(cx, move |dialog, _, _| {
            let owner = owner.clone();
            let action = action.clone();
            confirmation.build(
                dialog,
                (*prompt).clone(),
                &messages,
                detail.clone(),
                move |window, cx| {
                    let Some(discard) = action.borrow_mut().take() else {
                        return false;
                    };
                    let owner = owner.clone();
                    // Let the dialog restore focus before the replacement panel takes it.
                    window.defer(cx, move |window, cx| {
                        let _ = owner.update(cx, |owner, cx| discard(owner, window, cx));
                    });
                    true
                },
                |_, _| {},
            )
        });
    });
}
