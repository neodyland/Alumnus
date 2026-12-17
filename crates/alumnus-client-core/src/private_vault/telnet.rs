use super::*;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelnetLogin {
    pub username: Option<String>,
    pub password: Option<Zeroizing<String>>,
    pub identity: Option<Uuid>,
}

pub(crate) fn record_id(association: &str) -> Result<Uuid, Error> {
    // Stable IDs make simultaneous first writes conflict instead of creating duplicate logins.
    let id = crate::credentials::identifier(&["telnet-credential-v1", association]);
    Uuid::parse_str(&id[..32]).map_err(|_| Error::Encryption)
}

impl PrivateVault {
    async fn telnet_record(
        &self,
        association: &str,
    ) -> Result<Option<(Document, TelnetLogin)>, Error> {
        let id = record_id(association)?;
        let Some(document) = self
            .documents()
            .await?
            .into_iter()
            .find(|doc| doc.key().id == id)
        else {
            return Ok(None);
        };
        match self.read(&document).await? {
            Credential::Telnet {
                association: saved,
                login,
            } if saved == association => Ok(Some((document, login))),
            _ => Err(Error::Conflict),
        }
    }

    pub async fn telnet_login(&self, association: &str) -> Result<TelnetLogin, Error> {
        Ok(self
            .telnet_record(association)
            .await?
            .map(|(_, login)| login)
            .unwrap_or_default())
    }

    pub async fn set_telnet_login(
        &self,
        association: &str,
        expected: &TelnetLogin,
        login: TelnetLogin,
    ) -> Result<(), Error> {
        let record = self.telnet_record(association).await?;
        let (previous, current) = record.unzip();
        if current.unwrap_or_default() != *expected {
            return Err(Error::Conflict);
        }
        if login == TelnetLogin::default() {
            if let Some(document) = previous {
                self.delete(document).await?;
            }
        } else {
            let value = Credential::Telnet {
                association: association.to_owned(),
                login,
            };
            self.save(record_id(association)?, &value, previous).await?;
        }
        Ok(())
    }

    pub async fn forget_telnet_login(&self, association: &str) -> Result<(), Error> {
        if let Some((document, _)) = self.telnet_record(association).await? {
            self.delete(document).await?;
        }
        Ok(())
    }
}

pub struct TelnetTransfer {
    source: PrivateVault,
    destination: PrivateVault,
    staged: Vec<(String, String, TelnetLogin, TelnetLogin)>,
}

impl TelnetTransfer {
    pub async fn prepare(
        source: PrivateVault,
        destination: PrivateVault,
        endpoints: Vec<(String, String)>,
    ) -> Result<Self, Error> {
        let mut transfer = Self {
            source,
            destination,
            staged: Vec::new(),
        };
        for (from, to) in endpoints {
            if let Err(error) = transfer.stage(from, to).await {
                transfer.finish(false).await;
                return Err(error);
            }
        }
        Ok(transfer)
    }

    async fn stage(&mut self, from: String, to: String) -> Result<(), Error> {
        let login = self.source.telnet_login(&from).await?;
        if login == TelnetLogin::default() {
            return Ok(());
        }
        // Moving a host never grants permission to copy an Identity's password to another account.
        let copy = if login.identity.is_some() && self.source.scope != self.destination.scope {
            TelnetLogin::default()
        } else {
            login.clone()
        };
        if copy != TelnetLogin::default() {
            self.destination
                .set_telnet_login(&to, &TelnetLogin::default(), copy.clone())
                .await?;
        }
        self.staged.push((from, to, login, copy));
        Ok(())
    }

    pub async fn finish(self, success: bool) -> bool {
        let mut clean = true;
        for (from, to, original, copy) in self.staged {
            let (vault, id, expected) = if success {
                (&self.source, from, original)
            } else {
                (&self.destination, to, copy)
            };
            if expected == TelnetLogin::default() {
                continue;
            }
            clean &= vault
                .set_telnet_login(&id, &expected, TelnetLogin::default())
                .await
                .is_ok();
        }
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn telnet_logins_are_encrypted_and_reject_stale_updates() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let vault = PrivateVault::local(store).with_ephemeral_keyring_key(Some([17; 32]));
        let login = TelnetLogin {
            username: Some("telnet-username".into()),
            password: Some(Zeroizing::new("private-password".into())),
            identity: None,
        };
        let empty = TelnetLogin::default();
        vault
            .set_telnet_login("endpoint", &empty, login.clone())
            .await
            .unwrap();
        let document = vault.documents().await.unwrap().pop().unwrap();
        let encoded = serde_json::to_string(&document).unwrap();
        assert!(!encoded.contains("telnet-username") && !encoded.contains("private-password"));
        assert!(vault.telnet_login("endpoint").await.unwrap() == login);
        assert!(vault.telnet_login("another").await.unwrap() == empty);
        let linked = TelnetLogin {
            identity: Some(Uuid::new_v4()),
            ..Default::default()
        };
        vault
            .set_telnet_login("endpoint", &login, linked.clone())
            .await
            .unwrap();
        assert!(matches!(
            vault
                .set_telnet_login("endpoint", &login, empty.clone())
                .await,
            Err(Error::Conflict)
        ));
        assert!(vault.telnet_login("endpoint").await.unwrap() == linked);
        vault.forget_telnet_login("endpoint").await.unwrap();
        assert!(vault.records().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn moving_across_accounts_detaches_identity_and_can_roll_back() {
        let store = Store::connect(sqlx::sqlite::SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let source = PrivateVault::local(store).with_ephemeral_keyring_key(Some([17; 32]));
        let destination = PrivateVault {
            scope: "other".into(),
            ..source.clone()
        };
        let linked = TelnetLogin {
            identity: Some(Uuid::new_v4()),
            password: Some(Zeroizing::new("hidden".into())),
            ..Default::default()
        };
        let empty = TelnetLogin::default();
        source
            .set_telnet_login("from", &empty, linked.clone())
            .await
            .unwrap();
        let endpoints = vec![("from".into(), "to".into())];
        let transfer =
            TelnetTransfer::prepare(source.clone(), destination.clone(), endpoints.clone())
                .await
                .unwrap();
        assert!(destination.telnet_login("to").await.unwrap() == empty);
        assert!(transfer.finish(false).await);
        assert!(source.telnet_login("from").await.unwrap() == linked);
        let transfer = TelnetTransfer::prepare(source.clone(), source.clone(), endpoints.clone())
            .await
            .unwrap();
        assert!(source.telnet_login("to").await.unwrap() == linked);
        assert!(transfer.finish(false).await);
        assert!(source.telnet_login("to").await.unwrap() == empty);
        let transfer = TelnetTransfer::prepare(source.clone(), destination.clone(), endpoints)
            .await
            .unwrap();
        assert!(transfer.finish(true).await);
        assert!(source.telnet_login("from").await.unwrap() == empty);
        assert!(destination.telnet_login("to").await.unwrap() == empty);
    }
}
