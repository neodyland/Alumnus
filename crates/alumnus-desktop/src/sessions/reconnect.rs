use std::time::{Duration, Instant};

use alumnus_client_core::ssh;
use gpui::{
    Animation, AnimationExt as _, Entity, FontWeight, Role, Task, Window, div, prelude::*, px,
};
use gpui_component::{
    animation::ease_out_cubic,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;

use super::{Phase, Session, SessionEvent};
use crate::{
    terminal::Terminal,
    tr,
    ui::{self, BORDER, MUTED, SUCCESS, SURFACE},
};

const INITIAL_DELAY: Duration = Duration::from_secs(5);
const MAX_DELAY: Duration = Duration::from_secs(30);

pub(super) struct Reconnect {
    pub(super) terminal: Entity<Terminal>,
    next_delay: Duration,
    countdown: Option<Countdown>,
}

struct Countdown {
    deadline: Instant,
    duration: Duration,
    _task: Task<()>,
}

impl Session {
    pub(super) fn retry_after_close(
        &mut self,
        result: &Result<Option<u32>, ssh::Error>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let connected = matches!(self.phase, Phase::Connected);
        let Some(shell) = self.shell_mut() else {
            return;
        };
        let previous = shell.reconnect.take();
        let retry = match result {
            Ok(status) => status.is_none(),
            Err(error) => error.is_transport_failure(),
        };
        if !retry {
            return;
        }
        let (terminal, delay) = match previous {
            Some(reconnect) => (reconnect.terminal, reconnect.next_delay),
            None if connected => {
                let Some(terminal) = shell.terminal.clone() else {
                    return;
                };
                (terminal, INITIAL_DELAY)
            }
            None => return,
        };
        if !crate::appearance::terminal_preferences(cx).autoreconnect {
            shell.reconnect = Some(Reconnect {
                terminal,
                next_delay: INITIAL_DELAY,
                countdown: None,
            });
            return;
        }
        let deadline = Instant::now() + delay;
        let clock = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let _ = this.update_in(cx, |this, window, cx| {
                        if !crate::appearance::terminal_preferences(cx).autoreconnect {
                            if let Some(reconnect) =
                                this.shell_mut().and_then(|shell| shell.reconnect.as_mut())
                            {
                                reconnect.countdown = None;
                            }
                            cx.notify();
                        } else if this.reconnect_waiting() {
                            this.reconnect_now(window, cx);
                        }
                    });
                    return;
                }
                clock.timer(remaining.min(Duration::from_secs(1))).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        shell.reconnect = Some(Reconnect {
            terminal,
            next_delay: (delay * 2).min(MAX_DELAY),
            countdown: Some(Countdown {
                deadline,
                duration: delay,
                _task: task,
            }),
        });
    }

    pub(super) fn reconnect_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Closed(_)) {
            return;
        }
        let Some(shell) = self.shell_mut() else {
            return;
        };
        if let Some(reconnect) = &mut shell.reconnect {
            reconnect.countdown = None;
        } else if shell.reached_shell
            && let Some(terminal) = shell.terminal.clone()
        {
            shell.reconnect = Some(Reconnect {
                terminal,
                next_delay: INITIAL_DELAY,
                countdown: None,
            });
        } else {
            return;
        }
        self.connect(window, cx);
    }

    pub(super) fn reconnect_waiting(&self) -> bool {
        self.reconnect_state()
            .is_some_and(|reconnect| reconnect.countdown.is_some())
    }

    pub(super) fn reconnect_state(&self) -> Option<&Reconnect> {
        self.shell()?.reconnect.as_ref()
    }

    pub(super) fn reconnect_terminal(&self) -> Option<&Entity<Terminal>> {
        self.reconnect_state()
            .and_then(|reconnect| match self.phase {
                Phase::Connecting | Phase::Authenticating | Phase::Closed(_) => {
                    Some(&reconnect.terminal)
                }
                Phase::Choose(_) if self.is_authenticating() => Some(&reconnect.terminal),
                _ => None,
            })
    }

    pub(super) fn reconnect_dialog(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let reconnect = self.reconnect_state()?;
        let reduce_motion = cx.reduce_motion();
        let countdown = reconnect
            .countdown
            .as_ref()
            .filter(|_| crate::appearance::terminal_preferences(cx).autoreconnect);
        let (counter, subtitle) = match countdown {
            Some(countdown) => {
                let remaining = countdown.deadline.saturating_duration_since(Instant::now());
                let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
                let fraction = if reduce_motion {
                    seconds as f32 / countdown.duration.as_secs_f32()
                } else {
                    window.request_animation_frame();
                    remaining.as_secs_f32() / countdown.duration.as_secs_f32()
                };
                let seconds = seconds.max(1);
                (
                    ui::countdown_badge(seconds, fraction, SUCCESS),
                    self.text(tr!("reconnecting_in", seconds = seconds)),
                )
            }
            None if matches!(self.phase, Phase::Closed(_)) => (
                ui::countdown_badge_frame()
                    .child(ui::icon(IconName::RotateCw, 16.).text_color(MUTED.rgb())),
                self.text(tr!("autoreconnect_disabled")),
            ),
            None => (
                ui::countdown_badge_frame()
                    .child(ui::icon(IconName::RotateCw, 16.).text_color(SUCCESS.rgb())),
                self.text(tr!("reconnecting")),
            ),
        };
        let title = self.text(tr!("ssh_session_disconnected"));
        let waiting = matches!(self.phase, Phase::Closed(_));
        let dismiss = self.text(tr!("cancel_reconnect"));
        let panel = div()
            .id("ssh-reconnect")
            .occlude()
            .relative()
            .flex()
            .items_start()
            .gap_2()
            .w(px(302.))
            .max_w_full()
            .rounded(px(crate::ui::SECTION_RADIUS))
            .border_1()
            .border_color(BORDER.rgb())
            .bg(SURFACE.rgb())
            .shadow_md()
            .p_2()
            .child(counter)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .id("ssh-reconnect-status")
                            .role(Role::Label)
                            .aria_value(subtitle.clone())
                            .pr(px(23.))
                            .text_size(px(crate::ui::TEXT_SM))
                            .line_height(px(17.))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_color(MUTED.rgb()).child(subtitle)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .when(waiting, |buttons| {
                                buttons.child(
                                    Button::new("reconnect-now")
                                        .primary()
                                        .h(px(26.))
                                        .accessibility_label(self.text(tr!("reconnect")))
                                        .child(
                                            div()
                                                .text_size(px(crate::ui::TEXT_SM))
                                                .child(self.text(tr!("reconnect"))),
                                        )
                                        .child(div().text_size(px(crate::ui::TEXT_SM)).child("↵"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.reconnect_now(window, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("close-disconnected-terminal")
                                    .secondary()
                                    .h(px(26.))
                                    .text_size(px(crate::ui::TEXT_SM))
                                    .label(self.text(tr!("close_terminal")))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(SessionEvent::Close);
                                    })),
                            ),
                    ),
            )
            .child(
                div().absolute().top_1().right_1().child(
                    ui::icon_button("dismiss-reconnect", IconName::X, dismiss)
                        .ghost()
                        .size(px(24.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.disconnect(cx);
                            this.focus_current(window, cx);
                        })),
                ),
            );
        Some(
            div()
                .absolute()
                .left(px(20.))
                .bottom(px(18.))
                .child(if reduce_motion {
                    panel.into_any_element()
                } else {
                    panel
                        .with_animation(
                            "reconnect-dialog-entry",
                            Animation::new(Duration::from_millis(160)).with_easing(ease_out_cubic),
                            |panel, progress| panel.top(px(8. * (1. - progress))).opacity(progress),
                        )
                        .into_any_element()
                }),
        )
    }
}
