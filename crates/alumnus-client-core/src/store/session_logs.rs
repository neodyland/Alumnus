use super::{Store, StoreError};
use crate::{credentials::local_secrets, crypto};
use zeroize::Zeroizing;

pub const MAX_OUTPUT: usize = 1024 * 1024;
pub const MAX_DAYS: u32 = 3650;
pub const PAGE_SIZE: usize = 100;
const STALE_SECONDS: i64 = 180;

#[derive(Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Entry {
    pub id: String,
    pub protocol: String,
    pub target: String,
    pub started: i64,
    pub connected: Option<i64>,
    pub ended: Option<i64>,
    pub outcome: Option<String>,
    pub recording: bool,
    pub truncated: bool,
    pub interrupted: bool,
    pub last_chunk: Option<i64>,
}

async fn output_key(create: bool) -> Result<crypto::Key, StoreError> {
    tokio::task::spawn_blocking(move || local_secrets::session_output_key(create))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(StoreError::Credentials)
}

fn associated_data(id: &str, sequence: i64) -> String {
    format!("alumnus/session-output/v1/{id}/{sequence}")
}

fn seal(
    key: &crypto::Key,
    id: &str,
    sequence: i64,
    data: Zeroizing<Vec<u8>>,
) -> Result<Vec<u8>, StoreError> {
    crypto::seal_framed(
        &**key,
        crypto::random().map_err(|_| StoreError::Credentials)?,
        associated_data(id, sequence),
        data,
    )
    .map_err(|_| StoreError::Credentials)
}

impl Store {
    pub async fn start_session_log(
        &self,
        id: &str,
        protocol: &str,
        target: &str,
        time: i64,
        recording: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO session_logs (id, protocol, target, started, updated, recording)
                     VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(protocol)
        .bind(target)
        .bind(time)
        .bind(time)
        .bind(recording)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn touch_session_log(
        &self,
        id: &str,
        time: i64,
        connected: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE session_logs SET updated = ?, connected = coalesce(connected, ?)
                     WHERE id = ? AND ended IS NULL",
        )
        .bind(time)
        .bind(connected.then_some(time))
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn end_session_log(
        &self,
        id: &str,
        time: i64,
        outcome: Option<&str>,
        truncated: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE session_logs SET ended = ?, updated = ?, outcome = ?, truncated = ?
                     WHERE id = ? AND ended IS NULL",
        )
        .bind(time)
        .bind(time)
        .bind(outcome)
        .bind(truncated)
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn append_session_output(
        &self,
        id: &str,
        sequence: i64,
        data: Zeroizing<Vec<u8>>,
    ) -> Result<(), StoreError> {
        let sealed = seal(&output_key(true).await?, id, sequence, data)?;
        sqlx::query("INSERT INTO session_output (session_id, sequence, sealed)
                     SELECT id, ?, ? FROM session_logs WHERE id = ? AND recording AND ended IS NULL")
            .bind(sequence).bind(sealed).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn session_output(&self, id: &str) -> Result<String, StoreError> {
        let chunks: Vec<(i64, Vec<u8>)> = sqlx::query_as(
            "SELECT sequence, sealed FROM session_output WHERE session_id = ? ORDER BY sequence",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        if chunks.is_empty() {
            return Ok(String::new());
        }
        decode(&output_key(false).await?, id, chunks)
    }

    pub async fn session_logs(&self, query: &str, offset: usize) -> Result<Vec<Entry>, StoreError> {
        self.read_logs(query, offset, None).await
    }

    pub async fn session_log(&self, id: &str) -> Result<Option<Entry>, StoreError> {
        Ok(self.read_logs("", 0, Some(id)).await?.pop())
    }

    async fn read_logs(
        &self,
        query: &str,
        offset: usize,
        id: Option<&str>,
    ) -> Result<Vec<Entry>, StoreError> {
        // A crashed process cannot send a close event. A heartbeat distinguishes it from
        // other open windows without marking their sessions closed at startup.
        let rows = sqlx::query_as(
            "SELECT id, protocol, target, started, connected, ended, outcome, recording, truncated,
                    (ended IS NULL AND updated < unixepoch() - ?) AS interrupted,
                    (SELECT max(sequence) FROM session_output WHERE session_id = session_logs.id) AS last_chunk
             FROM session_logs
             WHERE (? IS NULL OR id = ?) AND (? = '' OR instr(lower(target || ' ' || protocol), lower(?)) > 0)
             ORDER BY started DESC, rowid DESC LIMIT ? OFFSET ?",
        )
        .bind(STALE_SECONDS)
        .bind(id)
        .bind(id)
        .bind(query)
        .bind(query)
        .bind(PAGE_SIZE as i64 + 1)
        .bind(offset as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn delete_session_log(&self, id: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM session_logs WHERE id = ? AND (ended IS NOT NULL OR updated < unixepoch() - ?)")
            .bind(id).bind(STALE_SECONDS).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn prune_session_logs(&self, days: u32) -> Result<(), StoreError> {
        if (1..=MAX_DAYS).contains(&days) {
            sqlx::query("DELETE FROM session_logs WHERE updated < unixepoch() - ?")
                .bind(i64::from(days) * 86400)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }
}

fn decode(key: &crypto::Key, id: &str, chunks: Vec<(i64, Vec<u8>)>) -> Result<String, StoreError> {
    let mut text = String::new();
    for (index, (sequence, sealed)) in chunks.into_iter().enumerate() {
        let mut sealed = Zeroizing::new(sealed);
        let bytes = crypto::open_framed(&**key, associated_data(id, sequence), &mut sealed)
            .map_err(|_| StoreError::Credentials)?;
        if sequence != index as i64 || bytes.len() > MAX_OUTPUT - text.len() {
            return Err(StoreError::Credentials);
        }
        text.push_str(std::str::from_utf8(bytes).map_err(|_| StoreError::Credentials)?);
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqliteConnectOptions;

    #[test]
    fn ciphertext_is_bound_to_the_session_and_chunk() {
        let key = Zeroizing::new([3; 32]);
        let chunk = seal(&key, "a", 0, Zeroizing::new(b"hello".to_vec())).unwrap();
        assert!(decode(&key, "b", vec![(0, chunk.clone())]).is_err());
        assert!(decode(&key, "a", vec![(1, chunk.clone())]).is_err());
        assert_eq!(decode(&key, "a", vec![(0, chunk)]).unwrap(), "hello");
    }

    #[tokio::test]
    async fn retention_and_deletion_remove_output_and_keep_live_sessions() {
        let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let now: i64 = sqlx::query_scalar("SELECT unixepoch()")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        for (id, time) in [("old", 1), ("new", now), ("live", now)] {
            store
                .start_session_log(id, "SSH", id, time, true)
                .await
                .unwrap();
            store.touch_session_log(id, time, true).await.unwrap();
            sqlx::query("INSERT INTO session_output VALUES (?, 0, X'00')")
                .bind(id)
                .execute(&store.pool)
                .await
                .unwrap();
        }
        store
            .end_session_log("new", now, Some("done"), false)
            .await
            .unwrap();
        store.prune_session_logs(0).await.unwrap();
        assert!(store.session_logs("OLD", 0).await.unwrap()[0].interrupted);
        store.prune_session_logs(1).await.unwrap();
        let logs = store.session_logs("ssh", 0).await.unwrap();
        assert_eq!(logs.len(), 2);
        assert_eq!(
            store.session_log("live").await.unwrap().unwrap().last_chunk,
            Some(0)
        );
        assert_eq!(logs[1].outcome.as_deref(), Some("done"));
        store.delete_session_log("new").await.unwrap();
        store.delete_session_log("live").await.unwrap();
        let remaining: Vec<String> = sqlx::query_scalar("SELECT session_id FROM session_output")
            .fetch_all(&store.pool)
            .await
            .unwrap();
        assert_eq!(remaining, ["live"]);
    }
}
