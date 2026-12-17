use alumnus_sync_protocol::{Document, ForwardingMode};
use gpui::{Div, FontWeight, SharedString, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
};
use gpui_kit_assets::IconName;

use super::{
    diagram::{Diagram, Emphasis},
    state::{Editor, Step, host_label},
};
use crate::{
    hosts::{Hosts, profile_search},
    tr,
    ui::{self, ACCENT, ERROR, FIELD_HEIGHT, MUTED, SURFACE},
};

impl Hosts {
    pub(super) fn forwarding_editor(
        &self,
        editor: &Editor,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let title = if editor.original.is_some() {
            self.text(tr!("forwarding_edit_title"))
        } else if editor.step == Step::Type {
            self.text(tr!("forwarding_new_title"))
        } else {
            self.forwarding_title(editor.mode)
        };
        let disabled = self.pending || !self.cloud.can_write(editor.library);
        let panel = ui::inspector_panel(narrow).child(self.forwarding_header(title, cx));
        if editor.picking_host {
            return panel.child(self.forwarding_host_picker(editor, cx));
        }
        let progress = if cx.reduce_motion() {
            1.
        } else {
            let fraction = (editor.entered.elapsed().as_secs_f32() / 0.20).min(1.);
            if fraction < 1. {
                window.request_animation_frame();
            }
            1. - (1. - fraction).powi(4)
        };
        panel.child(
            ui::vertical_scroll(div().id("forwarding-editor"), &self.forwarding.panel_scroll)
                .flex_1()
                .min_h_0()
                .p_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .child(
                            div()
                                .rounded(px(ui::SECTION_RADIUS))
                                .bg(SURFACE.rgb())
                                .p_2()
                                .child(editor.storage.render(
                                    "forwarding-storage",
                                    self.text(tr!("host_storage")),
                                    disabled || editor.original.is_some(),
                                )),
                        )
                        .child(
                            self.forwarding_step(editor, disabled, cx)
                                .relative()
                                .left(px((1. - progress) * 9.))
                                .opacity(progress),
                        )
                        .when_some(self.forwarding.error.as_ref(), |body, error| {
                            body.child(div().text_color(ERROR.rgb()).child(error.clone()))
                        }),
                ),
        )
    }

    fn forwarding_step(&self, editor: &Editor, disabled: bool, cx: &Context<Self>) -> Div {
        let mode = editor.mode;
        let body = ui::section_surface().gap_3();
        if editor.step == Step::Form {
            return self.forwarding_form(body, editor, disabled, cx);
        }
        let empty = editor
            .ssh_host
            .is_none_or(|id| self.forwarding_host(editor.library, id).is_none());
        let (heading, detail, emphasis, can_continue) = match editor.step {
            Step::Type => (
                self.text(tr!("forwarding_choose_type")),
                self.forwarding_description(mode),
                Emphasis::All,
                true,
            ),
            Step::Listen => match mode {
                ForwardingMode::Remote => (
                    self.text(tr!("forwarding_remote_listener")),
                    self.text(tr!("forwarding_remote_listener_help")),
                    Emphasis::Listener,
                    editor.listen(cx).is_some(),
                ),
                _ => (
                    self.text(tr!("forwarding_local_listener")),
                    self.text(tr!("forwarding_local_listener_help")),
                    Emphasis::Listener,
                    editor.listen(cx).is_some(),
                ),
            },
            Step::Host => match mode {
                ForwardingMode::Remote => (
                    self.text(tr!("forwarding_select_remote_host")),
                    self.text(tr!("forwarding_remote_host_help")),
                    Emphasis::Listener,
                    true,
                ),
                _ => (
                    self.text(tr!("forwarding_select_ssh_host")),
                    self.text(tr!("forwarding_host_help")),
                    Emphasis::Host,
                    true,
                ),
            },
            Step::Destination => (
                self.text(tr!("forwarding_set_destination")),
                if mode == ForwardingMode::Remote {
                    self.text(tr!("forwarding_remote_target_help"))
                } else {
                    self.text(tr!("forwarding_local_target_help"))
                },
                Emphasis::Destination,
                editor.destination(cx).is_some(),
            ),
            Step::Form => unreachable!(),
        };
        let pick = editor.step == Step::Host && empty;
        body.when(editor.step != Step::Type, |body| {
            body.child(self.forwarding_back_button(cx))
        })
        .child(div().font_weight(FontWeight::BOLD).child(heading))
        .when(editor.step == Step::Type, |body| {
            body.child(self.forwarding_modes(mode, disabled, cx))
        })
        .child(Diagram {
            mode,
            emphasis,
            started: editor.entered,
        })
        .child(div().child(detail))
        .when(editor.step == Step::Listen, |body| {
            body.child(self.forwarding_listener(editor, disabled))
        })
        .when(editor.step == Step::Destination, |body| {
            body.child(self.forwarding_destination(editor, disabled))
        })
        .when(editor.step == Step::Host && !empty, |body| {
            body.child(self.forwarding_host_button(editor, disabled, cx))
        })
        .child(
            Button::new("forwarding-continue")
                .primary()
                .w_full()
                .h(px(FIELD_HEIGHT))
                .label(if pick {
                    self.text(tr!("forwarding_choose_host"))
                } else {
                    self.text(tr!("forwarding_continue"))
                })
                .disabled(disabled || !can_continue)
                .on_click(cx.listener(move |hosts, _, window, cx| {
                    if pick {
                        hosts.show_forwarding_hosts(window, cx);
                    } else {
                        hosts.advance_forwarding(window, cx);
                    }
                })),
        )
        .when(editor.step == Step::Type, |body| {
            body.child(
                Button::new("forwarding-skip")
                    .secondary()
                    .w_full()
                    .h(px(FIELD_HEIGHT))
                    .label(self.text(tr!("forwarding_skip")))
                    .disabled(disabled)
                    .on_click(cx.listener(|hosts, _, _, cx| {
                        if let Some(editor) = &mut hosts.forwarding.editor {
                            editor.wizard = false;
                            editor.advance(Step::Form);
                        }
                        cx.notify();
                    })),
            )
        })
    }

    fn forwarding_form(
        &self,
        body: Div,
        editor: &Editor,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mode = editor.mode;
        body.child(Diagram {
            mode,
            emphasis: Emphasis::Configured,
            started: editor.entered,
        })
        .when(editor.original.is_none(), |body| {
            body.child(self.forwarding_modes(mode, disabled, cx))
        })
        .child(
            ui::FloatingField::input(&editor.name, self.text(tr!("forwarding_name")))
                .background(SURFACE)
                .disabled(disabled),
        )
        .child(self.forwarding_listener(editor, disabled))
        .child(self.forwarding_host_button(editor, disabled, cx))
        .when(mode != ForwardingMode::Dynamic, |body| {
            body.child(self.forwarding_destination(editor, disabled))
        })
        .when(editor.original.is_none() && !editor.wizard, |body| {
            body.child(
                Button::new("save-forwarding")
                    .primary()
                    .label(self.text(tr!("save")))
                    .disabled(disabled || editor.document(cx).is_none())
                    .on_click(cx.listener(|hosts, _, _, cx| hosts.save_forwarding(cx))),
            )
        })
    }

    fn forwarding_modes(&self, mode: ForwardingMode, disabled: bool, cx: &Context<Self>) -> Div {
        let buttons = ForwardingMode::ALL
            .into_iter()
            .enumerate()
            .map(|(index, mode)| {
                Button::new(index)
                    .label(self.forwarding_mode(mode))
                    .disabled(disabled)
                    .on_click(cx.listener(move |hosts, _, window, cx| {
                        let name = hosts.forwarding_default_name(mode);
                        if let Some(editor) = &mut hosts.forwarding.editor
                            && editor.mode != mode
                        {
                            editor.mode = mode;
                            editor.entered = std::time::Instant::now();
                            if editor.step == Step::Type {
                                editor
                                    .name
                                    .update(cx, |input, cx| input.set_value(name, window, cx));
                            }
                            hosts.schedule_forwarding_save(cx);
                            cx.notify();
                        }
                    }))
            })
            .collect();
        ui::segments("forwarding-modes", buttons, mode as usize, cx)
    }

    fn forwarding_listener(&self, editor: &Editor, disabled: bool) -> Div {
        let port = if editor.mode == ForwardingMode::Remote {
            self.text(tr!("forwarding_remote_port"))
        } else {
            self.text(tr!("forwarding_local_port"))
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                ui::FloatingField::input(&editor.port, port)
                    .background(SURFACE)
                    .disabled(disabled),
            )
            .child(
                ui::FloatingField::input(&editor.bind, self.text(tr!("forwarding_bind_address")))
                    .background(SURFACE)
                    .disabled(disabled),
            )
    }

    fn forwarding_destination(&self, editor: &Editor, disabled: bool) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                ui::FloatingField::input(
                    &editor.destination,
                    self.text(tr!("forwarding_destination_host")),
                )
                .background(SURFACE)
                .disabled(disabled),
            )
            .child(
                ui::FloatingField::input(
                    &editor.destination_port,
                    self.text(tr!("forwarding_destination_port")),
                )
                .background(SURFACE)
                .disabled(disabled),
            )
    }

    fn forwarding_host_button(&self, editor: &Editor, disabled: bool, cx: &Context<Self>) -> Div {
        let name = editor
            .ssh_host
            .and_then(|id| self.forwarding_host(editor.library, id))
            .map(host_label);
        let label = name.unwrap_or_else(|| self.text(tr!("forwarding_choose_host")));
        ui::labeled_field(
            self.text(tr!("forwarding_ssh_host")),
            ui::field_frame(
                Button::new("choose-forwarding-host")
                    .ghost()
                    .w_full()
                    .icon(ui::icon(IconName::Server, 14.))
                    .label(label)
                    .disabled(disabled),
                false,
            )
            .on_click(cx.listener(|hosts, _, window, cx| hosts.show_forwarding_hosts(window, cx))),
        )
    }

    fn forwarding_host_picker(&self, editor: &Editor, cx: &Context<Self>) -> Div {
        let query = editor.search.read(cx).value().trim().to_lowercase();
        let mut matches: Vec<_> = self
            .library_documents(editor.library)
            .iter()
            .filter(|record| record.ssh_enabled())
            .filter_map(|record| {
                let Document::Profile {
                    id,
                    host,
                    port,
                    username,
                    ..
                } = record
                else {
                    return None;
                };
                profile_search::matches(record, &query).then(|| {
                    (
                        *id,
                        host_label(record),
                        self.endpoint_summary(
                            host,
                            crate::hosts::group_settings::profile_port(
                                *port,
                                &self.profile_group_defaults(editor.library, record),
                            ),
                            username,
                        ),
                    )
                })
            })
            .collect();
        matches.sort_by_cached_key(|(_, name, _)| name.to_lowercase());
        let is_empty = matches.is_empty();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p_4()
            .gap_3()
            .child(self.forwarding_back_button(cx))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(self.text(tr!("forwarding_choose_host"))),
            )
            .child(
                Input::new(&editor.search)
                    .h(px(ui::FIELD_HEIGHT))
                    .aria_label(self.text(tr!("sftp_search_hosts"))),
            )
            .child(
                ui::vertical_scroll(
                    div().id("forwarding-hosts-picker"),
                    &self.forwarding.panel_scroll,
                )
                .flex_1()
                .min_h_0()
                .gap_2()
                .flex()
                .flex_col()
                .when(is_empty, |body| {
                    body.child(
                        div()
                            .text_color(MUTED.rgb())
                            .py_3()
                            .child(self.text(tr!("forwarding_no_hosts"))),
                    )
                })
                .children(matches.into_iter().map(|(id, name, summary)| {
                    ui::record_card(
                        Button::new(SharedString::from(format!("forwarding-host-option-{id}")))
                            .ghost()
                            .w_full()
                            .justify_start()
                            .accessibility_label(name.clone())
                            .child(ui::record_card_content(
                                IconName::Server,
                                name,
                                Some(summary),
                            ))
                            .on_click(cx.listener(move |hosts, _, window, cx| {
                                hosts.pick_forwarding_host(id, window, cx)
                            })),
                        editor.ssh_host == Some(id),
                    )
                })),
            )
    }

    fn forwarding_back_button(&self, cx: &Context<Self>) -> Button {
        Button::new("forwarding-back")
            .ghost()
            .icon(ui::icon(IconName::ArrowLeft, 16.))
            .label(self.text(tr!("forwarding_back")))
            .text_color(ACCENT.rgb())
            .px_1()
            .on_click(cx.listener(|hosts, _, window, cx| {
                if let Some(editor) = &mut hosts.forwarding.editor {
                    if editor.picking_host {
                        editor.picking_host = false;
                    } else {
                        editor.advance(editor.back_step());
                    }
                    hosts
                        .forwarding
                        .panel_scroll
                        .set_offset(gpui::point(px(0.), px(0.)));
                    cx.notify();
                    hosts.focus_forwarding_step(window, cx);
                }
            }))
    }

    fn show_forwarding_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.forwarding.editor else {
            return;
        };
        editor.picking_host = true;
        editor
            .search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.forwarding
            .panel_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        let search = editor.search.clone();
        window.defer(cx, move |window, cx| {
            search.update(cx, |input, cx| input.focus(window, cx))
        });
        cx.notify();
    }

    fn pick_forwarding_host(
        &mut self,
        id: uuid::Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.forwarding.editor else {
            return;
        };
        editor.ssh_host = Some(id);
        editor.picking_host = false;
        if editor.step == Step::Host {
            self.advance_forwarding(window, cx);
        } else {
            self.schedule_forwarding_save(cx);
            cx.notify();
        }
    }

    fn advance_forwarding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.forwarding.editor else {
            return;
        };
        let step = editor.next_step();
        editor.advance(step);
        self.forwarding
            .panel_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        if step == Step::Form {
            self.save_forwarding(cx);
        }
        cx.notify();
        self.focus_forwarding_step(window, cx);
    }

    fn focus_forwarding_step(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.forwarding.editor else {
            return;
        };
        let input = match editor.step {
            Step::Listen => editor.port.clone(),
            Step::Destination => editor.destination.clone(),
            Step::Form => editor.name.clone(),
            _ => return,
        };
        window.defer(cx, move |window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx))
        });
    }

    fn forwarding_description(&self, mode: ForwardingMode) -> String {
        match mode {
            ForwardingMode::Local => self.text(tr!("forwarding_local_description")),
            ForwardingMode::Remote => self.text(tr!("forwarding_remote_description")),
            ForwardingMode::Dynamic => self.text(tr!("forwarding_dynamic_description")),
        }
    }
}
