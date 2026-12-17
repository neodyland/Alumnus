use alacritty_terminal::vte::{Params, Parser, Perform};
use alumnus_client_core::store::{Store, session_logs::MAX_OUTPUT};
use gpui::{App, Global};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    runtime::Handle,
    sync::mpsc,
    time::{self, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::appearance::terminal_preferences;
use alumnus_client_core::store::library_usage::Item;

struct Writer(mpsc::UnboundedSender<Event>);
impl Global for Writer {}

// The terminal never waits on a database or keychain call. Only lifecycle
// events use the queue, so small packets cannot exhaust it while storage is busy.
type Buffer = Arc<Mutex<Zeroizing<Vec<u8>>>>;

enum Event {
    Start(String, &'static str, String, i64, Option<Buffer>),
    Connected(String, i64),
    End(String, i64, Option<String>, bool),
    Retention(u32),
    Usage(Vec<Item>, i64),
    Shutdown(std::sync::mpsc::Sender<()>),
}

pub(crate) fn initialize(store: Store, runtime: &Handle, cx: &mut App) {
    let (tx, rx) = mpsc::unbounded_channel();
    cx.set_global(Writer(tx));
    runtime.spawn(write_logs(store, rx));
}

pub(crate) fn set_retention(days: u32, cx: &App) {
    if let Some(writer) = cx.try_global::<Writer>() {
        let _ = writer.0.send(Event::Retention(days));
    }
}

pub(crate) fn save_usage(items: Vec<Item>, time: i64, cx: &App) {
    if let Some(writer) = cx.try_global::<Writer>() {
        let _ = writer.0.send(Event::Usage(items, time));
    }
}

pub(crate) fn shutdown(cx: &App) {
    if let Some(writer) = cx.try_global::<Writer>() {
        let (tx, rx) = std::sync::mpsc::channel();
        if writer.0.send(Event::Shutdown(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Default)]
pub(crate) struct Recording {
    session: Option<Open>,
}

struct Open {
    id: String,
    writer: mpsc::UnboundedSender<Event>,
    capture: Option<(Box<Capture>, Buffer)>,
    truncated: bool,
}

impl Recording {
    pub(crate) fn start(protocol: &'static str, target: String, cx: &App) -> Self {
        let Some(writer) = cx.try_global::<Writer>() else {
            return Self::default();
        };
        let id = Uuid::new_v4().to_string();
        let enabled = terminal_preferences(cx).record_session_output;
        let buffer = enabled.then(Buffer::default);
        let _ = writer.0.send(Event::Start(
            id.clone(),
            protocol,
            crate::ui::visible_text(&target, false),
            now(),
            buffer.clone(),
        ));
        Self {
            session: Some(Open {
                id,
                writer: writer.0.clone(),
                capture: buffer.map(|buffer| (Box::default(), buffer)),
                truncated: false,
            }),
        }
    }

    pub(crate) fn connected(&self) {
        if let Some(session) = &self.session {
            let _ = session
                .writer
                .send(Event::Connected(session.id.clone(), now()));
        }
    }

    pub(crate) fn output(&mut self, decoded: &[u8], cx: &App) {
        let Some(session) = &mut self.session else {
            return;
        };
        let Some((capture, buffer)) = &mut session.capture else {
            return;
        };
        if !terminal_preferences(cx).record_session_output {
            session.capture = None;
            session.truncated = true;
            return;
        }
        let bytes = capture.push(decoded);
        if !bytes.is_empty() {
            buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .extend_from_slice(&bytes);
        }
        if capture.text.full {
            session.capture = None;
            session.truncated = true;
        }
    }

    pub(crate) fn finish(&mut self, outcome: Option<String>) {
        if let Some(session) = self.session.take() {
            let _ = session
                .writer
                .send(Event::End(session.id, now(), outcome, session.truncated));
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.finish(None);
    }
}

#[derive(Default)]
struct Capture {
    parser: Parser,
    text: Text,
}

impl Capture {
    fn push(&mut self, decoded: &[u8]) -> Zeroizing<Vec<u8>> {
        self.parser.advance(&mut self.text, decoded);
        std::mem::take(&mut self.text.bytes)
    }
}

// Only visible characters and spacing belong in the transcript. In particular,
// OSC clipboard payloads, URLs and terminal replies must never become log text.
#[derive(Default)]
struct Text {
    bytes: Zeroizing<Vec<u8>>,
    total: usize,
    full: bool,
    cr: bool,
    line_start: bool,
}

impl Text {
    fn append(&mut self, c: char) {
        if self.full || self.total + c.len_utf8() > MAX_OUTPUT {
            self.full = true;
            return;
        }
        self.line_start = c == '\n';
        self.total += c.len_utf8();
        self.bytes
            .extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

impl Perform for Text {
    fn print(&mut self, c: char) {
        if !crate::ui::unsafe_display_char(c) {
            self.cr = false;
            self.append(c);
        }
    }

    fn csi_dispatch(&mut self, _: &Params, intermediates: &[u8], ignore: bool, action: char) {
        // ConPTY can position a prompt on another row without sending a line feed.
        if !ignore
            && intermediates.is_empty()
            && matches!(action, 'H' | 'f' | 'B' | 'E')
            && !self.line_start
            && self.total > 0
        {
            self.append('\n');
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => self.append('\n'),
            b'\n' if !self.cr => self.append('\n'),
            b'\t' => self.append('\t'),
            _ => {}
        }
        self.cr = byte == b'\r';
    }
}

#[derive(Default)]
struct Pending {
    buffer: Option<Buffer>,
    sequence: i64,
    failed: bool,
}

impl Pending {
    async fn flush(&mut self, store: &Store, id: &str) {
        let Some(buffer) = &self.buffer else { return };
        let bytes = std::mem::take(&mut *buffer.lock().unwrap_or_else(|error| error.into_inner()));
        if bytes.is_empty() || self.failed {
            return;
        }
        if store
            .append_session_output(id, self.sequence, bytes)
            .await
            .is_err()
        {
            self.failed = true;
            tracing::warn!("Could not save encrypted session output");
        } else {
            self.sequence += 1;
        }
    }

    async fn finish(
        mut self,
        store: &Store,
        id: &str,
        time: i64,
        outcome: Option<String>,
        truncated: bool,
    ) {
        self.flush(store, id).await;
        if store
            .end_session_log(id, time, outcome.as_deref(), truncated || self.failed)
            .await
            .is_err()
        {
            tracing::warn!("Could not finish session log");
        }
    }
}

async fn write_logs(store: Store, mut events: mpsc::UnboundedReceiver<Event>) {
    let mut pending = HashMap::<String, Pending>::new();
    let mut days = None;
    let mut tick = Instant::now() + Duration::from_secs(2);
    let mut heartbeat = Instant::now();
    let mut pruned = Instant::now();
    loop {
        let event = match time::timeout_at(tick, events.recv()).await {
            Ok(Some(event)) => event,
            Ok(None) => return,
            Err(_) => {
                let touch = heartbeat.elapsed() >= Duration::from_secs(60);
                for (id, log) in &mut pending {
                    log.flush(&store, id).await;
                    if touch && store.touch_session_log(id, now(), false).await.is_err() {
                        tracing::warn!("Could not update session log");
                    }
                }
                if touch {
                    heartbeat = Instant::now();
                }
                if let Some(days) = days
                    && pruned.elapsed() >= Duration::from_secs(3600)
                {
                    prune(&store, days).await;
                    pruned = Instant::now();
                }
                tick = Instant::now() + Duration::from_secs(2);
                continue;
            }
        };
        match event {
            Event::Start(id, protocol, target, time, buffer) => {
                if store
                    .start_session_log(&id, protocol, &target, time, buffer.is_some())
                    .await
                    .is_ok()
                {
                    pending.insert(
                        id,
                        Pending {
                            buffer,
                            ..Default::default()
                        },
                    );
                } else {
                    tracing::warn!("Could not start session log");
                }
            }
            Event::Connected(id, time) => {
                if store.touch_session_log(&id, time, true).await.is_err() {
                    tracing::warn!("Could not mark session connected");
                }
            }
            Event::End(id, time, outcome, truncated) => {
                if let Some(log) = pending.remove(&id) {
                    log.finish(&store, &id, time, outcome, truncated).await;
                }
            }
            Event::Usage(items, time) => {
                if let Err(error) = store.record_library_usage(&items, time).await {
                    tracing::warn!(%error, "Could not update library usage");
                }
            }
            Event::Retention(limit) => {
                if days != Some(limit) {
                    days = Some(limit);
                    prune(&store, limit).await;
                    pruned = Instant::now();
                }
            }
            Event::Shutdown(done) => {
                for (id, log) in pending {
                    log.finish(&store, &id, now(), None, false).await;
                }
                let _ = done.send(());
                return;
            }
        }
    }
}

async fn prune(store: &Store, days: u32) {
    if store.prune_session_logs(days).await.is_err() {
        tracing::warn!("Could not expire session logs");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_filters_controls_and_preserves_split_utf8_and_newlines() {
        let mut capture = Capture::default();
        let mut text = Vec::new();
        for byte in "a\r\n\x1b[31m赤\u{202e}\x1b[m\t\x1b]52;c;secret\x07b\x1b]8;;https://private\x1b\\link\x1b]8;;\x1b\\".as_bytes() {
            text.extend_from_slice(&capture.push(&[*byte]));
        }
        assert_eq!(text, "a\n赤\tblink".as_bytes());
    }

    #[test]
    fn cursor_positioning_separates_prompts_without_losing_blank_lines() {
        let mut capture = Capture::default();
        assert_eq!(
            &*capture.push(b"line\n\nhello\x1b[4;1Hprompt"),
            b"line\n\nhello\nprompt"
        );
    }

    #[tokio::test]
    async fn close_and_shutdown_finish_only_their_own_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sessions.sqlite3"))
            .await
            .unwrap();
        let (writer, rx) = mpsc::unbounded_channel();
        let worker = tokio::spawn(write_logs(store.clone(), rx));
        for (id, protocol) in [
            ("one", "SSH"),
            ("two", "Mosh"),
            ("three", "Local"),
            ("four", "Serial"),
        ] {
            writer
                .send(Event::Start(id.into(), protocol, id.into(), now(), None))
                .unwrap();
            writer.send(Event::Connected(id.into(), now())).unwrap();
        }
        let mut recording = Recording {
            session: Some(Open {
                id: "one".into(),
                writer: writer.clone(),
                capture: None,
                truncated: false,
            }),
        };
        recording.finish(Some("Done".into()));
        drop(recording);
        let (done, _) = std::sync::mpsc::channel();
        writer.send(Event::Shutdown(done)).unwrap();
        worker.await.unwrap();
        let rows = store.session_logs("", 0).await.unwrap();
        assert_eq!(rows.len(), 4);
        assert!(
            rows.iter()
                .all(|row| row.ended.is_some() && row.connected.is_some() && !row.recording)
        );
        assert_eq!(
            store
                .session_log("one")
                .await
                .unwrap()
                .unwrap()
                .outcome
                .as_deref(),
            Some("Done")
        );
        assert!(
            store
                .session_log("two")
                .await
                .unwrap()
                .unwrap()
                .outcome
                .is_none()
        );
    }

    #[test]
    fn truncation_never_splits_a_character() {
        let mut capture = Capture::default();
        capture.text.total = MAX_OUTPUT - 2;
        assert_eq!(&*capture.push("x赤x".as_bytes()), b"x");
        assert!(capture.text.full);
    }
}
