use alumnus_sync_protocol::{MAX_SNIPPET_INPUTS, SnippetInputEscape};
use gpui::{Div, div, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    switch::Switch,
};
use gpui_kit_assets::IconName;

use super::*;
use crate::ui;

pub(super) struct InputEditor {
    id: Uuid,
    name: Entity<InputState>,
    default_value: Entity<InputState>,
    optional: bool,
    escape: SnippetInputEscape,
    _subscriptions: [Subscription; 2],
}

impl InputEditor {
    pub(super) fn new(
        input: SnippetInput,
        draft: Uuid,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).default_value(input.name));
        let default_value =
            cx.new(|cx| InputState::new(window, cx).default_value(input.default_value));
        let subscriptions = [&name, &default_value].map(|state| {
            cx.subscribe(state, move |hosts, _, event, cx| {
                if matches!(event, InputEvent::Change) && hosts.input_editor_mut(draft).is_some() {
                    hosts.schedule_snippet_save(cx);
                }
            })
        });
        Self {
            id: Uuid::new_v4(),
            name,
            default_value,
            optional: input.optional,
            escape: input.escape,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn definition(&self, cx: &App) -> SnippetInput {
        SnippetInput {
            name: self.name.read(cx).value().trim().to_owned(),
            default_value: self.default_value.read(cx).value().to_string(),
            optional: self.optional,
            escape: self.escape,
        }
    }
}

impl Hosts {
    fn input_editor_mut(&mut self, draft: Uuid) -> Option<&mut SnippetEditor> {
        let editor = self.snippets.editor.as_ref()?;
        if editor.draft != draft
            || editor.script.is_none()
            || editor.move_to.is_some()
            || self.pending
            || self.moving_storage
            || !self.snippets.show_editor
            || !self.cloud.can_write(editor.library)
        {
            return None;
        }
        self.snippets.editor.as_mut()
    }

    pub(super) fn snippet_inputs_editor(
        &self,
        editor: &SnippetEditor,
        writable: bool,
        cx: &Context<Self>,
    ) -> Div {
        let draft = editor.draft;
        let writable = writable && editor.move_to.is_none() && !self.moving_storage;
        ui::section(self.text(tr!("snippet_input_fields")))
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(ui::MUTED.rgb())
                    .child(self.text(tr!("snippet_input_help", placeholder = "{{name}}"))),
            )
            .children(editor.inputs.iter().map(|input| {
                let id = input.id;
                let optional = self.text(tr!("snippet_input_optional"));
                div()
                    .id(gpui::SharedString::from(format!("snippet-input-{id}")))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        ui::FloatingField::input(&input.name, self.text(tr!("snippet_input_name")))
                            .disabled(!writable),
                    )
                    .child(
                        ui::FloatingField::input(
                            &input.default_value,
                            self.text(tr!("snippet_input_default")),
                        )
                        .disabled(!writable),
                    )
                    .child(self.snippet_input_escape(input, draft, writable, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(optional.clone())
                                    .child(
                                        Switch::new("snippet-input-optional")
                                            .accessibility_label(optional)
                                            .checked(input.optional)
                                            .disabled(!writable)
                                            .on_change(cx.listener(
                                                move |hosts, &optional, _, cx| {
                                                    if let Some(editor) =
                                                        hosts.input_editor_mut(draft)
                                                        && let Some(input) = editor
                                                            .inputs
                                                            .iter_mut()
                                                            .find(|input| input.id == id)
                                                    {
                                                        input.optional = optional;
                                                        hosts.schedule_snippet_save(cx);
                                                    }
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                ui::icon_button(
                                    "remove-snippet-input",
                                    IconName::Trash,
                                    self.text(tr!("snippet_input_remove")),
                                )
                                .ghost()
                                .disabled(!writable)
                                .on_click(cx.listener(
                                    move |hosts, _, _, cx| {
                                        if let Some(editor) = hosts.input_editor_mut(draft) {
                                            editor.inputs.retain(|input| input.id != id);
                                            hosts.schedule_snippet_save(cx);
                                        }
                                    },
                                )),
                            ),
                    )
            }))
            .when(writable, |section| {
                section.child(
                    Button::new("add-snippet-input")
                        .link()
                        .w_full()
                        .label(self.text(tr!("snippet_input_add")))
                        .disabled(editor.inputs.len() >= MAX_SNIPPET_INPUTS)
                        .on_click(cx.listener(move |hosts, _, window, cx| {
                            let Some(editor) = hosts.input_editor_mut(draft) else {
                                return;
                            };
                            if editor.inputs.len() >= MAX_SNIPPET_INPUTS {
                                return;
                            }
                            let input = InputEditor::new(
                                SnippetInput {
                                    name: String::new(),
                                    default_value: String::new(),
                                    optional: false,
                                    escape: SnippetInputEscape::default(),
                                },
                                draft,
                                window,
                                cx,
                            );
                            cx.focus_view(&input.name, window);
                            editor.inputs.push(input);
                            hosts.schedule_snippet_save(cx);
                        })),
                )
            })
    }

    fn snippet_input_escape(
        &self,
        input: &InputEditor,
        draft: Uuid,
        writable: bool,
        cx: &Context<Self>,
    ) -> Div {
        let id = input.id;
        let current = input.escape;
        let label = self.text(tr!("snippet_input_escape"));
        let choices = [
            (
                SnippetInputEscape::Posix,
                self.text(tr!("snippet_input_escape_posix")),
            ),
            (
                SnippetInputEscape::PowerShell,
                self.text(tr!("snippet_input_escape_powershell")),
            ),
            (
                SnippetInputEscape::None,
                self.text(tr!("snippet_input_escape_none")),
            ),
        ];
        let selected = choices
            .iter()
            .find(|(mode, _)| *mode == current)
            .map(|(_, name)| name.clone())
            .unwrap_or_default();
        let weak = cx.weak_entity();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(label.clone())
            .child(
                Button::new("snippet-input-escape")
                    .outline()
                    .label(selected.clone())
                    .accessibility_label(self.text(tr!(
                        "field_value",
                        label = label.as_str(),
                        value = selected.as_str()
                    )))
                    .disabled(!writable)
                    .dropdown_menu(move |menu, _, _| {
                        choices.iter().fold(menu, |menu, (mode, name)| {
                            let mode = *mode;
                            let weak = weak.clone();
                            menu.item(
                                PopupMenuItem::new(name.clone())
                                    .checked(mode == current)
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |hosts, cx| {
                                            if let Some(editor) = hosts.input_editor_mut(draft)
                                                && let Some(input) = editor
                                                    .inputs
                                                    .iter_mut()
                                                    .find(|input| input.id == id)
                                            {
                                                input.escape = mode;
                                                hosts.schedule_snippet_save(cx);
                                            }
                                        });
                                    }),
                            )
                        })
                    }),
            )
    }
}
