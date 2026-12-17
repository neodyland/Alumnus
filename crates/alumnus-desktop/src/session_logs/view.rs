use std::{
    rc::Rc,
    time::{Duration, UNIX_EPOCH},
};

use alumnus_client_core::store::{
    Store,
    session_logs::{Entry, PAGE_SIZE},
};
use gpui::{
    ClipboardItem, Div, Entity, FontWeight, Role, ScrollHandle, Subscription, Task, Window, div,
    prelude::*, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use jiff::ZonedDateTime;
use mf2::native::NativeI18n;
use tokio::runtime::Handle;

use crate::{
    tr,
    ui::{
        self, DIVIDER, ERROR, MUTED,
        confirmation_dialog::{Confirmation, confirm_action},
    },
};

pub(crate) struct SessionLogs {
    runtime: Handle,
    messages: Rc<NativeI18n>,
    store: Option<Store>,
    search: Entity<InputState>,
    _search_updates: Subscription,
    scroll: ScrollHandle,
    watch: Option<Task<()>>,
    copied: Option<Task<()>>,
    page: usize,
    selection: Option<String>,
    rows: Vec<Entry>,
    output: Result<String, ()>,
    ranges: Vec<std::ops::Range<usize>>,
    output_page: usize,
    loading: bool,
    failed: bool,
    delete_failed: bool,
}

pub(crate) fn timestamp(seconds: i64) -> String {
    u64::try_from(seconds)
        .ok()
        .and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s)))
        .and_then(|time| ZonedDateTime::try_from(time).ok())
        .map(|time| time.strftime("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

// Bound both shaping work and line count even for one long line or a flood of line breaks.
fn pages(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    // ConPTY clears the initial screen with a full viewport of blank lines.
    let first = text.len() - text.trim_start_matches('\n').len();
    let mut start = first;
    let mut lines = 0;
    for (relative, c) in text[first..].char_indices() {
        let offset = first + relative;
        if offset - start >= 8192 || lines == 200 {
            ranges.push(start..offset);
            start = offset;
            lines = 0;
        }
        lines += usize::from(c == '\n');
    }
    if start < text.len() {
        ranges.push(start..text.len());
    }
    ranges
}

impl SessionLogs {
    pub(crate) fn new(
        runtime: Handle,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("session_log_search")))
        });
        let updates = cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.page = 0;
                this.refresh(cx);
            }
        });
        Self {
            runtime,
            messages,
            store: None,
            search,
            _search_updates: updates,
            scroll: ScrollHandle::new(),
            watch: None,
            copied: None,
            page: 0,
            selection: None,
            rows: Vec::new(),
            output: Ok(String::new()),
            ranges: Vec::new(),
            output_page: 0,
            loading: false,
            failed: false,
            delete_failed: false,
        }
    }

    pub(crate) fn set_visible(
        &mut self,
        visible: bool,
        store: Option<Store>,
        cx: &mut Context<Self>,
    ) {
        self.store = if visible { store } else { None };
        self.selection = None;
        self.refresh(cx);
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.watch = None;
        self.rows.clear();
        self.output = Ok(String::new());
        self.ranges.clear();
        self.output_page = 0;
        self.copied = None;
        self.scroll.set_offset(Default::default());
        self.failed = self.store.is_none();
        self.delete_failed = false;
        self.loading = !self.failed;
        cx.notify();
        let Some(store) = self.store.clone() else {
            return;
        };
        let runtime = self.runtime.clone();
        let query = self.search.read(cx).value().trim().to_owned();
        let selected = self.selection.clone();
        let offset = self.page * PAGE_SIZE;
        let clock = cx.background_executor().clone();
        self.watch = Some(cx.spawn(async move |this, cx| {
            let mut loaded_chunk = None;
            loop {
                let store = store.clone();
                let query = query.clone();
                let selected = selected.clone();
                let result = runtime
                    .spawn(async move {
                        let mut output = None;
                        let rows = if let Some(id) = selected {
                            let entry = store.session_log(&id).await?;
                            if let Some(entry) = &entry
                                && entry.recording
                                && entry.last_chunk != loaded_chunk
                            {
                                output = Some(store.session_output(&id).await.map_err(|_| ()));
                            }
                            entry.into_iter().collect()
                        } else {
                            store.session_logs(&query, offset).await?
                        };
                        Ok::<_, alumnus_client_core::store::StoreError>((rows, output))
                    })
                    .await;
                let keep = this.update(cx, |this, cx| {
                    let Ok(Ok((rows, output))) = result else {
                        this.loading = false;
                        this.failed = true;
                        cx.notify();
                        return false;
                    };
                    if rows.is_empty() && (this.selection.is_some() || this.page > 0) {
                        this.selection = None;
                        this.page = 0;
                        this.refresh(cx);
                        return false;
                    }
                    if let Some(output) = output {
                        loaded_chunk = rows.first().and_then(|entry| entry.last_chunk);
                        this.ranges = pages(output.as_deref().unwrap_or_default());
                        this.output = output;
                        this.output_page =
                            this.output_page.min(this.ranges.len().saturating_sub(1));
                    }
                    if this.loading || this.rows != rows {
                        this.loading = false;
                        this.rows = rows;
                        cx.notify();
                    }
                    this.selection.is_none()
                        || this.rows.first().is_some_and(|row| row.ended.is_none())
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
                clock.timer(Duration::from_secs(2)).await;
            }
        }));
    }

    fn status(&self, row: &Entry) -> String {
        if row.interrupted {
            self.messages.format(&tr!("session_log_interrupted"))
        } else if let Some(status) = &row.outcome {
            status.clone()
        } else if row.ended.is_some() {
            self.messages.format(&tr!("disconnected"))
        } else if row.connected.is_some() {
            self.messages.format(&tr!("connected"))
        } else {
            self.messages.format(&tr!("connecting"))
        }
    }

    fn delete(&mut self, id: String, target: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        confirm_action(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title: self.messages.format(&tr!("session_log_delete")),
                description: self
                    .messages
                    .format(&tr!("session_log_delete_help", target = target.as_str())),
                action_id: "confirm-delete-session-log",
                action_label: self.messages.format(&tr!("sftp_delete")),
                enabled: true,
                destructive: true,
            },
            move |this, _, cx| {
                let task = this
                    .runtime
                    .spawn(async move { store.delete_session_log(&id).await });
                cx.spawn(async move |this, cx| {
                    let success = matches!(task.await, Ok(Ok(())));
                    let _ = this.update(cx, |this, cx| {
                        if success {
                            this.selection = None;
                            this.refresh(cx);
                        } else {
                            this.delete_failed = true;
                            cx.notify();
                        }
                    });
                })
                .detach();
            },
        );
    }

    fn row(&self, row: &Entry, cx: &Context<Self>) -> Div {
        let id = row.id.clone();
        let target = row.target.clone();
        let status = self.status(row);
        let open = id.clone();
        let date = timestamp(row.started);
        div()
            .flex()
            .items_center()
            .gap_1()
            .py_1()
            .border_b_1()
            .border_color(DIVIDER.rgb())
            .child(
                Button::new(gpui::SharedString::from(format!("session-{id}")))
                    .ghost()
                    .flex_1()
                    .min_w_0()
                    .h(px(58.))
                    .px_2()
                    .accessibility_label(format!("{target} {date} {status}"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .min_w_0()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(48.))
                                    .flex_shrink_0()
                                    .text_color(MUTED.rgb())
                                    .child(row.protocol.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .text_left()
                                    .gap_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(target.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(MUTED.rgb())
                                            .text_size(px(ui::TEXT_SM))
                                            .truncate()
                                            .child(format!("{date}   ·   {status}")),
                                    ),
                            )
                            .child(ui::icon(IconName::ChevronRight, 14.)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selection = Some(open.clone());
                        this.refresh(cx);
                    })),
            )
            .child(
                ui::icon_button(
                    gpui::SharedString::from(format!("session-delete-{id}")),
                    IconName::Trash,
                    self.messages.format(&tr!("session_log_delete")),
                )
                .ghost()
                .disabled(row.ended.is_none() && !row.interrupted)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.delete(id.clone(), target.clone(), window, cx)
                })),
            )
    }

    fn pagination(&self, cx: &Context<Self>) -> Div {
        let detail = self.selection.is_some();
        let (page, next) = if detail {
            (self.output_page, self.output_page + 1 < self.ranges.len())
        } else {
            (self.page, self.rows.len() > PAGE_SIZE)
        };
        div()
            .flex()
            .gap_2()
            .items_center()
            .when(page > 0 || next, |bar| {
                bar.py_1()
                    .child(
                        ui::icon_button(
                            "session-log-prev",
                            IconName::ChevronLeft,
                            self.messages.format(&tr!("session_log_previous")),
                        )
                        .ghost()
                        .disabled(page == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.change_page(false, cx))),
                    )
                    .child(
                        self.messages
                            .format(&tr!("session_log_page", page = (page + 1) as u64)),
                    )
                    .child(
                        ui::icon_button(
                            "session-log-next",
                            IconName::ChevronRight,
                            self.messages.format(&tr!("session_log_next")),
                        )
                        .ghost()
                        .disabled(!next)
                        .on_click(cx.listener(|this, _, _, cx| this.change_page(true, cx))),
                    )
            })
    }

    fn change_page(&mut self, next: bool, cx: &mut Context<Self>) {
        let change = |n: usize| if next { n + 1 } else { n.saturating_sub(1) };
        if self.selection.is_some() {
            self.output_page = change(self.output_page);
            self.scroll.set_offset(Default::default());
            cx.notify();
        } else {
            self.page = change(self.page);
            self.refresh(cx);
        }
    }

    fn detail(&self, row: &Entry, cx: &Context<Self>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_normal()
                    .child(format!("{}   ·   {}", row.protocol, row.target)),
            )
            .child(self.status(row));
        let mut times = vec![format!(
            "{}   {}",
            self.messages.format(&tr!("session_log_started")),
            timestamp(row.started)
        )];
        if let Some(end) = row.ended {
            times.push(format!(
                "{}   {}",
                self.messages.format(&tr!("session_log_ended")),
                timestamp(end)
            ));
            let secs = end.saturating_sub(row.started).max(0);
            times.push(format!(
                "{}   {:02}:{:02}:{:02}",
                self.messages.format(&tr!("session_log_duration")),
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            ));
        }
        body = body
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .whitespace_normal()
                    .child(times.join("     ")),
            )
            .child(
                div()
                    .mt_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(DIVIDER.rgb())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.messages.format(&tr!("session_log_output"))),
            )
            .when(row.truncated, |body| {
                body.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("session_log_truncated"))),
                )
            });
        let notice = if !row.recording {
            Some(self.messages.format(&tr!("session_log_disabled")))
        } else if self.output.is_err() {
            Some(self.messages.format(&tr!("session_log_output_failed")))
        } else if self.ranges.is_empty() {
            Some(self.messages.format(&tr!("session_log_no_output")))
        } else {
            None
        };
        if let Some(notice) = notice {
            return body.child(
                div()
                    .whitespace_normal()
                    .text_color(MUTED.rgb())
                    .child(notice),
            );
        }
        if let (Ok(output), Some(range)) = (&self.output, self.ranges.get(self.output_page)) {
            body = body.child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(ui::TEXT_SM))
                    .whitespace_normal()
                    .child(output[range.clone()].to_owned()),
            );
        }
        body
    }
}

impl Render for SessionLogs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.messages.format(&tr!("session_logs"));
        let detail = self.selection.is_some();
        let toolbar = ui::library_toolbar()
            .gap_2()
            .when(detail, |bar| {
                bar.child(
                    ui::icon_button(
                        "session-log-back",
                        IconName::ArrowLeft,
                        self.messages.format(&tr!("session_log_back")),
                    )
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selection = None;
                        this.refresh(cx);
                    })),
                )
            })
            .child(
                div()
                    .id("session-logs-heading")
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().flex_1())
            .when(!detail, |bar| {
                bar.child(
                    Input::new(&self.search)
                        .prefix(ui::icon(IconName::Search, 14.))
                        .cleanable(true)
                        .aria_label(self.messages.format(&tr!("session_log_search")))
                        .h(px(ui::BUTTON_HEIGHT))
                        .max_w(px(360.))
                        .flex_1()
                        .min_w_0(),
                )
            })
            .when(detail, |bar| {
                bar.child(
                    ui::library_toolbar_button("copy-session-output")
                        .icon(ui::icon(
                            if self.copied.is_some() {
                                IconName::Check
                            } else {
                                IconName::Copy
                            },
                            15.,
                        ))
                        .label(self.messages.format(&tr!("copy")))
                        .disabled(self.ranges.is_empty())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Ok(output) = &this.output
                                && !output.is_empty()
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(output.clone()));
                                this.copied =
                                    Some(ui::copy_feedback(cx, |this| this.copied = None));
                            }
                        })),
                )
            });
        let body = if self.loading {
            ui::loading(self.messages.format(&tr!("app_logs_loading")), cx)
        } else if self.failed {
            div()
                .text_color(ERROR.rgb())
                .child(self.messages.format(&tr!("session_log_load_failed")))
        } else if let Some(row) = self.rows.first() {
            if detail {
                self.detail(row, cx)
            } else {
                div().children(
                    self.rows
                        .iter()
                        .take(PAGE_SIZE)
                        .map(|row| self.row(row, cx)),
                )
            }
        } else {
            let message = if self.search.read(cx).value().trim().is_empty() {
                tr!("session_log_empty")
            } else {
                tr!("app_logs_no_matches")
            };
            div()
                .text_color(MUTED.rgb())
                .child(self.messages.format(&message))
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(toolbar)
            .when(self.delete_failed, |body| {
                body.child(
                    div()
                        .px_4()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("delete_failed"))),
                )
            })
            .child(
                ui::vertical_scroll(div().id("session-log-content"), &self.scroll)
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .px_4()
                    .py_3()
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .min_h(px(36.))
                    .border_t_1()
                    .border_color(DIVIDER.rgb())
                    .child(
                        div()
                            .text_size(px(ui::TEXT_SM))
                            .text_color(MUTED.rgb())
                            .child(self.messages.format(&tr!("session_log_local"))),
                    )
                    .child(self.pagination(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_initial_viewport_does_not_hide_the_first_line() {
        let text = format!("{}prompt", "\n".repeat(50));
        assert_eq!(&text[pages(&text)[0].clone()], "prompt");
    }

    #[test]
    fn pages_preserve_unicode_and_bound_long_output() {
        let text = format!("{}{}{}", "a".repeat(8191), "あ", "\n".repeat(250));
        let parts: Vec<_> = pages(&text).into_iter().map(|range| &text[range]).collect();
        assert_eq!(parts.concat(), text);
        assert_eq!(parts.len(), 3);
    }
}
