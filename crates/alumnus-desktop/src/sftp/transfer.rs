use std::{
    ffi::OsString,
    rc::Rc,
    time::{Duration, Instant},
};

use alumnus_client_core::ssh::sftp::Progress;
use gpui::{Task, Window, div, prelude::*, px, relative};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use tokio::sync::watch;
use tokio_util::sync::{CancellationToken, DropGuard};

use super::view::size;
use crate::{tr, ui};

pub(crate) struct TransferBar {
    messages: Rc<NativeI18n>,
    active: Option<Active>,
}

struct Active {
    current: Option<Current>,
    cancel: CancellationToken,
    _cancel_on_drop: DropGuard,
    _updates: Task<()>,
}

#[derive(Clone)]
struct Current {
    name: OsString,
    copied: u64,
    total: Option<u64>,
    started: Instant,
}

pub(super) struct Reporter {
    pub cancel: CancellationToken,
    update: watch::Sender<Option<Current>>,
}

impl Reporter {
    pub fn report(&self, progress: Progress) {
        self.update.send_modify(|status| {
            let started = status
                .as_ref()
                .filter(|status| progress.copied != 0 && progress.name == status.name)
                .map_or_else(Instant::now, |status| status.started);
            *status = Some(Current {
                name: progress.name,
                copied: progress.copied,
                total: progress.total,
                started,
            });
        });
    }
}

impl TransferBar {
    pub(crate) fn new(messages: Rc<NativeI18n>) -> Self {
        Self {
            messages,
            active: None,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn begin(&mut self, cx: &mut Context<Self>) -> Option<Reporter> {
        if self.is_active() {
            return None;
        }
        let (update, mut receive) = watch::channel::<Option<Current>>(None);
        let clock = cx.background_executor().clone();
        let updates = cx.spawn(async move |bar, cx| {
            while receive.changed().await.is_ok() {
                clock.timer(Duration::from_millis(150)).await;
                let snapshot = receive.borrow_and_update().clone();
                if bar
                    .update(cx, |bar, cx| {
                        if let Some(active) = &mut bar.active {
                            active.current = snapshot;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        let cancel = CancellationToken::new();
        self.active = Some(Active {
            current: None,
            cancel: cancel.clone(),
            _cancel_on_drop: cancel.clone().drop_guard(),
            _updates: updates,
        });
        cx.notify();
        Some(Reporter { cancel, update })
    }

    pub(super) fn finish(&mut self, cx: &mut Context<Self>) {
        self.active = None;
        cx.notify();
    }
}

impl Render for TransferBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(active) = self.active.as_ref() else {
            return div();
        };
        let cancelling = active.cancel.is_cancelled();
        let (name, detail, fraction) = active.current.as_ref().map_or_else(
            || {
                (
                    String::new(),
                    self.messages.format(&tr!("sftp_copying")),
                    0.,
                )
            },
            |current| {
                let copied = size(current.copied);
                let rate = (current.copied as f64 / current.started.elapsed().as_secs_f64().max(1.))
                    as u64;
                let mut detail = copied;
                let mut fraction = 0.;
                if let Some(total) = current.total {
                    detail.push_str(&format!(" / {}", size(total)));
                    fraction = if total == 0 {
                        1.
                    } else {
                        (current.copied as f32 / total as f32).min(1.)
                    };
                }
                if rate != 0 {
                    detail.push_str(&format!(" · {}/s", size(rate)));
                    if let Some(total) = current.total.filter(|total| *total > current.copied) {
                        let remaining = total.saturating_sub(current.copied).div_ceil(rate);
                        let eta = if remaining >= 60 {
                            self.messages.format(&tr!(
                                "sftp_remaining_minutes",
                                minutes = remaining.div_ceil(60)
                            ))
                        } else {
                            self.messages
                                .format(&tr!("sftp_remaining_seconds", seconds = remaining))
                        };
                        detail.push_str(&format!(" · {eta}"));
                    }
                }
                (
                    ui::visible_text(&current.name.to_string_lossy(), false),
                    detail,
                    fraction,
                )
            },
        );
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(40.))
            .w_full()
            .px_3()
            .gap_3()
            .border_t_1()
            .border_color(ui::DIVIDER.rgb())
            .bg(ui::CHROME.rgb())
            .text_size(px(ui::TEXT_SM))
            .text_color(ui::MUTED.rgb())
            .child(ui::icon(IconName::File, 17.))
            .when(!name.is_empty(), |row| {
                row.child(
                    div()
                        .max_w(px(290.))
                        .min_w_0()
                        .truncate()
                        .text_color(ui::TEXT.rgb())
                        .child(name),
                )
            })
            .child(div().flex_1().min_w_0().truncate().child(if cancelling {
                self.messages.format(&tr!("sftp_discarding"))
            } else {
                detail
            }))
            .child(
                div()
                    .w((window.viewport_size().width * 0.24).min(px(300.)))
                    .h(px(4.))
                    .rounded_full()
                    .bg(ui::BORDER.rgb())
                    .overflow_hidden()
                    .child(div().w(relative(fraction)).h_full().bg(ui::ACCENT.rgb())),
            )
            .child(
                Button::new("sftp-discard-transfer")
                    .ghost()
                    .label(self.messages.format(&tr!("sftp_discard")))
                    .disabled(cancelling)
                    .on_click(cx.listener(|bar, _, _, cx| {
                        if let Some(active) = &bar.active {
                            active.cancel.cancel();
                        }
                        cx.notify();
                    })),
            )
    }
}
