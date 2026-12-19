use std::time::Instant;

use alumnus_client_core::ssh::Command;
use gpui::{App, prelude::*};
use tokio::sync::{mpsc, oneshot};

pub(super) const MAX_REPLY_BYTES: usize = 4096;

#[derive(Default)]
pub(crate) struct ReplyBatch {
    pub(super) bytes: Vec<u8>,
    used: usize,
    pending: Vec<Command>,
}

impl ReplyBatch {
    pub(super) fn remaining(&self) -> usize {
        MAX_REPLY_BYTES - self.used
    }

    pub(super) fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn send(&mut self, sender: &mpsc::Sender<Command>, cx: &App) {
        let bytes = std::mem::take(&mut self.bytes);
        if bytes.is_empty() {
            return;
        }
        self.used += bytes.len();
        let command = if tracing::enabled!(tracing::Level::DEBUG) {
            let start = Instant::now();
            let size = bytes.len();
            static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (written, receipt) = oneshot::channel();
            tracing::debug!(id, size, "Terminal reply generated");
            cx.background_spawn(async move {
                let success = receipt.await.is_ok();
                tracing::debug!(
                    id,
                    size,
                    success,
                    elapsed_us = start.elapsed().as_micros(),
                    "Terminal reply write completed"
                );
            })
            .detach();
            Command::InputWithReceipt { bytes, written }
        } else {
            Command::Input(bytes)
        };
        self.enqueue(sender, command);
    }

    fn enqueue(&mut self, sender: &mpsc::Sender<Command>, command: Command) {
        // Once backlogged, later replies must not overtake earlier ones.
        if self.is_pending() {
            self.pending.push(command);
        } else if let Err(mpsc::error::TrySendError::Full(command)) = sender.try_send(command) {
            tracing::debug!("Terminal reply waiting for input queue capacity");
            self.pending.push(command);
        }
    }

    pub(crate) async fn flush(self, sender: &mpsc::Sender<Command>) {
        for command in self.pending {
            if sender.send(command).await.is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn replies_stay_ordered_when_capacity_returns_mid_batch() {
        let (tx, mut rx) = mpsc::channel(1);
        let mut batch = ReplyBatch::default();
        for n in 1..=2 {
            batch.enqueue(&tx, Command::Input(vec![n]));
        }
        assert!(matches!(rx.try_recv(), Ok(Command::Input(b)) if b == [1]));
        batch.enqueue(&tx, Command::Input(vec![3]));
        tokio::join!(batch.flush(&tx), async {
            for n in 2..=3 {
                assert!(matches!(rx.recv().await, Some(Command::Input(b)) if b == [n]));
            }
        });
    }

    #[tokio::test]
    async fn disconnect_cancels_pending_receipts() {
        let (tx, rx) = mpsc::channel(1);
        let mut batch = ReplyBatch::default();
        batch.enqueue(&tx, Command::Input(vec![1]));
        let (written, receipt) = oneshot::channel();
        batch.enqueue(
            &tx,
            Command::InputWithReceipt {
                bytes: vec![2],
                written,
            },
        );
        drop(rx);
        batch.flush(&tx).await;
        assert!(receipt.await.is_err());
    }
}
