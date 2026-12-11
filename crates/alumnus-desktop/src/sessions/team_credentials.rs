use std::time::Duration;

use alumnus_client_core::{credentials::ProfileCredentials, ssh::Target};
use alumnus_sync_protocol::TeamHostCredentials;
use gpui::{Window, prelude::*};
use gpui_component::input::{InputEvent, InputState};
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::{Phase, Session};
use crate::tr;

const SHARED_CREDENTIAL_BUDGET: Duration = Duration::from_secs(3);

pub(super) enum TeamAuthentication {
    Shared(TeamHostCredentials<Zeroizing<String>>),
    Device(ProfileCredentials),
}

pub(super) struct TeamSessionCredentials {
    previous_username: String,
    shared_account: bool,
    pub(super) authentication: Option<TeamAuthentication>,
}

impl TeamSessionCredentials {
    fn apply(target: &mut Target, authentication: TeamAuthentication) -> Self {
        let username = match &authentication {
            TeamAuthentication::Shared(credentials) => Some(&credentials.username),
            TeamAuthentication::Device(credentials) => credentials.username.as_ref(),
        };
        let previous_username = target.username.clone();
        if let Some(username) = username {
            target.username.clone_from(username);
        }
        Self {
            previous_username,
            shared_account: matches!(&authentication, TeamAuthentication::Shared(_)),
            authentication: Some(authentication),
        }
    }

    pub(super) fn permits_agent_forwarding(&self) -> bool {
        // The saved preference is for the host, so it cannot grant access to a shared login.
        !self.shared_account
    }
}

impl Session {
    pub(super) fn prepare_team_credentials(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.missing_jump {
            return false;
        }
        for (index, credentials) in std::mem::take(&mut self.team_credentials) {
            self.team_target_mut(index).username = credentials.previous_username;
        }
        let requests: Vec<_> = self
            .jumps
            .iter()
            .map(|hop| (&hop.target, hop.configured.as_ref()))
            .chain(std::iter::once((
                &self.target,
                self.destination_credentials.as_ref(),
            )))
            .enumerate()
            .filter_map(|(index, (target, configured))| {
                let configured = configured?;
                Some((
                    index,
                    target.clone(),
                    configured.team.clone()?,
                    configured.association.clone(),
                    configured.host.clone(),
                ))
            })
            .collect();
        if requests.is_empty() {
            return false;
        }
        self.phase = Phase::Connecting;
        self.notice = None;
        let job = self.runtime.spawn(async move {
            let deadline = Instant::now() + SHARED_CREDENTIAL_BUDGET;
            let mut credentials = Vec::with_capacity(requests.len());
            for (index, target, access, association, draft) in requests {
                if let Some(record) = access.load_before(deadline).await
                    && target.matches_endpoint(&record.credentials.host, record.credentials.port)
                {
                    credentials.push((index, TeamAuthentication::Shared(record.credentials)));
                    continue;
                }
                let saved = if draft.is_some() {
                    draft
                } else {
                    tokio::task::spawn_blocking(move || ProfileCredentials::load(&association))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                };
                if let Some(saved) = saved.filter(|value| value.username.is_some()) {
                    credentials.push((index, TeamAuthentication::Device(saved)));
                }
            }
            credentials
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let credentials = job.await.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                this.task = None;
                for (index, credentials) in credentials {
                    let credentials =
                        TeamSessionCredentials::apply(this.team_target_mut(index), credentials);
                    this.team_credentials.insert(index, credentials);
                }
                this.active_hop = this
                    .jumps
                    .iter()
                    .position(|hop| hop.target.username.is_empty())
                    .unwrap_or(this.jumps.len());
                if this.active_target().username.is_empty() {
                    let placeholder = this.text(tr!("username"));
                    let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
                    this._username_enter = Some(cx.subscribe_in(
                        &input,
                        window,
                        |this, _, event, window, cx| match event {
                            InputEvent::PressEnter { .. } => this.submit_username(window, cx),
                            InputEvent::Change => cx.notify(),
                            _ => {}
                        },
                    ));
                    this.phase = Phase::Username(input);
                    if this.active {
                        this.focus_current(window, cx);
                    }
                    cx.notify();
                } else {
                    this.connect_ready(window, cx);
                }
            });
        }));
        cx.notify();
        true
    }

    fn team_target_mut(&mut self, index: usize) -> &mut Target {
        self.jumps
            .get_mut(index)
            .map_or(&mut self.target, |hop| &mut hop.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_credentials_replace_the_username_only_for_the_saved_endpoint() {
        let credentials = TeamHostCredentials {
            host: "host.example.test".into(),
            port: 22,
            username: "shared".into(),
            password: Some(Zeroizing::new("example-password".into())),
            key: None,
            host_fingerprint: None,
        };
        let mut target = Target {
            host: credentials.host.clone(),
            port: 2200,
            username: "personal".into(),
        };
        assert!(!target.matches_endpoint(&credentials.host, credentials.port));
        assert_eq!(target.username, "personal");

        target.port = credentials.port;
        assert!(target.matches_endpoint("HOST.EXAMPLE.TEST", credentials.port));
        let mut shared =
            TeamSessionCredentials::apply(&mut target, TeamAuthentication::Shared(credentials));
        assert_eq!(target.username, "shared");
        assert_eq!(shared.previous_username, "personal");
        assert!(!shared.permits_agent_forwarding());
        assert!(shared.authentication.take().is_some());
        assert!(!shared.permits_agent_forwarding());
        let personal = TeamSessionCredentials::apply(
            &mut target,
            TeamAuthentication::Device(ProfileCredentials {
                username: Some("personal".into()),
                ..Default::default()
            }),
        );
        assert!(personal.permits_agent_forwarding());
    }
}
