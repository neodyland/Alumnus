use super::*;
pub use alumnus_sync_protocol::InterfaceTheme;
use alumnus_sync_protocol::{InterfacePalette, InterfaceThemeSettings};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    InvalidDocument(#[from] InvalidField),
    #[error("The selected group does not exist")]
    MissingGroup,
    #[error("The selected snippet package does not exist")]
    MissingPackage,
    #[error("The selected hosts have changed")]
    HostsChanged,
    #[error("The selected cloud connection no longer exists")]
    MissingCloud,
    #[error("Could not secure the local database file")]
    File(#[from] std::io::Error),
    #[error("Could not update saved credentials")]
    Credentials,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Migration(#[from] sqlx::migrate::MigrateError),
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct CloudSettings {
    pub server: String,
    pub identity: Option<crate::oidc::Settings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub account: Option<crate::Account>,
    #[serde(default)]
    pub teams: Vec<alumnus_sync_protocol::TeamVault>,
}

impl CloudSettings {
    pub fn upsert_team(&mut self, team: alumnus_sync_protocol::TeamVault) {
        if let Some(previous) = self.teams.iter_mut().find(|vault| vault.id == team.id) {
            *previous = team;
        } else {
            self.teams.push(team);
        }
    }
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct CloudConnection {
    pub id: Uuid,
    pub settings: CloudSettings,
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
pub struct CloudPreferences {
    pub connections: Vec<CloudConnection>,
    pub default_connection: Option<Uuid>,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct AppearancePreferences {
    #[serde(default)]
    pub library_sort: BTreeMap<library_usage::Page, library_usage::Order>,
    pub interface_font: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interface_font_fallbacks: Vec<String>,
    pub terminal_font: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_font_fallbacks: Vec<String>,
    pub reduce_motion: bool,
    #[serde(default)]
    pub theme: InterfaceTheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_palette: Option<InterfacePalette>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_sync: Option<ThemeSyncPreference>,
    #[serde(default)]
    pub terminal: TerminalPreferences,
    #[serde(default)]
    pub local_terminal_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub shortcuts: ShortcutPreferences,
}

impl AppearancePreferences {
    pub fn interface_theme(&self) -> InterfaceThemeSettings {
        InterfaceThemeSettings {
            theme: self.theme,
            palette: self.interface_palette.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ThemeSyncPreference {
    pub connection: Uuid,
    pub change: Uuid,
    pub dirty: bool,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ShortcutPreferences {
    pub enabled: bool,
    pub bindings: BTreeMap<String, Option<String>>,
}

impl Default for ShortcutPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            bindings: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct TerminalPreferences {
    pub autoreconnect: bool,
    pub copy_on_selection: bool,
    pub allow_osc52_copy: bool,
    pub record_session_output: bool,
    pub session_log_days: u32,
    pub bell_sound: bool,
    pub bright_bold: bool,
    pub clear_snippet_inputs_on_success: bool,
    pub emulation: crate::ssh::TerminalType,
    pub colorterm: crate::ssh::ColorTerm,
    pub font_size: u8,
    pub theme: TerminalTheme,
    pub keyword_highlighting: KeywordHighlighting,
    pub detect_os: bool,
    pub keepalive_interval_secs: u32,
    pub scrollback_rows: u32,
    pub post_quantum_key_exchange: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct KeywordHighlighting {
    pub enabled: bool,
    pub error: u32,
    pub warning: u32,
    pub ok: u32,
    pub info: u32,
    pub debug: u32,
    pub address: u32,
}

impl Default for KeywordHighlighting {
    fn default() -> Self {
        Self {
            enabled: true,
            error: 0xf65e63,
            warning: 0xffc700,
            ok: 0x82d14d,
            info: 0x1b90ed,
            debug: 0x8d84f5,
            address: 0xd2529b,
        }
    }
}

impl TerminalPreferences {
    pub const FONT_RANGE: std::ops::RangeInclusive<u8> = 10..=24;
    pub const MAX_SCROLLBACK_ROWS: u32 = 100_000;

    pub fn adjusted_font_size(size: u8, step: i8) -> u8 {
        size.saturating_add_signed(step)
            .clamp(*Self::FONT_RANGE.start(), *Self::FONT_RANGE.end())
    }

    pub fn scrollback_limit(self) -> usize {
        (match self.scrollback_rows {
            0 => Self::MAX_SCROLLBACK_ROWS,
            rows => rows.min(Self::MAX_SCROLLBACK_ROWS),
        }) as usize
    }
}

impl Default for TerminalPreferences {
    fn default() -> Self {
        Self {
            autoreconnect: true,
            copy_on_selection: false,
            allow_osc52_copy: false,
            record_session_output: false,
            session_log_days: 30,
            bell_sound: false,
            bright_bold: true,
            clear_snippet_inputs_on_success: true,
            emulation: crate::ssh::TerminalType::default(),
            colorterm: crate::ssh::ColorTerm::default(),
            font_size: 13,
            theme: TerminalTheme::default(),
            keyword_highlighting: KeywordHighlighting::default(),
            detect_os: true,
            keepalive_interval_secs: 0,
            scrollback_rows: 40_000,
            post_quantum_key_exchange: true,
        }
    }
}

#[derive(Clone)]
pub struct Store {
    pub(crate) pool: SqlitePool,
    pub(super) platforms: std::sync::Arc<platforms::Platforms>,
    pub(crate) ssh_secret_writes: std::sync::Arc<tokio::sync::Mutex<()>>,
}

#[derive(Clone, Debug, Eq, PartialEq, sqlx::FromRow)]
pub struct HostKey {
    pub algorithm: String,
    pub fingerprint: String,
    pub public_key: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostTrust {
    Unknown,
    Trusted,
    Changed { saved: HostKey },
}

impl Store {
    pub async fn appearance(&self) -> Result<AppearancePreferences, StoreError> {
        let preferences: Option<Json<AppearancePreferences>> =
            sqlx::query_scalar("SELECT preferences FROM appearance WHERE singleton = 1")
                .fetch_optional(&self.pool)
                .await?;
        Ok(preferences
            .map(|Json(preferences)| preferences)
            .unwrap_or_default())
    }

    pub async fn set_appearance(
        &self,
        preferences: &AppearancePreferences,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO appearance VALUES (1, ?)
             ON CONFLICT (singleton) DO UPDATE SET preferences = excluded.preferences",
        )
        .bind(Json(preferences))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub(crate) async fn read_cloud_preferences<'e>(
        executor: impl sqlx::SqliteExecutor<'e>,
    ) -> Result<CloudPreferences, StoreError> {
        let settings: Option<Json<CloudPreferences>> =
            sqlx::query_scalar("SELECT configuration FROM cloud_settings WHERE singleton = 1")
                .fetch_optional(executor)
                .await?;
        Ok(settings.map(|Json(settings)| settings).unwrap_or_default())
    }

    pub async fn cloud_preferences(&self) -> Result<CloudPreferences, StoreError> {
        Self::read_cloud_preferences(&self.pool).await
    }

    pub(super) async fn update_cloud_preferences<T>(
        &self,
        update: impl FnOnce(&mut CloudPreferences) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut tx = self.begin_write().await?;
        let mut preferences = Self::read_cloud_preferences(&mut *tx).await?;
        let result = update(&mut preferences)?;
        Self::write_cloud_preferences(&mut tx, preferences).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub(super) async fn write_cloud_preferences(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        preferences: CloudPreferences,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO cloud_settings VALUES (1, ?)
             ON CONFLICT (singleton) DO UPDATE SET configuration = excluded.configuration",
        )
        .bind(Json(preferences))
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn save_cloud_connection(
        &self,
        mut settings: CloudSettings,
    ) -> Result<CloudConnection, StoreError> {
        self.update_cloud_preferences(move |preferences| {
            if let Some(connection) = preferences.connections.iter_mut().find(|connection| {
                connection.settings.server == settings.server
                    && connection.settings.account == settings.account
            }) {
                settings.teams = std::mem::take(&mut connection.settings.teams);
                connection.settings = settings;
                return Ok(connection.clone());
            }
            let connection = CloudConnection {
                id: Uuid::new_v4(),
                settings,
            };
            preferences.connections.push(connection.clone());
            Ok(connection)
        })
        .await
    }

    pub async fn set_cloud_teams(
        &self,
        id: Uuid,
        teams: Vec<alumnus_sync_protocol::TeamVault>,
    ) -> Result<(), StoreError> {
        self.update_cloud_preferences(|preferences| {
            let connection = preferences
                .connections
                .iter_mut()
                .find(|connection| connection.id == id)
                .ok_or(StoreError::MissingCloud)?;
            connection.settings.teams = teams;
            Ok(())
        })
        .await
    }

    pub async fn save_cloud_team(
        &self,
        id: Uuid,
        team: alumnus_sync_protocol::TeamVault,
    ) -> Result<(), StoreError> {
        self.update_cloud_preferences(|preferences| {
            let connection = preferences
                .connections
                .iter_mut()
                .find(|connection| connection.id == id)
                .ok_or(StoreError::MissingCloud)?;
            connection.settings.upsert_team(team);
            Ok(())
        })
        .await
    }

    pub async fn remove_cloud_connection(&self, id: Uuid) -> Result<(), StoreError> {
        self.remove_cloud_connection_with_secrets(
            id,
            std::sync::Arc::new(crate::credentials::SystemSecretStore),
        )
        .await
    }

    pub async fn reset_cloud_cache(&self, id: Uuid) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        let preferences = Self::read_cloud_preferences(&mut *tx).await?;
        let settings = preferences
            .connections
            .into_iter()
            .find(|connection| connection.id == id)
            .map(|connection| connection.settings)
            .ok_or(StoreError::MissingCloud)?;
        let account = settings.account.ok_or(StoreError::MissingCloud)?;
        let api = crate::sync_api::SyncApi::new(&settings.server)
            .map_err(|_| StoreError::MissingCloud)?;
        let server = api.server();
        let teams = format!("{server}?vault=");
        let reset = Uuid::new_v4().to_string();

        sqlx::query(
            "INSERT INTO replica_backups (reset_id, server, issuer, subject, state)
             SELECT ?, server, issuer, subject, state FROM replicas
             WHERE issuer = ? AND subject = ?
             AND (server IN (?, ?, ?) OR substr(server, 1, length(?)) = ?)",
        )
        .bind(&reset)
        .bind(&account.issuer)
        .bind(&account.subject)
        .bind(server.as_str())
        .bind(format!("{server}?personal"))
        .bind(format!("{server}?credentials"))
        .bind(&teams)
        .bind(&teams)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM replicas WHERE (server, issuer, subject) IN
             (SELECT server, issuer, subject FROM replica_backups WHERE reset_id = ?)",
        )
        .bind(&reset)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn remove_cloud_connection_with_secrets(
        &self,
        id: Uuid,
        secret_store: std::sync::Arc<dyn crate::credentials::SecretStore>,
    ) -> Result<(), StoreError> {
        let store = self.clone();
        tokio::spawn(async move { store.remove_cloud_connection_inner(id, secret_store).await })
            .await
            .map_err(|_| StoreError::Credentials)?
    }

    async fn remove_cloud_connection_inner(
        &self,
        id: Uuid,
        secret_store: std::sync::Arc<dyn crate::credentials::SecretStore>,
    ) -> Result<(), StoreError> {
        let _guard = self.ssh_secret_writes.lock().await;
        let preferences = self.cloud_preferences().await?;
        let Some(connection) = preferences
            .connections
            .into_iter()
            .find(|connection| connection.id == id)
        else {
            return Ok(());
        };
        let secrets: Vec<(i64, String)> = sqlx::query_as(
            "SELECT category, secret_id FROM cloud_ssh_secrets WHERE connection = ?",
        )
        .bind(id.to_string())
        .fetch_all(&self.pool)
        .await?;
        let settings = connection.settings;
        let personal = settings.account.as_ref().and_then(|account| {
            let api = crate::sync_api::SyncApi::new(&settings.server).ok()?;
            Some((api.server().to_string(), account.clone()))
        });
        let scope = personal.as_ref().map(|(server, account)| {
            crate::credentials::identifier(&[server, &account.issuer, &account.subject])
        });
        tokio::task::spawn_blocking(move || {
            for (category, secret) in secrets {
                crate::credentials::SshSecret::remove(&*secret_store, category, &secret)
                    .map_err(|_| StoreError::Credentials)?;
            }
            if let Some(scope) = scope {
                crate::private_vault::forget_personal_key(&*secret_store, &scope)
                    .map_err(|_| StoreError::Credentials)?;
            }
            Ok::<_, StoreError>(())
        })
        .await
        .map_err(|_| StoreError::Credentials)??;
        let mut tx = self.begin_write().await?;
        if let Some((server, account)) = personal {
            let teams = format!("{server}?vault=");
            for query in [
                "DELETE FROM replicas WHERE issuer = ? AND subject = ?
                 AND (server IN (?, ?, ?) OR substr(server, 1, length(?)) = ?)",
                "DELETE FROM replica_backups WHERE issuer = ? AND subject = ?
                 AND (server IN (?, ?, ?) OR substr(server, 1, length(?)) = ?)",
            ] {
                sqlx::query(query)
                    .bind(&account.issuer)
                    .bind(&account.subject)
                    .bind(&server)
                    .bind(format!("{server}?personal"))
                    .bind(format!("{server}?credentials"))
                    .bind(&teams)
                    .bind(&teams)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        sqlx::query("DELETE FROM cloud_ssh_secrets WHERE connection = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM ssh_legacy_rsa_host_keys WHERE connection = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM host_stars WHERE connection = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM library_usage WHERE connection = ?")
            .bind(id.to_string())
            .execute(&mut *tx)
            .await?;
        let mut preferences = Self::read_cloud_preferences(&mut *tx).await?;
        preferences
            .connections
            .retain(|connection| connection.id != id);
        if preferences.default_connection == Some(id) {
            preferences.default_connection = None;
        }
        Self::write_cloud_preferences(&mut tx, preferences).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn write_ssh_secret(
        &self,
        connection: Option<Uuid>,
        category: crate::credentials::SshSecret,
        id: String,
        write: impl FnOnce(&str) -> bool + Send + 'static,
    ) -> Result<(), StoreError> {
        let guard = if let Some(connection) = connection {
            let guard = self.ssh_secret_writes.clone().lock_owned().await;
            let mut tx = self.begin_write().await?;
            Self::track_cloud_secret(&mut tx, connection, category, &id).await?;
            tx.commit().await?;
            Some(guard)
        } else {
            None
        };
        if !tokio::task::spawn_blocking(move || {
            let _guard = guard;
            write(&id)
        })
        .await
        .map_err(|_| StoreError::Credentials)?
        {
            return Err(StoreError::Credentials);
        }
        Ok(())
    }

    pub(super) async fn require_cloud_connection(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        connection: Uuid,
    ) -> Result<(), StoreError> {
        let preferences = Self::read_cloud_preferences(&mut **tx).await?;
        if !preferences
            .connections
            .iter()
            .any(|item| item.id == connection)
        {
            return Err(StoreError::MissingCloud);
        }
        Ok(())
    }

    pub(crate) async fn track_cloud_secret(
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        connection: Uuid,
        category: crate::credentials::SshSecret,
        id: &str,
    ) -> Result<(), StoreError> {
        Self::require_cloud_connection(tx, connection).await?;
        sqlx::query("INSERT INTO cloud_ssh_secrets VALUES (?, ?, ?) ON CONFLICT DO NOTHING")
            .bind(connection.to_string())
            .bind(category as i64)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn set_default_cloud_connection(&self, id: Option<Uuid>) -> Result<(), StoreError> {
        self.update_cloud_preferences(|preferences| {
            if let Some(id) = id
                && !preferences
                    .connections
                    .iter()
                    .any(|connection| connection.id == id)
            {
                return Err(StoreError::MissingCloud);
            }
            preferences.default_connection = id;
            Ok(())
        })
        .await
    }

    pub async fn open(path: &Path) -> Result<Self, StoreError> {
        #[cfg(unix)]
        {
            use std::{
                fs::{OpenOptions, Permissions},
                os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
            };
            let file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)?;
            file.set_permissions(Permissions::from_mode(0o600))?;
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut sidecar = path.as_os_str().to_owned();
                sidecar.push(suffix);
                match std::fs::set_permissions(sidecar, Permissions::from_mode(0o600)) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
        }
        let mut store = Self::connect(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await?;
        let cache = path.with_extension("platforms.json");
        store.platforms = std::sync::Arc::new(
            tokio::task::spawn_blocking(move || platforms::Platforms::open(cache))
                .await
                .unwrap_or_default(),
        );
        Ok(store)
    }

    pub(crate) async fn connect(options: SqliteConnectOptions) -> Result<Self, StoreError> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::migrate!().run(&pool).await?;
        Ok(Self {
            pool,
            platforms: Default::default(),
            ssh_secret_writes: Default::default(),
        })
    }

    pub fn remote_platform(&self, host: &str, port: u16) -> Option<crate::ssh::RemotePlatform> {
        self.platforms.get(host, port)
    }

    pub(crate) fn remember_platform(
        &self,
        host: &str,
        port: u16,
        platform: crate::ssh::RemotePlatform,
    ) -> bool {
        if !self.platforms.remember(host, port, platform) {
            return false;
        }
        let cache = self.platforms.clone();
        tokio::task::spawn_blocking(move || cache.persist());
        true
    }

    pub(crate) async fn begin_write(
        &self,
    ) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error> {
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }

    pub async fn local_documents(&self) -> Result<Vec<Document>, StoreError> {
        Ok(read_local_records(&self.pool).await?)
    }

    pub async fn shell_history(&self) -> Result<Vec<String>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT command FROM shell_history ORDER BY id DESC LIMIT 500")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn record_shell_command(&self, command: &str) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        sqlx::query("INSERT INTO shell_history(command) VALUES (?)")
            .bind(command)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM shell_history WHERE id <= (SELECT MAX(id) - 500 FROM shell_history)",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn save_local(&self, document: &Document) -> Result<(), StoreError> {
        self.save_local_record(document, None).await
    }

    /// Adds and updates the records of an import in one transaction, failing with
    /// [`StoreError::HostsChanged`] if an added key exists or an updated record or reused group changed.
    pub async fn import_local_hosts(
        &self,
        changes: &crate::host_import::Changes,
    ) -> Result<Vec<Document>, StoreError> {
        let mut tx = self.begin_write().await?;
        let stored = read_local_records(&mut *tx).await?;
        if changes
            .added
            .iter()
            .any(|document| stored.iter().any(|stored| stored.key() == document.key()))
            || !changes.matches_existing(&stored)
        {
            return Err(StoreError::HostsChanged);
        }
        crate::host_import::validate_import(changes, &stored)?;
        for document in changes
            .added
            .iter()
            .chain(changes.updated.iter().map(|update| &update.document))
        {
            upsert_local_in(&mut tx, document).await?;
        }
        let view = read_local_records(&mut *tx).await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn save_local_from(
        &self,
        document: &Document,
        expected: &Document,
    ) -> Result<(), StoreError> {
        self.save_local_record(document, Some(expected)).await
    }

    pub(super) async fn save_local_record(
        &self,
        document: &Document,
        expected: Option<&Document>,
    ) -> Result<(), StoreError> {
        self.save_local_with_links(document, expected, &[]).await
    }

    pub async fn save_local_with_links(
        &self,
        document: &Document,
        expected: Option<&Document>,
        links: &[crate::private_vault::IdentityLinkEdit],
    ) -> Result<(), StoreError> {
        document.validate()?;
        let mut tx = self.begin_write().await?;
        if let Some(expected) = expected {
            let key = document.key();
            let stored: Option<sqlx::types::Json<Document>> = sqlx::query_scalar(
                "SELECT document FROM local_records WHERE kind = ? AND item_id = ?",
            )
            .bind(key.kind.as_str())
            .bind(key.id.to_string())
            .fetch_optional(&mut *tx)
            .await?;
            if stored.as_deref() != Some(expected) {
                return Err(StoreError::HostsChanged);
            }
            if let Document::Snippet { package_id: Some(id), .. } = document
                && !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM local_records WHERE kind = 'snippet_package' AND item_id = ?)",
                )
                .bind(id.to_string())
                .fetch_one(&mut *tx)
                .await?
            {
                return Err(StoreError::MissingPackage);
            }
        }
        if let Some(id) = document.parent_group() {
            let group_exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM local_records WHERE kind = 'group' AND item_id = ?)",
            )
            .bind(id.to_string())
            .fetch_one(&mut *tx)
            .await?;
            if !group_exists {
                return Err(StoreError::MissingGroup);
            }
            if document.key().kind == EntityKind::Group
                && alumnus_sync_protocol::group_ancestors(
                    &read_local_records(&mut *tx).await?,
                    Some(id),
                )
                .any(|ancestor| ancestor.key() == document.key())
            {
                return Err(InvalidField::ParentGroup.into());
            }
        }
        upsert_local_in(&mut tx, document).await?;
        for link in links {
            link.apply(&mut tx)
                .await
                .map_err(|_| StoreError::HostsChanged)?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_local(&self, key: EntityKey) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        delete_local_in(&mut tx, key).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn delete_local_from(&self, expected: &Document) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        let key = expected.key();
        if read_local_records(&mut *tx)
            .await?
            .iter()
            .find(|record| record.key() == key)
            != Some(expected)
        {
            return Err(StoreError::HostsChanged);
        }
        delete_local_in(&mut tx, key).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_local_hosts(&self, expected: &[Document]) -> Result<(), StoreError> {
        let mut tx = self.begin_write().await?;
        if !matching_hosts(&read_local_records(&mut *tx).await?, expected) {
            return Err(StoreError::HostsChanged);
        }
        for host in expected {
            delete_local_in(&mut tx, host.key()).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn check_host_key(
        &self,
        host: &str,
        port: u16,
        key: &HostKey,
    ) -> Result<HostTrust, StoreError> {
        Ok(match_host(self.saved_host_key(host, port).await?, key))
    }

    pub async fn saved_host_key(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Option<HostKey>, StoreError> {
        Ok(read_host_key(&self.pool, &canonical_host(host), port).await?)
    }

    pub(crate) async fn saved_host_fingerprints(
        &self,
        host: &str,
    ) -> Result<Vec<String>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT DISTINCT fingerprint FROM known_hosts WHERE host = ?")
                .bind(canonical_host(host))
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn trust_host_key(
        &self,
        host: &str,
        port: u16,
        key: &HostKey,
    ) -> Result<HostTrust, StoreError> {
        let host = canonical_host(host);
        let mut tx = self.begin_write().await?;
        let (_, trust) = pin_host_key(&mut tx, &host, port, key).await?;
        tx.commit().await?;
        Ok(trust)
    }
}

pub(super) async fn read_host_key<'a>(
    executor: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
    host: &str,
    port: u16,
) -> Result<Option<HostKey>, sqlx::Error> {
    sqlx::query_as(
        "SELECT algorithm, fingerprint, public_key FROM known_hosts WHERE host = ? AND port = ?",
    )
    .bind(host)
    .bind(port)
    .fetch_optional(executor)
    .await
}

pub(crate) async fn pin_host_key(
    connection: &mut sqlx::SqliteConnection,
    host: &str,
    port: u16,
    key: &HostKey,
) -> Result<(bool, HostTrust), sqlx::Error> {
    // Another connection or import may have pinned a different key.
    let inserted = sqlx::query(
        "INSERT INTO known_hosts (host, port, algorithm, fingerprint, public_key) VALUES (?, ?, ?, ?, ?)
         ON CONFLICT (host, port) DO NOTHING",
    )
    .bind(host)
    .bind(port)
    .bind(&key.algorithm)
    .bind(&key.fingerprint)
    .bind(&key.public_key)
    .execute(&mut *connection)
    .await?
    .rows_affected() != 0;
    if inserted {
        Ok((true, HostTrust::Trusted))
    } else {
        let saved = read_host_key(connection, host, port).await?;
        Ok((false, match_host(saved, key)))
    }
}

pub(crate) fn matching_hosts(current: &[Document], expected: &[Document]) -> bool {
    let mut by_key: HashMap<_, _> = current
        .iter()
        .map(|record| (record.key(), record))
        .collect();
    !expected.is_empty()
        && expected.iter().all(|host| {
            matches!(host, Document::Profile { .. }) && by_key.remove(&host.key()) == Some(host)
        })
}

pub(crate) async fn read_local_records<'a>(
    executor: impl sqlx::Executor<'a, Database = sqlx::Sqlite>,
) -> Result<Vec<Document>, sqlx::Error> {
    let items: Vec<Json<Document>> = sqlx::query_scalar(
        "SELECT document FROM local_records ORDER BY document->>'name' COLLATE NOCASE, item_id",
    )
    .fetch_all(executor)
    .await?;
    Ok(items.into_iter().map(|Json(document)| document).collect())
}

pub(crate) async fn delete_local_in(
    connection: &mut sqlx::SqliteConnection,
    key: EntityKey,
) -> Result<(), sqlx::Error> {
    if key.kind == EntityKind::Group {
        let before = read_local_records(&mut *connection).await?;
        for original in &before {
            let mut member = original.clone();
            alumnus_sync_protocol::detach_removed_group(&mut member, key.id, &before);
            if &member != original {
                upsert_local_in(connection, &member).await?;
            }
        }
    }
    let id = key.id.to_string();
    sqlx::query("DELETE FROM local_records WHERE kind = ? AND item_id = ?")
        .bind(key.kind.as_str())
        .bind(&id)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

pub(crate) async fn upsert_local_in(
    connection: &mut sqlx::SqliteConnection,
    document: &Document,
) -> Result<(), sqlx::Error> {
    let key = document.key();
    sqlx::query(
        "INSERT INTO local_records (kind, item_id, document) VALUES (?, ?, ?)
         ON CONFLICT (kind, item_id) DO UPDATE SET document = excluded.document",
    )
    .bind(key.kind.as_str())
    .bind(key.id.to_string())
    .bind(Json(document))
    .execute(connection)
    .await?;
    Ok(())
}

pub fn canonical_host(host: &str) -> String {
    if let Ok(address) = host.parse::<IpAddr>() {
        return address.to_string();
    }
    host.to_ascii_lowercase()
}

pub(super) fn match_host(saved: Option<HostKey>, presented: &HostKey) -> HostTrust {
    match saved {
        None => HostTrust::Unknown,
        Some(saved)
            if saved.public_key == presented.public_key
                && saved.algorithm == presented.algorithm =>
        {
            HostTrust::Trusted
        }
        Some(saved) => HostTrust::Changed { saved },
    }
}
