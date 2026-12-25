use super::*;
use crate::{
    sessions::SessionTabStatus,
    ui::confirmation_dialog::{Confirmation, confirm_action},
};
use gpui::{Div, FontWeight, div, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
};
use std::collections::HashMap;

fn row() -> Div {
    div().flex().items_center().gap_3().min_w_0()
}
fn note(text: String) -> Div {
    div()
        .text_size(px(ui::TEXT_SM))
        .text_color(ui::MUTED.rgb())
        .child(text)
}

impl Hosts {
    pub(in crate::hosts) fn agents_label(&self) -> String {
        let count = self.agents.jobs.len() + self.agents.shared.len();
        if count == 0 {
            self.text(tr!("ai_agents"))
        } else {
            self.text(tr!("agents_busy", count = count as u64))
        }
    }

    pub(in crate::hosts) fn agents_workspace(&self, cx: &Context<Self>) -> impl IntoElement {
        let state = &self.agents;
        let mut hosts: Vec<_> = self.agent_hosts().collect();
        hosts.sort_by_cached_key(|host| host.name.to_lowercase());
        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(850.))
            .w_full()
            .flex_shrink_0()
            .when_some(state.error.clone(), |body, error| {
                body.child(div().text_color(ui::ERROR.rgb()).child(error))
            });
        if state.access.is_some() {
            body = body.child(
                ui::section(self.text(tr!("agents_shared_tabs")))
                    .child(note(self.text(tr!("agents_shared_hint"))))
                    .children(state.shared.iter().filter_map(|(&id, share)| {
                        let client = state.clients.get(&share.owner)?;
                        Some(
                            row()
                                .child(ui::record_labels(
                                    share.host.name.clone(),
                                    client.label.clone(),
                                ))
                                .child(
                                    Button::new(gpui::SharedString::from(format!(
                                        "agent-open-{id}"
                                    )))
                                    .label(self.text(tr!("open_ssh_tab")))
                                    .on_click(cx.listener(move |hosts, _, window, cx| {
                                        hosts.switch_tab(Some(id), window, cx)
                                    })),
                                )
                                .child(
                                    Button::new(gpui::SharedString::from(format!(
                                        "agent-stop-{id}"
                                    )))
                                    .label(self.text(tr!("agents_unshare")))
                                    .on_click(cx.listener(move |hosts, _, _, cx| {
                                        hosts.unshare_agent_tab(id, cx)
                                    })),
                                ),
                        )
                    })),
            );
        }
        if !state.jobs.is_empty() {
            body = body.child(ui::section(self.text(tr!("agents_active"))).children(
                state.jobs.iter().map(|(&id, job)| {
                    let waiting =
                        job.session.read(cx).tab_status() == SessionTabStatus::AwaitingInput;
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            row()
                                .child(ui::record_labels(
                                    format!("{}  ·  {}", job.call.request.tool(), job.host.name),
                                    job.host.summary(),
                                ))
                                .child(
                                    Button::new(gpui::SharedString::from(format!(
                                        "cancel-agent-{id}"
                                    )))
                                    .label(self.text(tr!("cancel")))
                                    .on_click(cx.listener(move |hosts, _, _, cx| {
                                        hosts.cancel_agent(id, cx)
                                    })),
                                ),
                        )
                        .when(waiting, |item| {
                            item.child(note(self.text(tr!("agents_awaiting")))).child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .h(px(530.))
                                    .child(job.session.clone()),
                            )
                        })
                }),
            ));
        }
        body = body
            .child(self.agent_access(&hosts, cx))
            .child(self.agent_setup(cx))
            .child(self.agent_history(&hosts, cx));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(ui::library_toolbar().child(ui::inspector_title(self.text(tr!("ai_agents")))))
            .child(
                ui::vertical_scroll(div().id("ai-agents-scroll"), &state.scroll)
                    .flex_1()
                    .min_h_0()
                    .p_5()
                    .child(div().flex().justify_center().child(body)),
            )
    }

    fn agent_access(&self, hosts: &[Host], cx: &Context<Self>) -> Div {
        let state = &self.agents;
        let enabled = state.access.is_some();
        let draft = &state.draft;
        let mode = draft.mode();
        let all = mode == AccessMode::All;
        let blocklist = mode == AccessMode::Blocklist;
        let count = hosts.iter().filter(|host| draft.allows(host)).count();
        let blocked_count = hosts.iter().filter(|host| draft.blocks(host)).count();
        let scope = match mode {
            AccessMode::All => self.text(tr!("agents_all")),
            AccessMode::Selected => self.text(tr!("agents_selection", count = count as u64)),
            AccessMode::Blocklist => self.text(tr!(
                "agents_blocklist_selection",
                count = blocked_count as u64
            )),
        };
        let mut section = ui::section_surface()
            .child(
                row()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("agents_title"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_color(if enabled { ui::SUCCESS } else { ui::MUTED }.rgb())
                            .child(if enabled {
                                self.text(tr!("agents_on"))
                            } else {
                                self.text(tr!("agents_off"))
                            }),
                    )
                    .when(enabled, |bar| {
                        bar.child(
                            Button::new("agents-disable")
                                .label(self.text(tr!("agents_disable")))
                                .on_click(
                                    cx.listener(|hosts, _, _, cx| hosts.stop_agents(true, cx)),
                                ),
                        )
                    }),
            )
            .child(note(self.text(tr!("agents_intro"))))
            .child(
                div()
                    .text_color(ui::WARNING.rgb())
                    .child(self.text(tr!("agents_warning"))),
            );
        if !state.editing {
            return section
                .child(
                    row().child(div().flex_1().child(scope)).child(
                        Button::new("agents-edit")
                            .label(self.text(tr!("edit")))
                            .on_click(cx.listener(|hosts, _, window, cx| {
                                hosts.agents.editing = true;
                                hosts
                                    .agents
                                    .search
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                cx.notify();
                            })),
                    ),
                )
                .child(note(self.text(if draft.manage_hosts {
                    tr!("agents_host_changes_on")
                } else {
                    tr!("agents_host_changes_off")
                })))
                .child(note(self.text(if draft.manage_forwarding {
                    tr!("agents_forwarding_changes_on")
                } else {
                    tr!("agents_forwarding_changes_off")
                })))
                .when(all, |part| {
                    part.child(note(self.text(tr!("agents_all_detail"))))
                })
                .when(!all, |part| {
                    let listed: Vec<_> = if blocklist {
                        hosts.iter().filter(|host| draft.blocks(host)).collect()
                    } else {
                        hosts.iter().filter(|host| draft.allows(host)).collect()
                    };
                    part.when(blocklist, |part| {
                        part.child(note(self.text(tr!("agents_blocklist_detail"))))
                    })
                    .children(listed.into_iter().map(|host| {
                        row().child(ui::record_labels(host.name.clone(), host.summary()))
                    }))
                });
        }
        let buttons = [
            (AccessMode::Selected, self.text(tr!("agents_selected"))),
            (AccessMode::Blocklist, self.text(tr!("agents_blocklist"))),
            (AccessMode::All, self.text(tr!("agents_all"))),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (mode, label))| {
            Button::new(("agents-scope", index))
                .label(label)
                .on_click(cx.listener(move |hosts, _, _, cx| {
                    hosts.agents.draft.set_mode(mode);
                    cx.notify();
                }))
        })
        .collect();
        let selected_scope = match mode {
            AccessMode::Selected => 0,
            AccessMode::Blocklist => 1,
            AccessMode::All => 2,
        };
        section = section.child(ui::segments("agents-scope", buttons, selected_scope, cx));
        if all {
            section = section.child(note(self.text(tr!("agents_all_detail"))));
        } else {
            let query = state.search.read(cx).value().trim().to_lowercase();
            let matches: Vec<_> = hosts.iter().filter(|host| host.matches(&query)).collect();
            let rescope = if blocklist {
                blocked_count != draft.blocked.len()
            } else {
                count != draft.selected.len()
            };
            section = section
                .when(blocklist, |part| {
                    part.child(note(self.text(tr!("agents_blocklist_detail"))))
                })
                .child(ui::field(
                    self.text(tr!("sftp_search_hosts")),
                    &state.search,
                ))
                .when(matches.is_empty(), |part| {
                    part.child(note(self.text(tr!("agents_no_hosts"))))
                })
                .when(rescope, |part| {
                    part.child(note(self.text(if blocklist {
                        tr!("agents_rescope_blocked")
                    } else {
                        tr!("agents_rescope")
                    })))
                })
                .child(
                    ui::vertical_scroll(div().id("agents-hosts"), &state.hosts_scroll)
                        .occlude()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w_full()
                        .max_h(px(255.))
                        .flex_shrink_0()
                        .children(matches.into_iter().enumerate().map(|(i, host)| {
                            let key = host.id.clone();
                            let fingerprint = host.endpoint();
                            row().py_1().child(
                                Checkbox::new(("agent-host", i))
                                    .checked(if blocklist {
                                        draft.blocks(host)
                                    } else {
                                        draft.allows(host)
                                    })
                                    .label(format!("{}  ·  {}", host.name, host.summary()))
                                    .on_click(cx.listener(move |hosts, checked: &bool, _, cx| {
                                        let listed = if blocklist {
                                            &mut hosts.agents.draft.blocked
                                        } else {
                                            &mut hosts.agents.draft.selected
                                        };
                                        if *checked {
                                            listed.insert(key.clone(), fingerprint.clone());
                                        } else {
                                            listed.remove(&key);
                                        }
                                        cx.notify();
                                    })),
                            )
                        })),
                );
        }
        section = section.child(
            row().pt_1().child(
                Checkbox::new("agents-manage-hosts")
                    .checked(draft.manage_hosts)
                    .label(self.text(tr!("agents_manage_hosts")))
                    .on_click(cx.listener(|hosts, checked: &bool, _, cx| {
                        hosts.agents.draft.manage_hosts = *checked;
                        cx.notify();
                    })),
            ),
        );
        section = section.child(note(self.text(tr!("agents_manage_hosts_detail"))));
        section = section.child(
            row().pt_1().child(
                Checkbox::new("agents-manage-forwarding")
                    .checked(draft.manage_forwarding)
                    .label(self.text(tr!("agents_manage_forwarding")))
                    .on_click(cx.listener(|hosts, checked: &bool, _, cx| {
                        hosts.agents.draft.manage_forwarding = *checked;
                        cx.notify();
                    })),
            ),
        );
        section = section.child(note(self.text(tr!("agents_manage_forwarding_detail"))));
        section.child(
            row()
                .child(div().flex_1().child(note(scope)))
                .when(enabled, |actions| {
                    actions.child(
                        Button::new("agents-reset")
                            .ghost()
                            .label(self.text(tr!("cancel")))
                            .on_click(cx.listener(|hosts, _, _, cx| {
                                hosts.agents.draft =
                                    hosts.agents.access.clone().unwrap_or_default();
                                hosts.agents.editing = false;
                                cx.notify();
                            })),
                    )
                })
                .child(
                    Button::new("agents-apply")
                        .primary()
                        .disabled(
                            (mode == AccessMode::Selected
                                && count == 0
                                && !draft.manage_hosts
                                && !draft.manage_forwarding)
                                || self.library_store.database.is_none(),
                        )
                        .label(if enabled {
                            self.text(tr!("agents_apply"))
                        } else {
                            self.text(tr!("agents_enable"))
                        })
                        .on_click(
                            cx.listener(|hosts, _, window, cx| hosts.confirm_agents(window, cx)),
                        ),
                ),
        )
    }

    fn confirm_agents(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mut access = self.agents.draft.clone();
        match access.mode() {
            AccessMode::Selected => {
                let selected = self
                    .agent_hosts()
                    .filter(|host| access.allows(host))
                    .map(|host| (host.id.clone(), host.endpoint()))
                    .collect();
                access.selected = selected;
            }
            AccessMode::Blocklist => {
                let blocked = self
                    .agent_hosts()
                    .filter(|host| access.blocks(host))
                    .map(|host| (host.id.clone(), host.endpoint()))
                    .collect();
                access.blocked = blocked;
            }
            AccessMode::All => {}
        }
        let scope = self.text(match access.mode() {
            AccessMode::All => tr!("agents_warning_all"),
            AccessMode::Selected => tr!("agents_warning_some"),
            AccessMode::Blocklist => tr!("agents_warning_blocked"),
        });
        let scope = if access.manage_hosts {
            format!(
                "{} {}",
                scope,
                self.text(tr!("agents_manage_hosts_warning"))
            )
        } else {
            scope
        };
        let scope = if access.manage_forwarding {
            format!(
                "{} {}",
                scope,
                self.text(tr!("agents_manage_forwarding_warning"))
            )
        } else {
            scope
        };
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.text(tr!("agents_confirm")),
                description: self.text(tr!("agents_consent", scope = scope.as_str())),
                action_id: "grant-agent-access",
                action_label: self.text(tr!("agents_allow")),
                enabled: access.mode() != AccessMode::Selected
                    || !access.selected.is_empty()
                    || access.manage_hosts
                    || access.manage_forwarding,
                destructive: true,
            },
            move |hosts, window, cx| hosts.start_agents(access.clone(), true, window, cx),
        );
    }

    fn agent_history(&self, hosts: &[Host], cx: &Context<Self>) -> Div {
        let labels: HashMap<_, _> = hosts
            .iter()
            .map(|host| (host.id.as_str(), host.name.as_str()))
            .collect();
        ui::section_surface()
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("agents_history"))),
                    )
                    .when(!self.agents.history.is_empty(), |row| {
                        row.child(
                            Button::new("agents-clear")
                                .ghost()
                                .label(self.text(tr!("agents_clear")))
                                .on_click(cx.listener(|hosts, _, _, cx| {
                                    hosts.agents.history.clear();
                                    hosts.queue_activity_save(cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(note(self.text(tr!("agents_history_detail"))))
            .when(self.agents.history.is_empty(), |body| {
                body.child(note(self.text(tr!("agents_empty"))))
            })
            .children(self.agents.history.iter().map(|entry| {
                let name = entry.host.as_deref().map(|key| {
                    labels
                        .get(key)
                        .map(|s| (*s).to_owned())
                        .unwrap_or_else(|| self.text(tr!("agents_missing")))
                });
                let label = name.map_or_else(
                    || entry.tool.clone(),
                    |name| format!("{}  ·  {}", entry.tool, name),
                );
                row()
                    .child(ui::record_labels(
                        label,
                        crate::session_logs::timestamp(entry.time),
                    ))
                    .child(note(entry.outcome.clone()))
            }))
    }
}
