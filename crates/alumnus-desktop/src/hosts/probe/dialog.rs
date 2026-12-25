use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use alumnus_client_core::ssh::probe::Outcome;
use alumnus_sync_protocol::{Document, EntityKind};
use gpui::{
    App, Entity, FontWeight, ScrollHandle, Subscription, Task, WeakEntity, Window, div, prelude::*,
    px,
};
use gpui_component::{
    Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
};
use mf2::{Message, native::NativeI18n};

use super::{
    super::{
        Hosts, Library, Uuid,
        platform::PlatformBadge,
        tabs::{RecentHost, ServiceSession},
    },
    CONCURRENCY, Deletion, Group, HOST_TIMEOUT, ProbeHost, ProbeRun, Status,
};
use crate::{
    sessions::Session,
    tr,
    ui::{
        self, MUTED,
        confirmation_dialog::{dialog_frame, dialog_heading},
    },
};

pub(in crate::hosts) struct ProbeDialog {
    hosts: WeakEntity<Hosts>,
    messages: Rc<NativeI18n>,
    run: ProbeRun,
    started: bool,
    trust_new_host_keys: bool,
    probes: HashMap<usize, RunningProbe>,
    scroll: ScrollHandle,
    _hosts_updates: Subscription,
}

struct RunningProbe {
    _session: Entity<Session>,
    _updates: Subscription,
    _timeout: Task<()>,
}

impl Hosts {
    pub(in crate::hosts) fn open_probe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<_> = self
            .matching_profiles(cx)
            .into_iter()
            .filter_map(|(library, document)| match document {
                Document::Profile { id, name, .. } if document.ssh_enabled() => {
                    Some(ProbeHost::new(library, *id, name.clone()))
                }
                _ => None,
            })
            .collect();
        if hosts.is_empty() || window.has_active_dialog(cx) {
            return;
        }
        self.flush_editor(cx);
        let owner = cx.entity();
        let messages = self.messages.clone();
        let dialog = cx.new(|cx| ProbeDialog {
            _hosts_updates: cx.observe(&owner, |_, _, cx| cx.notify()),
            hosts: owner.downgrade(),
            messages,
            run: ProbeRun { hosts },
            started: false,
            trust_new_host_keys: false,
            probes: HashMap::new(),
            scroll: ScrollHandle::new(),
        });
        window.open_dialog(cx, move |frame, window, _| {
            let content = dialog.clone();
            let closing = dialog.clone();
            dialog_frame(frame)
                .w((window.viewport_size().width - px(40.)).min(px(560.)))
                .on_ok(|_, _, _| false)
                .on_close(move |_, _, cx| closing.update(cx, |dialog, cx| dialog.stop(cx)))
                .content(move |frame, _, _| frame.gap_0().child(content.clone()))
        });
    }
}

/// The vault batches still to delete, shared with the callback of the batch in progress.
type RemovalQueue = Rc<RefCell<Vec<(Library, HashSet<Uuid>)>>>;

/// Deletes one vault's batch after another. The chain does not depend on the dialog, so the
/// deletion finishes in the background when the dialog closes.
fn remove_batches(
    hosts: WeakEntity<Hosts>,
    batches: RemovalQueue,
    dialog: WeakEntity<ProbeDialog>,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((library, ids)) = batches.borrow_mut().pop() else {
        return;
    };
    let (next_hosts, next_batches, next_dialog) = (hosts.clone(), batches.clone(), dialog.clone());
    let started = hosts
        .update(cx, |hosts, cx| {
            hosts.remove_hosts(
                library,
                &ids,
                window,
                cx,
                None,
                Box::new(move |_, removed, window, cx| {
                    let removed: Option<HashSet<_>> = removed.map(|keys| {
                        keys.into_iter()
                            .filter(|key| key.kind == EntityKind::Profile)
                            .map(|key| key.id)
                            .collect()
                    });
                    // The next batch writes through `Hosts`, which is still updating here.
                    window.defer(cx, move |window, cx| {
                        let _ = next_dialog.update(cx, |dialog, cx| {
                            dialog.run.finish_removal(library, removed.as_ref());
                            cx.notify();
                        });
                        remove_batches(next_hosts, next_batches, next_dialog, window, cx);
                    });
                }),
            )
        })
        .unwrap_or(false);
    if !started {
        let _ = dialog.update(cx, |dialog, cx| {
            dialog.run.finish_removal(library, None);
            cx.notify();
        });
        remove_batches(hosts, batches, dialog, window, cx);
    }
}

impl ProbeDialog {
    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.started {
            self.started = true;
            self.fill(window, cx);
            cx.notify();
        }
    }

    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while self.probes.len() < CONCURRENCY
            && let Some(index) = self.run.next_waiting()
        {
            self.launch(index, window, cx);
        }
    }

    fn launch(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let host = RecentHost {
            library: self.run.hosts[index].library,
            id: self.run.hosts[index].id,
        };
        let service = ServiceSession::Probe {
            trust_new_host_keys: self.trust_new_host_keys,
        };
        let session = self
            .hosts
            .update(cx, |hosts, cx| {
                let document = hosts.saved_host(host)?.clone();
                hosts.create_service_session(host.library, &document, service, window, cx)
            })
            .ok()
            .flatten();
        let Some(session) = session else {
            self.run.finish(index, Outcome::Failed);
            return;
        };
        session.update(cx, |session, cx| session.start_if_ready(window, cx));
        if let Some(outcome) = session.read(cx).probe_outcome() {
            self.run.finish(index, outcome);
            return;
        }
        let updates = cx.observe_in(&session, window, move |dialog, session, window, cx| {
            if let Some(outcome) = session.read(cx).probe_outcome() {
                dialog.finish(index, outcome, window, cx);
            }
        });
        let clock = cx.background_executor().clone();
        let timed_out = session.downgrade();
        let timeout = cx.spawn_in(window, async move |dialog, cx| {
            clock.timer(HOST_TIMEOUT).await;
            let _ = dialog.update_in(cx, |dialog, window, cx| {
                let outcome = timed_out
                    .read_with(cx, |session, _| session.probe_timeout_outcome())
                    .unwrap_or(Outcome::Unreachable);
                dialog.finish(index, outcome, window, cx);
            });
        });
        self.probes.insert(
            index,
            RunningProbe {
                _session: session,
                _updates: updates,
                _timeout: timeout,
            },
        );
    }

    fn finish(
        &mut self,
        index: usize,
        outcome: Outcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.run.finish(index, outcome) {
            return;
        }
        // The observer or timer that reported the outcome is still running inside the probe.
        cx.defer_in(window, move |dialog, window, cx| {
            dialog.probes.remove(&index);
            dialog.fill(window, cx);
            cx.notify();
        });
        // The probe remembered the detected OS, which the host list shows.
        let _ = self.hosts.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.run.stop();
        self.probes.clear();
        cx.notify();
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let batches = Rc::new(RefCell::new(self.run.begin_removal()));
        let hosts = self.hosts.clone();
        let dialog = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            remove_batches(hosts, batches, dialog, window, cx);
        });
        cx.notify();
    }

    fn status_label(&self, host: &ProbeHost) -> String {
        match host.deletion {
            Deletion::Removed => return self.text(tr!("probe_deleted")),
            Deletion::NotRemoved => return self.text(tr!("probe_delete_failed")),
            Deletion::Offered { .. } | Deletion::Removing => {}
        }
        match host.status {
            Status::Waiting => self.text(tr!("probe_waiting")),
            Status::Probing => self.text(tr!("probe_running")),
            Status::Stopped => self.text(tr!("probe_stopped")),
            Status::Done(Outcome::Reached(Some(platform))) => {
                PlatformBadge::from(platform).label.to_owned()
            }
            Status::Done(Outcome::Reached(None)) => self.text(tr!("probe_reached_unknown")),
            Status::Done(Outcome::Unreachable) => self.text(tr!("probe_unreachable")),
            Status::Done(Outcome::JumpHostUnreachable) => {
                self.text(tr!("probe_jump_host_unreachable"))
            }
            Status::Done(Outcome::NeedsSignIn) => self.text(tr!("probe_needs_sign_in")),
            Status::Done(Outcome::NeedsVerification) => self.text(tr!("probe_needs_verification")),
            Status::Done(Outcome::Failed) => self.text(tr!("probe_failed")),
        }
    }

    fn status_row(
        &self,
        index: usize,
        host: &ProbeHost,
        selectable: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let removable = selectable
            && matches!(host.deletion, Deletion::Offered { .. })
            && host.group().is_some();
        let removing = self.run.removing();
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(30.))
            .child(div().flex_1().min_w_0().when_else(
                removable,
                |row| {
                    row.child(
                        Checkbox::new(("probe-delete", index))
                            .label(host.name.clone())
                            .checked(host.checked())
                            .disabled(removing)
                            .on_click(cx.listener(move |dialog, _: &bool, _, cx| {
                                dialog.run.toggle(index);
                                cx.notify();
                            })),
                    )
                },
                |row| row.truncate().child(host.name.clone()),
            ))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.status_label(host)),
            )
    }

    fn result_group(
        &self,
        group: Group,
        heading: String,
        detail: String,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let rows: Vec<_> = self
            .run
            .hosts
            .iter()
            .enumerate()
            .filter(|(_, host)| host.group() == Some(group))
            .map(|(index, host)| self.status_row(index, host, true, cx))
            .collect();
        (!rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(heading))
                .child(
                    div()
                        .text_size(px(ui::TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(detail),
                )
                .children(rows)
        })
    }

    fn body(&self, cx: &Context<Self>) -> impl IntoElement {
        let total = self.run.hosts.len();
        let body = div().flex().flex_col().gap_3();
        if !self.started {
            return body
                .child(self.text(tr!("probe_hosts_intro", count = total as u64)))
                .child(
                    div()
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("probe_hosts_unattended"))),
                )
                .child(
                    Checkbox::new("probe-trust-new-host-keys")
                        .label(self.text(tr!("probe_trust_new_host_keys")))
                        .checked(self.trust_new_host_keys)
                        .on_click(cx.listener(|dialog, checked: &bool, _, cx| {
                            dialog.trust_new_host_keys = *checked;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_size(px(ui::TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("probe_trust_new_host_keys_detail"))),
                );
        }
        if !self.run.is_finished() {
            return body
                .child(div().font_weight(FontWeight::SEMIBOLD).child(self.text(tr!(
                    "probe_progress",
                    done = self.run.completed() as u64,
                    total = total as u64
                ))))
                .children(
                    self.run
                        .hosts
                        .iter()
                        .enumerate()
                        .map(|(index, host)| self.status_row(index, host, false, cx)),
                );
        }
        let unreachable = self.result_group(
            Group::Unreachable,
            self.text(tr!("probe_unreachable_heading")),
            self.text(tr!("probe_unreachable_detail")),
            cx,
        );
        let attention = self.result_group(
            Group::Attention,
            self.text(tr!("probe_attention_heading")),
            self.text(tr!("probe_attention_detail")),
            cx,
        );
        let nothing = unreachable.is_none() && attention.is_none();
        body.child(div().font_weight(FontWeight::SEMIBOLD).child(self.text(tr!(
            "probe_detected_summary",
            count = self.run.detected() as u64
        ))))
        .children(unreachable)
        .children(attention)
        .when(nothing, |body| {
            body.child(
                div()
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("probe_nothing_to_delete"))),
            )
        })
    }

    fn actions(&self, cx: &Context<Self>) -> impl IntoElement {
        let row = div().flex().justify_end().gap_2();
        if !self.started {
            return row
                .child(
                    Button::new("cancel-probe")
                        .ghost()
                        .label(self.text(tr!("cancel")))
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    Button::new("start-probe")
                        .primary()
                        .label(self.text(tr!("probe_start")))
                        .on_click(cx.listener(|dialog, _, window, cx| dialog.start(window, cx))),
                );
        }
        if !self.run.is_finished() {
            return row.child(
                Button::new("stop-probe")
                    .outline()
                    .label(self.text(tr!("probe_stop")))
                    .on_click(cx.listener(|dialog, _, _, cx| dialog.stop(cx))),
            );
        }
        let checked = self.run.checked();
        let busy = self
            .hosts
            .upgrade()
            .is_none_or(|hosts| hosts.read(cx).storage_busy());
        row.child(
            Button::new("close-probe")
                .ghost()
                .label(self.text(tr!("close")))
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .when(checked > 0 || self.run.removing(), |row| {
            row.child(
                Button::new("delete-probed-hosts")
                    .danger()
                    .label(self.text(tr!("probe_delete", count = checked as u64)))
                    .loading(self.run.removing())
                    .disabled(checked == 0 || busy || self.run.removing())
                    .on_click(cx.listener(|dialog, _, window, cx| dialog.delete(window, cx))),
            )
        })
    }
}

impl Render for ProbeDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .child(dialog_heading(
                self.text(tr!("probe_hosts_title")),
                self.text(tr!("close")),
                None,
                false,
                window,
            ))
            .child(
                ui::vertical_scroll(div().id("probe-hosts"), &self.scroll)
                    .max_h((window.viewport_size().height - px(200.)).max(px(120.)))
                    .px_6()
                    .py_4()
                    .child(self.body(cx)),
            )
            .child(div().px_6().pb_4().child(self.actions(cx)))
    }
}
