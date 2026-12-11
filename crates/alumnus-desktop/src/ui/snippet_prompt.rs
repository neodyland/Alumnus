use std::rc::Rc;

use alumnus_client_core::snippet::{SnippetExpansionError, SnippetTemplate};
use gpui::{
    App, Context, Entity, FocusHandle, ScrollHandle, Subscription, WeakEntity, Window, div,
    prelude::*, px,
};
use gpui_component::{
    Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use mf2::{Message, native::NativeI18n};

use crate::{
    tr,
    ui::{
        self,
        confirmation_dialog::{dialog_frame, dialog_heading},
    },
};

type ApplyValues = Box<dyn FnOnce(SnippetSubmission, &mut Window, &mut App)>;
type ClearValues = Box<dyn FnOnce(&mut App)>;

pub(crate) struct SnippetPromptOptions {
    pub title: String,
    pub action_label: String,
    pub template: Rc<SnippetTemplate>,
    pub initial_values: Vec<String>,
    pub on_clear: Option<ClearValues>,
}

pub(crate) struct SnippetSubmission {
    pub script: String,
    pub values: Vec<String>,
}

pub(crate) struct SnippetPrompt {
    prompt: WeakEntity<InputPrompt>,
    focus: FocusHandle,
}

impl SnippetPrompt {
    pub(crate) fn cancel(self, window: &mut Window, cx: &mut App) {
        if self
            .prompt
            .update(cx, |prompt, _| {
                prompt.cancelled = true;
                prompt.apply = None;
            })
            .is_ok()
            && self.focus.contains_focused(window, cx)
        {
            window.close_dialog(cx);
        }
    }
}

pub(crate) fn prompt_for_values(
    window: &mut Window,
    cx: &mut App,
    messages: Rc<NativeI18n>,
    options: SnippetPromptOptions,
    apply: impl FnOnce(SnippetSubmission, &mut Window, &mut App) + 'static,
) -> Option<SnippetPrompt> {
    let SnippetPromptOptions {
        title,
        action_label,
        template,
        initial_values,
        on_clear,
    } = options;
    let mut initial_values = initial_values.into_iter();
    let prompt = cx.new(|cx| {
        let inputs: Vec<_> = template
            .inputs()
            .iter()
            .map(|field| {
                let value = initial_values
                    .next()
                    .unwrap_or_else(|| field.default_value.clone());
                cx.new(|cx| InputState::new(window, cx).default_value(value))
            })
            .collect();
        let subscriptions = inputs
            .iter()
            .map(|input| {
                cx.subscribe(input, |_: &mut InputPrompt, _, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
            })
            .collect();
        InputPrompt {
            template,
            inputs,
            messages,
            title,
            action_label,
            close_focus: cx.focus_handle(),
            clear_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            apply_focus: cx.focus_handle(),
            apply: Some(Box::new(apply)),
            on_clear,
            cancelled: false,
            _restore_focus: None,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    });
    let first = prompt.read(cx).inputs.first().cloned();
    let handle = prompt.downgrade();
    window.open_dialog(cx, move |dialog, window, _| {
        let prompt = prompt.clone();
        let keyboard = prompt.clone();
        dialog_frame(dialog)
            .w((window.viewport_size().width - px(40.)).min(px(500.)))
            .on_ok(move |_, window, cx| {
                keyboard.update(cx, |prompt, cx| {
                    if prompt.apply_focus.is_focused(window) {
                        prompt.submit(window, cx)
                    } else if prompt.clear_focus.is_focused(window) {
                        prompt.clear(window, cx);
                        false
                    } else {
                        prompt.close_focus.is_focused(window)
                            || prompt.cancel_focus.is_focused(window)
                    }
                })
            })
            .content(move |content, _, _| content.gap_0().child(prompt.clone()))
    });
    let focus = window.focused(cx)?;
    handle
        .update(cx, |prompt, cx| {
            let dialog_focus = focus.clone();
            prompt._restore_focus =
                Some(cx.on_focus_in(&focus, window, move |prompt, window, cx| {
                    if prompt.cancelled {
                        let focus = dialog_focus.clone();
                        window.defer(cx, move |window, cx| {
                            // A dialog above this one may have taken focus again.
                            if focus.contains_focused(window, cx) {
                                window.close_dialog(cx);
                            }
                        });
                    }
                }));
        })
        .ok()?;
    if let Some(first) = first {
        let focus = focus.clone();
        window.defer(cx, move |window, cx| {
            if focus.is_focused(window) {
                first.update(cx, |input, cx| input.focus(window, cx));
            }
        });
    }
    Some(SnippetPrompt {
        prompt: handle,
        focus,
    })
}

struct InputPrompt {
    template: Rc<SnippetTemplate>,
    inputs: Vec<Entity<InputState>>,
    messages: Rc<NativeI18n>,
    title: String,
    action_label: String,
    close_focus: FocusHandle,
    clear_focus: FocusHandle,
    cancel_focus: FocusHandle,
    apply_focus: FocusHandle,
    apply: Option<ApplyValues>,
    on_clear: Option<ClearValues>,
    cancelled: bool,
    _restore_focus: Option<Subscription>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl InputPrompt {
    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn result(&self, cx: &App) -> Result<SnippetSubmission, String> {
        let values: Vec<_> = self
            .inputs
            .iter()
            .map(|input| input.read(cx).value().to_string())
            .collect();
        let name = |index: usize| self.template.inputs()[index].name.as_str();
        let script = self.template.expand(&values).map_err(|error| match error {
            SnippetExpansionError::MissingInput(index) => {
                self.text(tr!("snippet_input_missing", name = name(index)))
            }
            SnippetExpansionError::InvalidInput(index) => {
                self.text(tr!("snippet_input_invalid_value", name = name(index)))
            }
            SnippetExpansionError::InvalidScript => self.text(tr!("snippet_input_invalid_result")),
        })?;
        Ok(SnippetSubmission { script, values })
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Ok(submission) = self.result(cx)
            && let Some(apply) = self.apply.take()
        {
            window.defer(cx, move |window, cx| apply(submission, window, cx));
            true
        } else {
            false
        }
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in &self.inputs {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if let Some(clear) = self.on_clear.take() {
            clear(cx);
        }
        if let Some(first) = self.inputs.first() {
            first.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }
}

impl Render for InputPrompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let feedback = self.result(cx).err();
        let disabled = feedback.is_some();
        let can_clear = self.on_clear.is_some()
            || self
                .inputs
                .iter()
                .any(|input| !input.read(cx).value().is_empty());
        div()
            .flex()
            .flex_col()
            .child(dialog_heading(
                self.title.clone(),
                self.text(tr!("close")),
                Some(&self.close_focus),
                false,
                window,
            ))
            .child(
                ui::vertical_scroll(div().id("snippet-input-values"), &self.scroll)
                    .max_h((window.viewport_size().height - px(245.)).clamp(px(70.), px(360.)))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px(px(30.))
                    .py_3()
                    .children(self.template.inputs().iter().zip(&self.inputs).map(
                        |(field, input)| {
                            let label = if field.optional {
                                self.text(tr!(
                                    "snippet_input_optional_label",
                                    name = field.name.as_str()
                                ))
                            } else {
                                format!("{} *", field.name)
                            };
                            ui::FloatingField::input(input, label)
                                .always_raised()
                                .background(ui::CANVAS)
                        },
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px(px(30.))
                    .pt_2()
                    .pb_5()
                    .children(feedback.map(|message| {
                        div()
                            .text_size(px(ui::TEXT_SM))
                            .text_color(ui::MUTED.rgb())
                            .child(message)
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("clear-snippet-inputs")
                                    .ghost()
                                    .h(px(ui::FIELD_HEIGHT))
                                    .label(self.text(tr!("snippet_input_clear")))
                                    .disabled(!can_clear)
                                    .track_focus(&self.clear_focus)
                                    .on_click(cx.listener(|prompt, _, window, cx| {
                                        prompt.clear(window, cx);
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("cancel-snippet-inputs")
                                    .ghost()
                                    .h(px(ui::FIELD_HEIGHT))
                                    .label(self.text(tr!("cancel")))
                                    .track_focus(&self.cancel_focus)
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("apply-snippet-inputs")
                                    .primary()
                                    .h(px(ui::FIELD_HEIGHT))
                                    .label(self.action_label.clone())
                                    .disabled(disabled)
                                    .track_focus(&self.apply_focus)
                                    .on_click(cx.listener(|prompt, _, window, cx| {
                                        if prompt.submit(window, cx) {
                                            window.close_dialog(cx);
                                        }
                                    })),
                            ),
                    ),
            )
    }
}
