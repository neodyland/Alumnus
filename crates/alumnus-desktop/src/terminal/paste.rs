use super::Terminal;
use alacritty_terminal::term::TermMode;
use gpui::{App, ClipboardItem, PromptButton, PromptLevel, Window, prelude::*};
use tokio::sync::oneshot;
impl Terminal {
    pub fn copy(&self, cx: &App) -> bool {
        if let Some(selection) = self
            .term
            .selection_to_string()
            .filter(|text| !text.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(selection));
            true
        } else {
            false
        }
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(text, window, cx);
        }
    }

    pub(crate) fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        if !self.term.mode().contains(TermMode::BRACKETED_PASTE) && text.contains(['\r', '\n']) {
            let [title, detail, cancel, paste] = &self.paste_prompt;
            let answer = window.prompt(
                PromptLevel::Warning,
                title,
                Some(detail),
                &[
                    PromptButton::cancel(cancel.clone()),
                    PromptButton::ok(paste.clone()),
                ],
                cx,
            );
            cx.spawn(async move |terminal, cx| {
                if answer.await == Ok(1) {
                    let _ = terminal.update(cx, |terminal, cx| terminal.send_paste(&text, cx));
                }
            })
            .detach();
        } else {
            self.send_paste(&text, cx);
        }
    }

    pub(super) fn send_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let safe = sanitize_paste(text);
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.send_text(
                &format!("\x1b[200~{safe}\x1b[201~"),
                (!safe.is_empty()).then_some(true),
                cx,
            );
        } else {
            let text = safe.replace("\r\n", "\r").replace('\n', "\r");
            self.send_text(&text, Some(!text.ends_with('\r')), cx);
        }
    }

    pub(crate) fn can_run_snippet(&self) -> bool {
        self.connected && !self.editing_input && !self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    pub(crate) fn run_startup_snippet(&mut self, script: &str, cx: &mut Context<Self>) -> bool {
        !self.input_sent && self.run_snippet(script, None, cx)
    }

    pub(crate) fn can_paste_snippet(&self) -> bool {
        self.connected
    }

    pub(crate) fn paste_snippet(&mut self, script: &str, cx: &mut Context<Self>) -> bool {
        let script = sanitize_paste(script);
        if !self.connected || script.trim().is_empty() {
            return false;
        }
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.send_text(&format!("\x1b[200~{script}\x1b[201~"), Some(true), cx)
        } else {
            let script = script.trim_end_matches(['\r', '\n']);
            !script.contains(['\r', '\n']) && self.send_text(script, Some(true), cx)
        }
    }

    pub(crate) fn run_snippet(
        &mut self,
        script: &str,
        written: Option<oneshot::Sender<()>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let script = sanitize_paste(script);
        if !self.can_run_snippet() || script.trim().is_empty() {
            return false;
        }
        let script = script.trim_end_matches(['\r', '\n']);
        let text = if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            format!("\x1b[200~{script}\x1b[201~\r")
        } else {
            format!("{}\r", script.replace("\r\n", "\r").replace('\n', "\r"))
        };
        if self.send_input(&text, Some(false), written, cx) {
            super::history::record(script, cx);
            true
        } else {
            false
        }
    }
}
fn sanitize_paste(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\t' | '\n' | '\r'))
        .collect()
}

#[test]
fn snippet_text_strips_terminal_controls_and_preserves_line_breaks() {
    assert_eq!(
        sanitize_paste("one\x1b\x03\x1c\x1a\x04\u{009b}\ntwo\tthree\r\n"),
        "one\ntwo\tthree\r\n"
    );
}
