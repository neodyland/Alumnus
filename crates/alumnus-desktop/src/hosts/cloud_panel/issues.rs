use alumnus_client_core::replica::{Resolution, SyncIssue, SyncIssueKind};

use gpui::{SharedString, px};
use gpui_component::{Disableable as _, button::ButtonVariants as _};

use crate::ui::BORDER;

use crate::hosts::*;

use gpui::{Div, FontWeight, Role};

use crate::{terminal, ui::SURFACE};

struct FieldChange {
    field: String,
    cloud: String,
    local: String,
}

impl Hosts {
    pub(super) fn sync_issues_panel(
        &self,
        library: Library,
        issues: &[SyncIssue],
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let disabled = !self.cloud.can_write(library) || self.pending || self.autosave.busy();
        div()
            .id(SharedString::from(format!("sync-issues-{library:?}")))
            .flex()
            .flex_col()
            .gap_4()
            .children(
                [SyncIssueKind::Rejected, SyncIssueKind::Conflict]
                    .into_iter()
                    .filter_map(|kind| {
                        let mut matching = issues
                            .iter()
                            .enumerate()
                            .filter(|(_, issue)| issue.kind == kind)
                            .peekable();
                        matching.peek()?;
                        let title = match kind {
                            SyncIssueKind::Conflict => self.text(tr!("conflicts")),
                            SyncIssueKind::Rejected => self.text(tr!("sync_rejected_status")),
                        };
                        Some(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .id(("sync-issue-heading", kind as usize))
                                        .role(Role::Heading)
                                        .aria_label(title.clone())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .children(matching.map(|(index, issue)| {
                                    self.sync_issue_card(library, index, issue, disabled, cx)
                                })),
                        )
                    }),
            )
    }

    fn sync_issue_card(
        &self,
        library: Library,
        index: usize,
        issue: &SyncIssue,
        disabled: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = issue.local.key();
        let remote = issue.remote.as_ref().map(|change| &change.mutation);
        let local_doc = document(&issue.local);
        let cloud_doc = remote.and_then(document);
        let fields = local_doc
            .zip(cloud_doc)
            .map_or_else(Vec::new, |(local, cloud)| {
                self.changed_sync_fields(library, cloud, local)
            });
        let rejected = issue.kind == SyncIssueKind::Rejected;
        let (retry, accept, resolution) = if rejected {
            (
                self.text(tr!("sync_retry_edit")),
                self.text(tr!("sync_discard_edit")),
                Resolution::Retry,
            )
        } else {
            (
                self.text(tr!("keep_my_edit")),
                self.text(tr!("use_cloud_version")),
                Resolution::KeepLocal,
            )
        };
        let card = div()
            .id(("sync-issue-card", index))
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .rounded(px(crate::ui::SECTION_RADIUS))
            .border_1()
            .border_color(BORDER.rgb())
            .bg(SURFACE.rgb());
        let card = if rejected {
            let name = local_doc.or(cloud_doc).map_or_else(
                || self.text(tr!("record_deleted")),
                |document| self.document_summary(document),
            );
            let description = self.text(tr!("sync_rejected_edit"));
            let detail = issue
                .reason
                .as_deref()
                .filter(|reason| !reason.trim().is_empty() && *reason != "Invalid sync operation")
                .map_or_else(
                    || self.text(tr!("sync_rejected_compatibility")),
                    str::to_owned,
                );
            card.child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(
                    div()
                        .id(("sync-rejection-description", index))
                        .role(Role::Label)
                        .aria_value(description.clone())
                        .text_size(px(crate::ui::TEXT_SM))
                        .child(description),
                )
                .child(
                    div()
                        .text_size(px(crate::ui::TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(detail),
                )
        } else {
            card.child(version(
                self.text(tr!("your_edit")),
                self.mutation_summary(library, Some(&issue.local)),
            ))
            .child(version(
                self.text(tr!("cloud_version")),
                self.mutation_summary(library, remote),
            ))
        };
        card.when(!fields.is_empty(), |card| {
            card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_t_1()
                    .border_color(BORDER.rgb())
                    .pt_3()
                    .children(fields.into_iter().enumerate().map(|(field_index, field)| {
                        let values = self.text(tr!(
                            "sync_value_change",
                            cloud = field.cloud.as_str(),
                            local = field.local.as_str(),
                        ));
                        div()
                            .id(("sync-field-change", field_index))
                            .role(Role::Label)
                            .aria_value(format!("{} · {values}", field.field))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .text_size(px(crate::ui::TEXT_SM))
                            .child(div().text_color(MUTED.rgb()).child(field.field))
                            .child(div().whitespace_normal().child(values))
                    })),
            )
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    Button::new(("resolve-sync-edit", index))
                        .label(retry)
                        .secondary()
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.resolve(library, key, resolution, cx);
                        })),
                )
                .child(
                    Button::new(("discard-sync-edit", index))
                        .label(accept)
                        .ghost()
                        .disabled(disabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.resolve(library, key, Resolution::UseCloud, cx);
                        })),
                ),
        )
    }

    fn changed_sync_fields(
        &self,
        library: Library,
        cloud: &Document,
        local: &Document,
    ) -> Vec<FieldChange> {
        let host = |id: &Uuid| {
            self.saved_host(super::super::tabs::RecentHost { library, id: *id })
                .map_or_else(
                    || id.to_string(),
                    |document| self.document_summary(document),
                )
        };
        match (cloud, local) {
            (
                Document::Snippet {
                    name: old,
                    script: old_script,
                    package_id: old_package,
                    targets: old_targets,
                    ..
                },
                Document::Snippet {
                    name,
                    script,
                    package_id,
                    targets,
                    ..
                },
            ) => {
                let package = |id: &Option<Uuid>| {
                    id.and_then(|id| {
                        self.library_documents(library)
                            .iter()
                            .find_map(|document| match document {
                                Document::SnippetPackage { id: key, name } if *key == id => {
                                    Some(name.clone())
                                }
                                _ => None,
                            })
                            .or_else(|| Some(id.to_string()))
                    })
                    .unwrap_or_else(|| self.text(tr!("snippet_no_package")))
                };
                return [
                    change(self.text(tr!("name")), old, name, String::clone),
                    change(
                        self.text(tr!("snippet_script")),
                        old_script,
                        script,
                        |value| crate::ui::visible_text(&value.replace("\r\n", "\n"), true),
                    ),
                    change(
                        self.text(tr!("snippet_package_details")),
                        old_package,
                        package_id,
                        package,
                    ),
                    change(
                        self.text(tr!("snippet_targets")),
                        old_targets,
                        targets,
                        |ids| ids.iter().map(&host).collect::<Vec<_>>().join(", "),
                    ),
                ]
                .into_iter()
                .flatten()
                .collect();
            }
            (
                Document::ForwardingRule {
                    name: old,
                    ssh_host: old_host,
                    forwarding: old_rule,
                    ..
                },
                Document::ForwardingRule {
                    name,
                    ssh_host,
                    forwarding,
                    ..
                },
            ) => {
                return [
                    change(self.text(tr!("name")), old, name, String::clone),
                    change(
                        self.text(tr!("forwarding_ssh_host")),
                        old_host,
                        ssh_host,
                        |id| {
                            id.as_ref()
                                .map_or_else(|| self.text(tr!("forwarding_host_missing")), host)
                        },
                    ),
                    change(
                        self.text(tr!("forwarding_bind_address")),
                        &old_rule.listen,
                        &forwarding.listen,
                        ToString::to_string,
                    ),
                    change(
                        self.text(tr!("forwarding_choose_type")),
                        &old_rule.mode,
                        &forwarding.mode,
                        |mode| {
                            use alumnus_sync_protocol::ForwardingMode;
                            self.text(match mode {
                                ForwardingMode::Local => tr!("forwarding_local"),
                                ForwardingMode::Remote => tr!("forwarding_remote"),
                                ForwardingMode::Dynamic => tr!("forwarding_dynamic"),
                            })
                        },
                    ),
                    change(
                        self.text(tr!("forwarding_set_destination")),
                        &old_rule.destination,
                        &forwarding.destination,
                        |destination| {
                            destination.as_ref().map_or_else(
                                || "—".into(),
                                |destination| {
                                    alumnus_sync_protocol::host_port(
                                        &destination.host,
                                        destination.port,
                                    )
                                },
                            )
                        },
                    ),
                ]
                .into_iter()
                .flatten()
                .collect();
            }
            (Document::SnippetPackage { name: old, .. }, Document::SnippetPackage { name, .. }) => {
                return change(self.text(tr!("name")), old, name, String::clone)
                    .into_iter()
                    .collect();
            }
            _ => {}
        }
        let (
            Document::Profile {
                name: old_name,
                host: old_host,
                port: old_port,
                username: old_username,
                group_id: old_group,
                backspace: old_backspace,
                terminal: old_terminal,
                tags: old_tags,
                jump_hosts: old_jumps,
                ..
            },
            Document::Profile {
                name,
                host,
                port,
                username,
                group_id,
                backspace,
                terminal,
                tags,
                jump_hosts,
                ..
            },
        ) = (cloud, local)
        else {
            if let (Document::Group { name: old, .. }, Document::Group { name: new, .. }) =
                (cloud, local)
            {
                return change(self.text(tr!("name")), old, new, String::clone)
                    .into_iter()
                    .collect();
            }
            return Vec::new();
        };
        let group_name = |id: &Option<Uuid>| {
            id.and_then(|group| {
                self.groups(library)
                    .find(|(id, _)| *id == group)
                    .map(|(_, name)| name.to_owned())
            })
            .unwrap_or_else(|| self.text(tr!("ungrouped")))
        };
        let format_jumps = |ids: &Option<Vec<Uuid>>| match ids.as_deref() {
            None => self.text(tr!("inherit_setting")),
            Some([]) => self.text(tr!("host_chain_direct")),
            Some(ids) => self.jump_summary(library, ids),
        };
        [
            change(self.text(tr!("name")), old_name, name, String::clone),
            change(self.text(tr!("host")), old_host, host, String::clone),
            change(self.text(tr!("port")), old_port, port, |port| {
                port.map(|value| value.to_string())
                    .unwrap_or_else(|| self.text(tr!("inherit_setting")))
            }),
            change(
                self.text(tr!("username")),
                old_username,
                username,
                String::clone,
            ),
            change(
                self.text(tr!("parent_group")),
                old_group,
                group_id,
                group_name,
            ),
            change(self.text(tr!("host_tags")), old_tags, tags, |tags| {
                tags.join(", ")
            }),
            change(
                self.text(tr!("host_chaining")),
                old_jumps,
                jump_hosts,
                format_jumps,
            ),
            change(
                self.text(tr!("host_backspace")),
                old_backspace,
                backspace,
                |mode| {
                    mode.map_or_else(
                        || self.text(tr!("inherit_setting")),
                        |mode| self.backspace_label(mode).to_string(),
                    )
                },
            ),
            change(
                self.text(tr!("terminal_encoding")),
                &old_terminal.encoding,
                &terminal.encoding,
                |encoding| {
                    encoding.map_or_else(
                        || self.text(tr!("inherit_setting")),
                        |encoding| terminal::encoding::label(encoding).to_owned(),
                    )
                },
            ),
            change(
                self.text(tr!("sync_color_theme")),
                &old_terminal.theme,
                &terminal.theme,
                |theme| {
                    theme.map_or_else(
                        || self.text(tr!("inherit_setting")),
                        |theme| terminal::appearance::theme_label(theme, &self.messages),
                    )
                },
            ),
            change(
                self.text(tr!("environment_variables")),
                &old_terminal.environment,
                &terminal.environment,
                |variables| environment::summarize_environment(variables),
            ),
            change(
                self.text(tr!("ssh")),
                &old_terminal.ssh_disabled,
                &terminal.ssh_disabled,
                |disabled| self.mosh_label(!disabled).to_string(),
            ),
            change(
                self.text(tr!("telnet")),
                &old_terminal.telnet,
                &terminal.telnet,
                |value| {
                    value.map_or_else(
                        || self.text(tr!("option_disabled")),
                        |settings| {
                            let encoding = settings.encoding.map_or_else(
                                || self.text(tr!("inherit_setting")),
                                |e| terminal::encoding::label(e).to_owned(),
                            );
                            let theme = settings.theme.map_or_else(
                                || self.text(tr!("inherit_setting")),
                                |t| terminal::appearance::theme_label(t, &self.messages),
                            );
                            format!("{} · {encoding} · {theme}", settings.port)
                        },
                    )
                },
            ),
            change(
                self.text(tr!("host_mosh")),
                &old_terminal.mosh,
                &terminal.mosh,
                |enabled| {
                    enabled.map_or_else(
                        || self.text(tr!("inherit_setting")),
                        |enabled| self.mosh_label(enabled).to_string(),
                    )
                },
            ),
        ]
        .into_iter()
        .flatten()
        .map(|mut field| {
            if field.cloud.is_empty() {
                field.cloud = self.text(tr!("sync_empty_value"));
            }
            if field.local.is_empty() {
                field.local = self.text(tr!("sync_empty_value"));
            }
            field
        })
        .collect()
    }
}

fn version(label: String, summary: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_size(px(crate::ui::TEXT_SM))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
        .child(summary)
}

fn document(mutation: &Mutation) -> Option<&Document> {
    match mutation {
        Mutation::Put { document } => Some(document),
        Mutation::Delete { .. } => None,
    }
}

fn change<T: PartialEq>(
    field: String,
    cloud: &T,
    local: &T,
    display: impl Fn(&T) -> String,
) -> Option<FieldChange> {
    (cloud != local).then(|| FieldChange {
        field,
        cloud: display(cloud),
        local: display(local),
    })
}
