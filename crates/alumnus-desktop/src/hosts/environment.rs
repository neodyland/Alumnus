use alumnus_sync_protocol::{EnvironmentVariable, MAX_ENVIRONMENT_VARIABLES, validate_environment};
use gpui::{App, Div, Entity, FontWeight, ScrollHandle, Subscription, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use uuid::Uuid;

use super::{Editor, Hosts};
use crate::{
    tr,
    ui::{self, FIELD_HEIGHT, FIELD_ICON_GAP, MUTED},
};

pub(super) struct EnvironmentEditor {
    pub(super) saved: Vec<EnvironmentVariable>,
    draft: Option<Vec<VariableRow>>,
    scroll: ScrollHandle,
}

impl EnvironmentEditor {
    pub(super) fn new(saved: Vec<EnvironmentVariable>) -> Self {
        Self {
            saved,
            draft: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn close(&mut self) {
        self.draft = None;
    }

    fn values(&self, cx: &App) -> Option<Vec<EnvironmentVariable>> {
        let variables: Vec<_> = self
            .draft
            .as_ref()?
            .iter()
            .map(|row| EnvironmentVariable {
                name: row.name.read(cx).value().trim().to_owned(),
                value: row.value.read(cx).value().to_string(),
            })
            .collect();
        validate_environment(&variables).ok()?;
        Some(variables)
    }
}

struct VariableRow {
    id: Uuid,
    name: Entity<InputState>,
    value: Entity<InputState>,
    _updates: [Subscription; 2],
}

impl VariableRow {
    fn new(name: &str, value: &str, window: &mut Window, cx: &mut Context<Hosts>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let value = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let updates = [&name, &value].map(|input| {
            cx.subscribe(input, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
        });
        Self {
            id: Uuid::new_v4(),
            name,
            value,
            _updates: updates,
        }
    }
}

impl Hosts {
    pub(super) fn environment_field(
        &self,
        environment: &EnvironmentEditor,
        inherited: &[EnvironmentVariable],
        enabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        let empty = environment.saved.is_empty();
        let title = self.text(tr!("environment_variable"));
        let values = if empty { inherited } else { &environment.saved };
        let mut label = if values.is_empty() {
            title.clone()
        } else {
            summarize_environment(values)
        };
        if empty && !inherited.is_empty() {
            label = self.text(tr!("inherited_setting_value", value = label.as_str()));
        }
        let accessible_label = if values.is_empty() {
            title
        } else {
            self.text(tr!("field_value", label = title, value = label.as_str()))
        };
        ui::field_frame(Button::new("host-environment").ghost().w_full(), false)
            .disabled(!enabled)
            .accessibility_label(accessible_label)
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(FIELD_ICON_GAP))
                    .child(ui::icon(IconName::SquareTerminal, 14.).text_color(MUTED.rgb()))
                    .child(
                        div()
                            .truncate()
                            .when(empty, |text| text.text_color(MUTED.rgb()))
                            .child(label),
                    ),
            )
            .on_click(cx.listener(|hosts, _, window, cx| hosts.open_environment(window, cx)))
    }

    pub(super) fn environment_panel(
        &self,
        panel: Div,
        editor: &Editor,
        writable: bool,
        cx: &Context<Self>,
    ) -> Div {
        let environment = &editor.connection.environment;
        let Some(rows) = environment.draft.as_ref() else {
            return panel;
        };
        let enabled = writable && self.can_edit_draft();
        let values = environment.values(cx);
        let can_save = enabled
            && values
                .as_ref()
                .is_some_and(|values| values != &environment.saved);
        let show_error = values.is_none()
            && rows
                .iter()
                .all(|row| !row.name.read(cx).value().trim().is_empty());
        let label = editor.name.read(cx).value();
        let destination = if label.trim().is_empty() {
            editor
                .profile
                .as_ref()
                .map(|profile| profile.host.read(cx).value())
                .unwrap_or_default()
        } else {
            label
        };
        let intro = if editor.group.is_some() {
            self.text(tr!("environment_intro_group"))
        } else if destination.trim().is_empty() {
            self.text(tr!("environment_intro"))
        } else {
            self.text(tr!("environment_intro_host", host = destination.as_str()))
        };
        panel
            .capture_key_down(
                cx.listener(|hosts, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                        hosts.close_environment(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                ui::inspector_header()
                    .pl_3()
                    .gap_2()
                    .child(
                        ui::icon_button(
                            "environment-back",
                            IconName::ArrowLeft,
                            self.text(tr!("environment_back")),
                        )
                        .ghost()
                        .on_click(
                            cx.listener(|hosts, _, window, cx| hosts.close_environment(window, cx)),
                        ),
                    )
                    .child(ui::inspector_title(self.text(tr!("environment_variables"))))
                    .when(writable, |header| {
                        header.child(
                            ui::library_toolbar_button("save-environment")
                                .primary()
                                .label(self.text(tr!("save")))
                                .disabled(!can_save)
                                .on_click(cx.listener(|hosts, _, window, cx| {
                                    hosts.save_environment(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                ui::vertical_scroll(div().id("environment-variables-body"), &environment.scroll)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .p_3()
                    .child(
                        ui::section_surface()
                            .gap_2()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(intro))
                            .child(ui::field_label(self.text(tr!("environment_server_help"))))
                            .when(writable, |section| {
                                section.child(
                                    ui::library_toolbar_button("add-environment-variable")
                                        .label(self.text(tr!("add_environment_variable")))
                                        .w_full()
                                        .h(px(FIELD_HEIGHT))
                                        .disabled(
                                            !enabled || rows.len() >= MAX_ENVIRONMENT_VARIABLES,
                                        )
                                        .on_click(cx.listener(|hosts, _, window, cx| {
                                            hosts.add_environment_row(window, cx)
                                        })),
                                )
                            }),
                    )
                    .children(
                        rows.iter()
                            .map(|row| self.environment_row(row, writable, enabled, cx)),
                    )
                    .when(show_error, |body| {
                        body.child(
                            div()
                                .text_color(ui::ERROR.rgb())
                                .child(self.text(tr!("environment_invalid"))),
                        )
                    }),
            )
    }

    fn environment_row(
        &self,
        row: &VariableRow,
        writable: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let id = row.id;
        ui::section_surface()
            .id(gpui::SharedString::from(format!(
                "environment-variable-{id}"
            )))
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("environment_variable_name"))),
                    )
                    .when(writable, |title| {
                        title.child(
                            ui::icon_button(
                                "remove-environment-variable",
                                IconName::X,
                                self.text(tr!("remove_environment_variable")),
                            )
                            .ghost()
                            .disabled(!enabled)
                            .on_click(cx.listener(
                                move |hosts, _, _, cx| {
                                    if hosts.environment_writable()
                                        && let Some(rows) = hosts
                                            .active_environment_mut()
                                            .and_then(|environment| environment.draft.as_mut())
                                    {
                                        rows.retain(|row| row.id != id);
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                    }),
            )
            .child(
                ui::FloatingField::input(&row.name, self.text(tr!("environment_variable_name")))
                    .disabled(!enabled),
            )
            .child(
                ui::FloatingField::input(&row.value, self.text(tr!("environment_variable_value")))
                    .disabled(!enabled),
            )
    }

    fn active_environment_mut(&mut self) -> Option<&mut EnvironmentEditor> {
        Some(&mut self.editor.as_mut()?.connection.environment)
    }

    fn environment_writable(&self) -> bool {
        !self.pending
            && !self.moving_storage
            && self.delete.is_none()
            && self
                .editor
                .as_ref()
                .is_some_and(|editor| self.cloud.can_write(editor.library))
    }

    fn open_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit_draft() {
            return;
        }
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let environment = &editor.connection.environment;
        if environment.saved.is_empty() && !self.cloud.can_write(editor.library) {
            return;
        }
        let rows = environment
            .saved
            .iter()
            .map(|variable| VariableRow::new(&variable.name, &variable.value, window, cx))
            .collect();
        if let Some(environment) = self.active_environment_mut() {
            environment.scroll.set_offset(gpui::Point::default());
            environment.draft = Some(rows);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn add_environment_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.environment_writable() {
            return;
        }
        if let Some(environment) = self.active_environment_mut()
            && let Some(rows) = &mut environment.draft
            && rows.len() < MAX_ENVIRONMENT_VARIABLES
        {
            let row = VariableRow::new("", "", window, cx);
            cx.focus_view(&row.name, window);
            rows.push(row);
            environment.scroll.scroll_to_item(rows.len());
            cx.notify();
        }
    }

    fn close_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(environment) = self.active_environment_mut() {
            environment.close();
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn save_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.environment_writable() {
            return;
        }
        if let Some(environment) = self.active_environment_mut()
            && let Some(values) = environment.values(cx)
            && values != environment.saved
        {
            environment.saved = values;
            self.close_environment(window, cx);
            self.flush_editor(cx);
        }
    }
}

pub(in crate::hosts) fn summarize_environment(variables: &[EnvironmentVariable]) -> String {
    let mut variables: Vec<_> = variables.iter().collect();
    variables.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    variables
        .iter()
        .map(|variable| format!("{}={}", variable.name, variable.value))
        .collect::<Vec<_>>()
        .join(", ")
}
