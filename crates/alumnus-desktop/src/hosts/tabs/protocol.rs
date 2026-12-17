use super::*;
use crate::{
    credentials::{self, ProfileCredentials},
    terminal::telnet::{Login, Target as TelnetTarget},
};
use alumnus_client_core::private_vault::TelnetLogin;
use alumnus_sync_protocol::CredentialProtocol;
use gpui::Div;
use gpui_component::Disableable as _;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Protocol {
    Ssh,
    Mosh,
    Telnet,
}

impl Protocol {
    fn name(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::Mosh => "Mosh",
            Self::Telnet => "Telnet",
        }
    }
}

struct Row {
    kind: Protocol,
    port: Entity<InputState>,
    _update: Subscription,
}

impl Row {
    fn number(&self, cx: &App) -> Option<u16> {
        self.port
            .read(cx)
            .value()
            .trim()
            .parse()
            .ok()
            .filter(|n| *n != 0)
    }
}

enum Stage {
    Select,
    Loading,
    Confirm(Box<Confirmation>),
}

struct Confirmation {
    target: TelnetTarget,
    login: Option<Login>,
    error: Option<String>,
    source: Option<String>,
    usage: Option<crate::library_usage::Item>,
}

pub(in crate::hosts) struct Choice {
    id: Uuid,
    library: Library,
    document: Document,
    rows: Vec<Row>,
    selected: usize,
    stage: Stage,
    scroll: ScrollHandle,
}

fn protocols(document: &Document, defaults: &GroupSettings) -> Vec<(Protocol, u16)> {
    let mut result = vec![];
    if let Document::Profile { port, terminal, .. } = document {
        if document.ssh_enabled() {
            let port = super::super::group_settings::profile_port(*port, defaults);
            result.push((Protocol::Ssh, port));
            if terminal.mosh.or(defaults.mosh).unwrap_or(false) {
                result.push((Protocol::Mosh, port));
            }
        }
        if let Some(settings) = terminal.telnet {
            result.push((Protocol::Telnet, settings.port));
        }
    }
    result
}

impl Hosts {
    pub(super) fn choose_protocol(
        &mut self,
        library: Library,
        document: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let options = protocols(document, &self.profile_group_defaults(library, document));
        if options.is_empty() {
            self.error = Some(self.text(tr!("no_protocol")));
            cx.notify();
            return true;
        }
        if matches!(options.as_slice(), [(Protocol::Ssh, _)]) {
            return false;
        }
        self.show_protocols(
            library,
            document,
            options,
            self.active_launcher(),
            window,
            cx,
        );
        true
    }

    pub(super) fn telnet_source(&self, target: &TelnetTarget) -> Option<(Library, &Document)> {
        self.library_records().find(|(library, doc)| {
            library.usage_item(doc.key()) == target.usage
                && matches!(doc, Document::Profile { host, terminal, .. }
                    if *host == target.host && terminal.telnet.is_some())
        })
    }

    pub(super) fn duplicate_telnet(
        &mut self,
        target: TelnetTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let record = self
            .telnet_source(&target)
            .map(|(library, doc)| (library, doc.clone()));
        if let Some((library, document)) = record {
            self.show_protocols(
                library,
                &document,
                vec![(Protocol::Telnet, target.port)],
                None,
                window,
                cx,
            );
        }
    }

    fn show_protocols(
        &mut self,
        library: Library,
        document: &Document,
        options: Vec<(Protocol, u16)>,
        replace: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Document::Profile { name, .. } = document else {
            return;
        };
        let single = options.len() == 1;
        let id = replace.unwrap_or_else(Uuid::new_v4);
        let rows = options
            .into_iter()
            .enumerate()
            .map(|(index, (kind, number))| {
                let port =
                    cx.new(|cx| InputState::new(window, cx).default_value(number.to_string()));
                let update = cx.subscribe(&port, move |hosts, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change | InputEvent::Focus)
                        && let Some(choice) = hosts.choice_mut(id)
                    {
                        choice.selected = index;
                        cx.notify();
                    }
                });
                Row {
                    kind,
                    port,
                    _update: update,
                }
            })
            .collect();
        let tab = Tab {
            id,
            name: ui::visible_text(name, false),
            title: Default::default(),
            width: Default::default(),
            terminal_panel: TerminalPanel::default(),
            pane: TabPane::Protocol(Box::new(Choice {
                id,
                library,
                document: document.clone(),
                rows,
                selected: 0,
                stage: Stage::Select,
                scroll: ScrollHandle::new(),
            })),
        };
        self.install_tab(tab);
        self.switch_tab(Some(id), window, cx);
        if single {
            self.continue_protocol(id, window, cx);
        }
    }

    fn choice_mut(&mut self, id: Uuid) -> Option<&mut Choice> {
        let TabPane::Protocol(choice) =
            &mut self.shell.tabs.iter_mut().find(|tab| tab.id == id)?.pane
        else {
            return None;
        };
        Some(choice)
    }

    fn continue_protocol(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.choice_mut(id) else {
            return;
        };
        if !matches!(choice.stage, Stage::Select) {
            return;
        }
        let row = &choice.rows[choice.selected];
        let Some(port) = row.number(cx) else { return };
        let kind = row.kind;
        let library = choice.library;
        let mut document = choice.document.clone();
        if !self.cloud.can_read(library) {
            self.close_tab(id, window, cx);
            return;
        }
        let key = document.key();
        let defaults = self.profile_group_defaults(library, &document);
        let Document::Profile {
            port: ssh_port,
            host,
            terminal,
            backspace,
            ..
        } = &mut document
        else {
            return;
        };
        if kind != Protocol::Telnet {
            *ssh_port = Some(port);
            terminal.mosh = Some(kind == Protocol::Mosh);
            if let Some(connection) = self.profile_session(library, &document, cx)
                && self
                    .add_session_tab(connection, Some(id), window, cx)
                    .is_some()
            {
                self.switch_tab(Some(id), window, cx);
            }
            return;
        }
        let Some(settings) = terminal.telnet else {
            return;
        };
        let target = TelnetTarget {
            host: host.clone(),
            port,
            usage: library.usage_item(key),
            theme: settings.theme.or(defaults.theme),
            encoding: settings.encoding.or(defaults.encoding).unwrap_or_default(),
            backspace: backspace.or(defaults.backspace).unwrap_or_default(),
        };
        if port != settings.port {
            return self.start_telnet(id, target, None, window, cx);
        }
        let Some(scope) = self.credential_scope(library) else {
            self.close_tab(id, window, cx);
            return;
        };
        let association = credentials::telnet_id(&scope, key.id, host, port);
        let current = self
            .editor
            .as_ref()
            .and_then(|editor| editor.profile.as_ref())
            .map(|p| &p.telnet)
            .filter(|fields| fields.dirty(cx) && fields.association.as_ref() == Some(&association))
            .map(|fields| fields.snapshot(cx))
            .or_else(|| self.credential_writes.latest_telnet(&association));
        let vault = self.keychain.read(cx).login_vault(library.connection());
        let team = self.cloud.team_credential_access(library, key.id);
        if let Some(choice) = self.choice_mut(id) {
            choice.stage = Stage::Loading;
        }
        cx.notify();
        let endpoint = (target.host.clone(), target.port);
        let work = self.runtime.spawn(async move {
            if let Some(access) = team {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
                if let Some(record) = access
                    .for_protocol(CredentialProtocol::Telnet)
                    .load_before(deadline)
                    .await
                    && record.credentials.host == endpoint.0
                    && record.credentials.port == endpoint.1
                    && record
                        .credentials
                        .valid_for(CredentialProtocol::Telnet, |secret| secret.as_str())
                {
                    return Ok((
                        TelnetLogin {
                            username: Some(record.credentials.username),
                            password: record.credentials.password,
                            identity: None,
                        },
                        true,
                    ));
                }
            }
            let login = match current {
                Some(login) => login,
                None => {
                    crate::hosts::host_credentials::load_telnet_login(
                        &vault.ok_or(())?,
                        &association,
                    )
                    .await?
                }
            };
            Ok::<_, ()>((login, false))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await.unwrap_or(Err(()));
            let _ = this.update_in(cx, |hosts, window, cx| {
                hosts.offer_login(id, target, result, window, cx)
            });
        })
        .detach();
    }

    fn offer_login(
        &mut self,
        id: Uuid,
        target: TelnetTarget,
        result: Result<(TelnetLogin, bool), ()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.choice_mut(id) else {
            return;
        };
        let library = choice.library;
        let mut source = None;
        let mut usage = None;
        let result = result.and_then(|(login, shared)| {
            let value = if let Some(identity) = login.identity {
                let (_, record) = self
                    .keychain
                    .read(cx)
                    .telnet_identities(library.connection())
                    .find(|(id, _)| *id == identity)
                    .ok_or(())?;
                source = Some(record.label.clone());
                usage = Some(crate::library_usage::Item::Identity(
                    library.connection(),
                    identity,
                ));
                ProfileCredentials {
                    username: Some(record.username.clone()),
                    password: record.password.clone(),
                    ..Default::default()
                }
            } else {
                if shared {
                    source = Some(self.text(tr!("credential_storage_team")));
                } else if matches!(library, Library::Team(..)) {
                    source = Some(self.text(tr!("credential_storage_personal")));
                }
                ProfileCredentials {
                    username: login.username,
                    password: login.password,
                    ..Default::default()
                }
            };
            if let Some(name) = &value.username {
                source = Some(match source.take() {
                    Some(label) => format!("{label} · {name}"),
                    None => name.clone(),
                });
            }
            Ok(Some(value))
        });
        let (login, error) = match result {
            Ok(Some(value)) if value.username.is_some() || value.password.is_some() => {
                match Login::new(&value, target.encoding) {
                    Some(login) => (Some(login), None),
                    None => (None, Some(self.text(tr!("telnet_login_invalid")))),
                }
            }
            Err(()) => (None, Some(self.text(tr!("host_credentials_load_failed")))),
            _ => return self.start_telnet(id, target, None, window, cx),
        };
        if let Some(choice) = self.choice_mut(id) {
            choice.stage = Stage::Confirm(Box::new(Confirmation {
                target,
                login,
                error,
                source,
                usage,
            }));
            cx.notify();
        }
    }

    fn confirm_telnet(
        &mut self,
        id: Uuid,
        autofill: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.choice_mut(id) else {
            return;
        };
        let Stage::Confirm(confirmation) = std::mem::replace(&mut choice.stage, Stage::Loading)
        else {
            return;
        };
        let Confirmation {
            target,
            login,
            usage,
            ..
        } = *confirmation;
        if autofill
            && login.is_some()
            && let Some(usage) = usage
        {
            crate::library_usage::record(vec![usage], cx);
        }
        self.start_telnet(id, target, if autofill { login } else { None }, window, cx);
    }

    fn start_telnet(
        &mut self,
        id: Uuid,
        target: TelnetTarget,
        login: Option<Login>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.choice_mut(id) else {
            return;
        };
        let recent = RecentHost {
            library: choice.library,
            id: choice.document.key().id,
        };
        if !self.cloud.can_read(recent.library) {
            self.close_tab(id, window, cx);
            return;
        }
        let terminal = cx.new(|cx| {
            LocalTerminal::new(
                Source::Telnet(target, login),
                &self.runtime,
                self.messages.clone(),
                self.appearance.clone(),
                window,
                cx,
            )
        });
        let mut connected = false;
        let updates = cx.observe(&terminal, move |hosts, term, cx| {
            if !connected && term.read(cx).connected() {
                connected = true;
                hosts.remember_recent(recent);
            }
            cx.notify();
        });
        if let Some(tab) = self.shell.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.name.push_str(" · Telnet");
            tab.pane = TabPane::Local {
                terminal,
                _status_updates: updates,
            };
        }
        if self.shell.active_tab == Some(id) {
            self.switch_tab(Some(id), window, cx);
        }
        cx.notify();
    }

    pub(super) fn remember_recent(&mut self, profile: RecentHost) {
        if self.saved_host(profile).is_some() {
            self.shell.recent_hosts.retain(|recent| *recent != profile);
            self.shell.recent_hosts.push_front(profile);
            self.shell.recent_hosts.truncate(12);
        }
    }

    pub(in crate::hosts) fn protocol_view(&self, choice: &Choice, cx: &Context<Self>) -> Div {
        let id = choice.id;
        let Document::Profile { name, host, .. } = &choice.document else {
            return div();
        };
        let heading = div()
            .flex()
            .items_center()
            .gap_3()
            .child(ui::host_icon(40., false))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::visible_text(name, false)),
                    )
                    .child(
                        div()
                            .text_color(MUTED.rgb())
                            .child(ui::visible_text(host, false)),
                    ),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(420.))
            .gap_4()
            .child(heading);
        let mut actions = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .mt_3()
            .child(
                Button::new("protocol-close")
                    .secondary()
                    .label(self.text(tr!("close")))
                    .on_click(
                        cx.listener(move |hosts, _, window, cx| hosts.close_tab(id, window, cx)),
                    ),
            )
            .child(div().flex_1());
        match &choice.stage {
            Stage::Select => {
                body = body.child(
                    div()
                        .mt_3()
                        .font_weight(FontWeight::BOLD)
                        .child(self.text(tr!("choose_protocol"))),
                );
                for (index, row) in choice.rows.iter().enumerate() {
                    let selected = choice.selected == index;
                    let accent = match row.kind {
                        Protocol::Ssh => ui::SUCCESS,
                        Protocol::Mosh => ui::ACCENT,
                        Protocol::Telnet => ui::MUTED,
                    };
                    let text = format!(
                        "{} {}",
                        row.kind.name().to_ascii_lowercase(),
                        ui::visible_text(host, false)
                    );
                    body = body.child(
                        div()
                            .id(("protocol", index))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_3()
                            .rounded(px(10.))
                            .border_2()
                            .border_color(if selected {
                                accent.rgb()
                            } else {
                                ui::SURFACE.rgb()
                            })
                            .child(div().w(px(4.)).h(px(34.)).rounded(px(2.)).bg(accent.rgb()))
                            .bg(ui::SURFACE.rgb())
                            .cursor_pointer()
                            .hover(|style| style.bg(ui::SELECTED.rgb()))
                            .on_click(cx.listener(move |hosts, _, _, cx| {
                                if let Some(choice) = hosts.choice_mut(id) {
                                    choice.selected = index;
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap_1()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(row.kind.name()),
                                    )
                                    .child(div().truncate().text_color(MUTED.rgb()).child(text)),
                            )
                            .child(div().text_color(MUTED.rgb()).child(self.text(tr!("port"))))
                            .child(
                                Input::new(&row.port)
                                    .aria_label(self.text(tr!("port")))
                                    .w(px(76.))
                                    .h(px(30.)),
                            ),
                    );
                }
                if choice.rows[choice.selected].kind == Protocol::Telnet {
                    body = body.child(
                        div()
                            .text_color(MUTED.rgb())
                            .child(self.text(tr!("telnet_insecure"))),
                    );
                }
                actions = actions.child(
                    Button::new("protocol-continue")
                        .primary()
                        .label(self.text(tr!("protocol_continue")))
                        .disabled(choice.rows[choice.selected].number(cx).is_none())
                        .on_click(cx.listener(move |hosts, _, window, cx| {
                            hosts.continue_protocol(id, window, cx)
                        })),
                );
            }
            Stage::Loading => body = body.child(self.text(tr!("telnet_connecting"))),
            Stage::Confirm(confirmation) => {
                let Confirmation {
                    target,
                    login,
                    error,
                    source,
                    ..
                } = confirmation.as_ref();
                let address = ui::visible_text(
                    &alumnus_sync_protocol::host_port(&target.host, target.port),
                    false,
                );
                body = body
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .child(self.text(tr!("telnet_prompt"))),
                    )
                    .children(source.as_ref().map(|label| ui::visible_text(label, false)))
                    .child(self.text(tr!("telnet_confirm", address = address.as_str())));
                if let Some(error) = error {
                    body = body.child(div().text_color(ui::ERROR.rgb()).child(error.clone()));
                }
                actions = actions.child(
                    Button::new("telnet-manual")
                        .secondary()
                        .label(self.text(tr!("telnet_manual")))
                        .on_click(cx.listener(move |hosts, _, window, cx| {
                            hosts.confirm_telnet(id, false, window, cx)
                        })),
                );
                if login.is_some() {
                    actions = actions.child(
                        Button::new("telnet-accept")
                            .primary()
                            .label(self.text(tr!("telnet_autofill")))
                            .on_click(cx.listener(move |hosts, _, window, cx| {
                                hosts.confirm_telnet(id, true, window, cx)
                            })),
                    );
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .justify_center()
            .capture_key_down(cx.listener(move |hosts, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                if event.keystroke.key == "escape" {
                    hosts.close_tab(id, window, cx);
                    cx.stop_propagation();
                    return;
                }
                let Some(choice) = hosts.choice_mut(id) else {
                    return;
                };
                if !matches!(choice.stage, Stage::Select) {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "enter" => hosts.continue_protocol(id, window, cx),
                    "up" => choice.selected = choice.selected.saturating_sub(1),
                    "down" => choice.selected = (choice.selected + 1).min(choice.rows.len() - 1),
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                ui::vertical_scroll(div().id("protocol-view"), &choice.scroll)
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p_5()
                    .child(body.flex_shrink_0().child(actions)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_choices_respect_ssh_removal_and_mosh_inheritance() {
        let mut doc: Document = serde_json::from_value(serde_json::json!({
            "kind":"profile","id":Uuid::new_v4(),"host":"example.test","name":"Test","username":"",
            "terminal":{"telnet":{"port":23}}
        }))
        .unwrap();
        let defaults = GroupSettings {
            port: Some(2222),
            mosh: Some(true),
            ..Default::default()
        };
        assert_eq!(
            protocols(&doc, &defaults),
            [
                (Protocol::Ssh, 2222),
                (Protocol::Mosh, 2222),
                (Protocol::Telnet, 23)
            ]
        );
        if let Document::Profile { terminal, .. } = &mut doc {
            terminal.mosh = Some(false);
        }
        assert_eq!(
            protocols(&doc, &defaults),
            [(Protocol::Ssh, 2222), (Protocol::Telnet, 23)]
        );
        if let Document::Profile { terminal, .. } = &mut doc {
            terminal.ssh_disabled = true;
        }
        assert_eq!(protocols(&doc, &defaults), [(Protocol::Telnet, 23)]);
    }
}
