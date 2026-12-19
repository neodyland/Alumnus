use super::*;
use std::time::Duration;

impl Hosts {
    pub(super) fn queue_activity_save(&mut self, cx: &mut Context<Self>) {
        self.agents.history_dirty = true;
        if self.agents.history_write.is_some() {
            return;
        }
        let directory = self.agents.directory.clone();
        let runtime = self.runtime.clone();
        self.agents.history_write = Some(cx.spawn(async move |hosts, cx| {
            loop {
                // A fixed window also flushes continuous PTY polling.
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let Ok(history) = hosts.update(cx, |hosts, _| {
                    hosts.agents.history_dirty = false;
                    hosts.agents.history.clone()
                }) else {
                    return;
                };
                let path = directory.clone();
                let result = runtime
                    .spawn_blocking(move || save_json(&path, ACTIVITY, &history))
                    .await;
                let again = hosts.update(cx, |hosts, cx| {
                    if !matches!(result, Ok(Ok(()))) {
                        hosts.agents.error = Some(hosts.text(tr!("agents_history_error")));
                        cx.notify();
                    }
                    if hosts.agents.history_dirty {
                        return true;
                    }
                    hosts.agents.history_write = None;
                    hosts.finish_deferred_close(cx);
                    false
                });
                if !matches!(again, Ok(true)) {
                    return;
                }
            }
        }));
    }
}
