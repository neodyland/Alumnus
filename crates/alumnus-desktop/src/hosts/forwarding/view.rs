use alumnus_sync_protocol::{Document, Forwarding, ForwardingMode, host_port};
use gpui::{Div, FontWeight, KeyDownEvent, SharedString, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::ContextMenuExt as _,
};
use gpui_kit_assets::IconName;

use super::state::{RuleKey, host_label};
use crate::hosts::Hosts;
use crate::{
    appearance::Appearance,
    library_usage::{Page, Sort},
};
use crate::{
    tr,
    ui::{self, CONTROL, ERROR, MUTED, SUCCESS},
};

impl Hosts {
    pub(in crate::hosts) fn forwarding_workspace(
        &mut self,
        narrow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.forwarding.open;
        let offset = self.forwarding.motion.offset(open, window, cx);
        if offset.is_none() {
            self.forwarding.editor = None;
            self.forwarding.shown_connection = None;
        }
        let body = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when(!narrow || !open, |page| {
                page.child(self.forwarding_library(cx, narrow))
            });
        body.children(offset.and_then(|offset| {
            let panel = if let Some(editor) = &self.forwarding.editor {
                self.forwarding_editor(editor, narrow, window, cx)
            } else {
                let key = self.forwarding.shown_connection?;
                self.forwarding_connection(key, narrow, cx)?
            };
            let panel = panel.when(!open, |panel| {
                panel
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right_0()
                    .when(narrow, |panel| panel.w_full())
            });
            Some(ui::slide_panel(panel, offset, !open))
        }))
    }

    fn forwarding_library(&self, cx: &Context<Self>, narrow: bool) -> impl IntoElement {
        let mut records: Vec<_> = self
            .library_records()
            .filter_map(|(library, document)| {
                let Document::ForwardingRule {
                    id,
                    name,
                    ssh_host,
                    forwarding,
                } = document
                else {
                    return None;
                };
                Some(((library, *id), name, *ssh_host, forwarding, document))
            })
            .collect();
        Sort::new(&self.appearance, Page::Forwarding, cx).by(
            &mut records,
            |(_, name, _, _, _)| name.to_lowercase(),
            |((library, _), _, _, _, document)| library.usage_item(document.key()),
        );
        let draft = self
            .forwarding
            .editor
            .as_ref()
            .filter(|draft| draft.original.is_none() && self.forwarding.open);
        let empty = records.is_empty() && draft.is_none();
        div()
            .id("forwarding-library")
            .track_focus(&self.forwarding.list_focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .on_key_down(cx.listener(|hosts, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter"
                    && !event.keystroke.modifiers.modified()
                    && let Some(key) = hosts.forwarding.selected
                {
                    hosts.activate_forwarding_rule(key, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                ui::library_toolbar()
                    .child(self.forwarding_new_button(cx))
                    .child(div().flex_1())
                    .child(Appearance::sort_button(
                        &self.appearance,
                        Page::Forwarding,
                        cx,
                    )),
            )
            .when_some(
                self.forwarding
                    .error
                    .as_ref()
                    .filter(|_| !self.forwarding.open),
                |column, error| {
                    column.child(
                        div()
                            .px_5()
                            .py_2()
                            .text_color(ERROR.rgb())
                            .child(error.clone()),
                    )
                },
            )
            .when(empty, |column| {
                column.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .px_5()
                        .child(ui::record_icon(IconName::ArrowLeftRight, 54., CONTROL))
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .child(self.text(tr!("forwarding_empty"))),
                        )
                        .child(
                            div()
                                .text_center()
                                .text_color(MUTED.rgb())
                                .child(self.text(tr!("forwarding_empty_description"))),
                        ),
                )
            })
            .when(!empty, |column| {
                column.child(
                    ui::vertical_scroll(
                        div().id("forwarding-rule-list"),
                        &self.forwarding.records_scroll,
                    )
                    .flex_1()
                    .min_h_0()
                    .pt_4()
                    .pb_5()
                    .px(ui::record_list_inset(narrow))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .pb_3()
                            .child(self.text(tr!("port_forwarding"))),
                    )
                    .child(
                        ui::record_rows(false)
                            .children(records.iter().map(
                                |&(key, name, ssh_host, forwarding, document)| {
                                    self.forwarding_card(
                                        key, name, ssh_host, forwarding, document, cx,
                                    )
                                },
                            ))
                            .children(draft.map(|draft| {
                                ui::record_card(div(), true)
                                    .w(px(ui::RECORD_WIDTH))
                                    .flex()
                                    .items_center()
                                    .px_3()
                                    .gap_3()
                                    .child(self.forwarding_badge(draft.mode))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(draft.name.read(cx).value()),
                                    )
                            })),
                    ),
                )
            })
    }

    fn forwarding_new_button(&self, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        let labels = ForwardingMode::ALL.map(|mode| self.forwarding_title(mode));
        let disabled = self.pending || self.library_store.database.is_none();
        ui::library_toolbar_split(
            ui::library_toolbar_action(
                "new-forwarding",
                IconName::Plus,
                self.text(tr!("forwarding_new")),
            )
            .disabled(disabled)
            .on_click(cx.listener(|hosts, _, window, cx| {
                hosts.new_forwarding(ForwardingMode::Local, window, cx);
            })),
            "new-forwarding-split",
            self.text(tr!("forwarding_new_options")),
            disabled,
            move |mut menu, _, _| {
                for (mode, label) in ForwardingMode::ALL.into_iter().zip(&labels) {
                    let owner = owner.clone();
                    let item = ui::popup_menu_item(label.clone(), IconName::ArrowLeftRight)
                        .on_click(move |_, window, cx| {
                            let owner = owner.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = owner
                                    .update(cx, |hosts, cx| hosts.new_forwarding(mode, window, cx));
                            });
                        });
                    menu = menu.item(item);
                }
                menu.min_w(px(204.))
            },
        )
    }

    fn forwarding_card(
        &self,
        key: RuleKey,
        name: &str,
        ssh_host: Option<uuid::Uuid>,
        forwarding: &Forwarding,
        document: &Document,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let active = self.forwarding.connections.get(&key);
        let live = active.is_some_and(|connection| connection.session.read(cx).forwarding_active());
        let closed =
            active.is_some_and(|connection| connection.session.read(cx).forwarding_closed());
        let selected = self.forwarding.selected == Some(key);
        let mode = forwarding.mode;
        let ssh_name = ssh_host
            .and_then(|id| self.forwarding_host(key.0, id))
            .map(host_label)
            .unwrap_or_else(|| self.text(tr!("forwarding_host_missing")));
        let summarized = self.forwarding_summary(forwarding, &ssh_name);
        let owner = cx.weak_entity();
        let action = if live {
            self.text(tr!("forwarding_stop"))
        } else {
            self.text(tr!("forwarding_start"))
        };
        let edit = self.text(tr!("edit"));
        let remove = self.text(tr!("remove_record"));
        let original = document.clone();
        let for_edit = original.clone();
        let can_edit = self.cloud.can_write(key.0);
        ui::record_card(
            div().id(SharedString::from(format!("forwarding-rule-{key:?}"))),
            selected,
        )
        .group("forwarding-card")
        .flex()
        .items_center()
        .w(px(ui::RECORD_WIDTH))
        .pr_2()
        .child(
            ui::record_card_button(Button::new("select-forwarding-rule"), false, selected, cx)
                .accessibility_label(name.to_owned())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .w_full()
                        .min_w_0()
                        .child(self.forwarding_badge(mode))
                        .child(ui::record_labels(name.to_owned(), summarized)),
                )
                .on_click(
                    cx.listener(move |hosts, event: &gpui::ClickEvent, window, cx| {
                        hosts.forwarding.selected = Some(key);
                        hosts.forwarding.list_focus.focus(window, cx);
                        if event.click_count() >= 2 {
                            hosts.activate_forwarding_rule(key, window, cx);
                        }
                        cx.notify();
                    }),
                ),
        )
        .when(live || closed, |row| {
            row.child(div().size(px(8.)).rounded_full().mr_2().bg(if live {
                SUCCESS.rgb()
            } else {
                ERROR.rgb()
            }))
        })
        .child(
            ui::icon_button("edit-forwarding-rule", IconName::Pencil, edit.clone())
                .ghost()
                .opacity(if selected { 1. } else { 0. })
                .group_hover("forwarding-card", |style| style.opacity(1.))
                .disabled(self.pending)
                .on_click(cx.listener(move |hosts, _, window, cx| {
                    let doc = for_edit.clone();
                    hosts.open_new_inspector(window, cx, move |hosts, window, cx| {
                        hosts.edit_forwarding(key.0, mode, Some(doc), window, cx);
                    });
                })),
        )
        .context_menu(move |menu, _, _| {
            let start = owner.clone();
            let edit_owner = owner.clone();
            let delete_owner = owner.clone();
            let edit_record = original.clone();
            let remove_record = original.clone();
            menu.item(
                ui::popup_menu_item(
                    action.clone(),
                    if live {
                        IconName::Square
                    } else {
                        IconName::Play
                    },
                )
                .on_click(move |_, window, cx| {
                    let start = start.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = start.update(cx, |hosts, cx| {
                            if live {
                                hosts.stop_forwarding(key, cx);
                            } else {
                                hosts.activate_forwarding_rule(key, window, cx);
                            }
                        });
                    });
                }),
            )
            .item(
                ui::popup_menu_item(edit.clone(), IconName::Pencil).on_click(
                    move |_, window, cx| {
                        let editor = edit_owner.clone();
                        let document = edit_record.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = editor.update(cx, |hosts, cx| {
                                hosts.open_new_inspector(window, cx, move |hosts, window, cx| {
                                    hosts.edit_forwarding(key.0, mode, Some(document), window, cx);
                                });
                            });
                        });
                    },
                ),
            )
            .item(
                ui::popup_menu_item(remove.clone(), IconName::Trash)
                    .disabled(!can_edit)
                    .on_click(move |_, window, cx| {
                        let _ = delete_owner.update(cx, |hosts, cx| {
                            hosts.request_delete(key.0, remove_record.clone(), window, cx)
                        });
                    }),
            )
        })
    }

    fn activate_forwarding_rule(
        &mut self,
        key: RuleKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_new_inspector(window, cx, move |hosts, window, cx| {
            if let Some(connection) = hosts.forwarding.connections.get(&key)
                && !connection.session.read(cx).forwarding_closed()
            {
                hosts.forwarding.editor = None;
                hosts.forwarding.open = true;
                hosts.forwarding.shown_connection = Some(key);
                connection
                    .session
                    .update(cx, |session, cx| session.activate(true, window, cx));
                cx.notify();
            } else {
                hosts.start_forwarding(key, window, cx);
            }
        });
    }

    fn forwarding_connection(&self, key: RuleKey, narrow: bool, cx: &Context<Self>) -> Option<Div> {
        let connection = self.forwarding.connections.get(&key)?;
        let Document::ForwardingRule {
            name, forwarding, ..
        } = self.library_documents(key.0).iter().find(
            |document| matches!(document, Document::ForwardingRule { id, .. } if *id == key.1),
        )?
        else {
            return None;
        };
        let active = connection.session.read(cx).forwarding_active();
        let host = self
            .forwarding_host(key.0, connection.ssh_host)
            .map(host_label)
            .unwrap_or_default();
        let title = if active {
            name.clone()
        } else {
            self.text(tr!("forwarding_starting", name = name.as_str()))
        };
        Some(
            ui::inspector_panel(narrow)
                .child(self.forwarding_header(title, cx))
                .when(!active, |panel| panel.child(connection.session.clone()))
                .when(active, |panel| {
                    panel.child(
                        div().p_4().child(
                            ui::section(self.text(tr!("forwarding_active")))
                                .child(self.forwarding_summary(forwarding, &host))
                                .child(
                                    Button::new("stop-forwarding")
                                        .secondary()
                                        .label(self.text(tr!("forwarding_stop")))
                                        .on_click(cx.listener(move |hosts, _, _, cx| {
                                            hosts.stop_forwarding(key, cx)
                                        })),
                                ),
                        ),
                    )
                }),
        )
    }

    pub(super) fn forwarding_header(&self, title: String, cx: &Context<Self>) -> Div {
        ui::inspector_header()
            .child(ui::inspector_title(title))
            .child(
                ui::inspector_close("close-forwarding", self.text(tr!("close_details")))
                    .disabled(self.pending)
                    .on_click(cx.listener(|hosts, _, window, cx| {
                        hosts.open_new_inspector(window, cx, |hosts, _, cx| {
                            hosts.close_forwarding(cx)
                        });
                    })),
            )
    }

    fn forwarding_badge(&self, mode: ForwardingMode) -> Div {
        let initial = match mode {
            ForwardingMode::Local => "L",
            ForwardingMode::Remote => "R",
            ForwardingMode::Dynamic => "D",
        };
        div()
            .size(px(ui::RECORD_ICON_SIZE))
            .flex_shrink_0()
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .bg(CONTROL.rgb())
            .flex()
            .items_center()
            .justify_center()
            .font_weight(FontWeight::BOLD)
            .child(initial)
    }

    fn forwarding_summary(&self, forwarding: &Forwarding, ssh: &str) -> String {
        let listen = forwarding.listen.to_string();
        let protocol = self.forwarding_mode(forwarding.mode);
        match &forwarding.destination {
            Some(destination) => format!(
                "{protocol} {listen} → {ssh} → {}",
                host_port(&destination.host, destination.port)
            ),
            None => format!("SOCKS5 {listen} → {ssh}"),
        }
    }
}
