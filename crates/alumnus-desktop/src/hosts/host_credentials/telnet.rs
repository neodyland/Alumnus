use super::{
    form::{Change, CredentialWrite},
    *,
};
use alumnus_client_core::private_vault::TelnetLogin;

impl Hosts {
    pub(in crate::hosts) fn refresh_telnet_credentials(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &self.editor else { return };
        let draft = editor.draft;
        let Some(profile) = &editor.profile else {
            return;
        };
        let association = (|| {
            let settings = profile.telnet.settings(cx).ok()??;
            let host = profile.host.read(cx).value();
            let host = host.trim();
            if host.is_empty() {
                return None;
            }
            Some(credentials::telnet_id(
                &self.credential_scope(editor.library)?,
                editor.key.id,
                host,
                settings.port,
            ))
        })();
        let keychain = self.keychain.read(cx);
        let generation = keychain.private_generation();
        let vault = keychain.login_vault(editor.library.connection());
        let unchanged = profile.telnet.association == association;
        if unchanged
            && (profile.telnet.generation == generation
                || profile.telnet.dirty(cx)
                || association.is_none())
        {
            return;
        }
        let Some(fields) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
            .map(|p| &mut p.telnet)
        else {
            return;
        };
        fields.association = association.clone();
        fields.generation = generation;
        if !unchanged || vault.is_none() {
            fields.ready = false;
            fields.error = false;
            fields.fill(TelnetLogin::default(), window, cx);
        }
        let (Some(id), Some(vault)) = (association, vault) else {
            return;
        };
        if let Some(value) = self.credential_writes.latest_telnet(&id) {
            fields.fill(value, window, cx);
            fields.ready = true;
            return;
        }
        let lookup = id.clone();
        let initial = fields.original.clone();
        let work = self
            .runtime
            .spawn(async move { load_login(&vault, &lookup).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |hosts, window, cx| {
                let Some(fields) = hosts
                    .editor
                    .as_mut()
                    .filter(|editor| editor.draft == draft)
                    .and_then(|editor| editor.profile.as_mut())
                    .map(|profile| &mut profile.telnet)
                    .filter(|fields| {
                        fields.association.as_ref() == Some(&id)
                            && fields.generation == generation
                            && fields.original == initial
                            && !fields.dirty(cx)
                    })
                else {
                    return;
                };
                match result {
                    Ok(Ok(value)) => {
                        if fields.original != value {
                            fields.fill(value, window, cx);
                        }
                        fields.error = false;
                        fields.ready = true;
                    }
                    _ => fields.error = true,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn flush_telnet_credentials(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if !editor
            .profile
            .as_ref()
            .is_some_and(|profile| profile.telnet.dirty(cx))
            || editor.document(cx).is_err()
        {
            return;
        }
        let Some(profile) = &mut editor.profile else {
            return;
        };
        let fields = &mut profile.telnet;
        let Some(association) = fields.association.clone() else {
            return;
        };
        let value = fields.snapshot(cx);
        fields.error = false;
        let connection = editor.library.connection();
        let Some(vault) = self.keychain.read(cx).login_vault(connection) else {
            fields.error = true;
            return;
        };
        let mut previous = std::mem::replace(&mut fields.original, value.clone());
        if let Some(index) = self
            .credential_writes
            .waiting
            .iter()
            .position(|job| job.association == association)
            && let Some(CredentialWrite {
                change: Change::Telnet { previous: base, .. },
                ..
            }) = self.credential_writes.waiting.remove(index)
        {
            previous = base;
        }
        self.credential_writes.waiting.push_back(CredentialWrite {
            association,
            connection,
            change: Change::Telnet {
                vault,
                value,
                previous,
            },
        });
        self.start_credential_write(cx);
    }

    pub(super) fn finish_telnet_write(
        &mut self,
        association: String,
        connection: Option<Uuid>,
        value: TelnetLogin,
        previous: TelnetLogin,
        success: bool,
        cx: &mut Context<Self>,
    ) {
        if success {
            if connection.is_some() {
                self.keychain
                    .update(cx, |keys, cx| keys.sync_private(connection, cx));
            }
            return;
        }
        if let Some(job) = self
            .credential_writes
            .waiting
            .iter_mut()
            .find(|job| job.association == association)
            && let Change::Telnet { previous: base, .. } = &mut job.change
        {
            *base = previous;
            return;
        }
        if let Some(fields) = self
            .editor
            .as_mut()
            .and_then(|editor| editor.profile.as_mut())
            .map(|profile| &mut profile.telnet)
            .filter(|fields| {
                fields.association.as_ref() == Some(&association) && fields.original == value
            })
        {
            fields.original = previous;
            fields.error = true;
            self.show_details = true;
        } else {
            self.error = Some(self.text(tr!("host_credentials_save_failed")));
        }
    }
}

// Development builds used device-only Telnet logins before the private vault supported them.
pub(in crate::hosts) async fn load_login(
    vault: &alumnus_client_core::private_vault::PrivateVault,
    association: &str,
) -> Result<TelnetLogin, ()> {
    let saved = vault.telnet_login(association).await.map_err(|_| ())?;
    if saved != TelnetLogin::default() {
        return Ok(saved);
    }
    let id = association.to_owned();
    let legacy = tokio::task::spawn_blocking(move || ProfileCredentials::load(&id))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    let Some(login) = legacy else {
        return Ok(saved);
    };
    let migrated = TelnetLogin {
        username: login.username,
        password: login.password,
        identity: None,
    };
    vault
        .set_telnet_login(association, &saved, migrated.clone())
        .await
        .map_err(|_| ())?;
    let id = association.to_owned();
    let _ = tokio::task::spawn_blocking(move || ProfileCredentials::default().save(&id)).await;
    Ok(migrated)
}
