use std::{
    f32::consts::TAU,
    time::{Duration, Instant},
};

use gpui::{Div, PathBuilder, Window, canvas, div, point, prelude::*, px, relative};
use gpui_component::animation::ease_out_cubic;
use gpui_kit_assets::IconName;

use crate::ui::{self, ACCENT, FAILURE_COLOR, STRONG_BORDER};

const SEGMENT_DURATION: Duration = Duration::from_millis(460);
const RING_TRANSITION: Duration = Duration::from_millis(180);
const RING_PERIOD: Duration = Duration::from_millis(1040);
const USERNAME_LEAD_IN: Duration = Duration::from_millis(180);
const FAILURE_DURATION: Duration = Duration::from_millis(220);
const NODE_SIZE: f32 = 24.;
const TRACK_HEIGHT: f32 = 4.;
const ROW_HEIGHT: f32 = 42.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Username,
    Transport,
    Host,
    Verify,
    Authenticate,
    Shell,
    KeyExport,
}

impl Stage {
    fn icon(self, failed: bool) -> IconName {
        match self {
            Self::Username => IconName::User,
            Self::Transport if failed => IconName::PlugZap,
            Self::Transport => IconName::Plug,
            Self::Host => IconName::Server,
            Self::Verify => IconName::ShieldCheck,
            Self::Authenticate => IconName::KeyRound,
            Self::Shell => IconName::SquareTerminal,
            Self::KeyExport => IconName::Key,
        }
    }
}

pub(super) enum ProgressState {
    Username { chained: bool },
    Connecting { waiting: bool },
    Shell(f32),
    Failed,
    Stopped,
}

pub(super) struct ConnectionProgress {
    destination: Stage,
    reached: Vec<Stage>,
    started_at: Instant,
    advanced_at: Option<Instant>,
    failed_at: Option<Instant>,
}

impl Default for ConnectionProgress {
    fn default() -> Self {
        Self {
            destination: Stage::Shell,
            reached: vec![Stage::Transport],
            started_at: Instant::now(),
            advanced_at: None,
            failed_at: None,
        }
    }
}

impl ConnectionProgress {
    pub(super) fn set_destination(&mut self, destination: Stage) {
        self.destination = destination;
    }

    pub(super) fn advance(&mut self, stage: Stage) {
        self.reached.push(stage);
        self.advanced_at = Some(Instant::now());
    }

    pub(super) fn authenticate(&mut self) {
        if self.reached.last() != Some(&Stage::Authenticate) {
            self.advance(Stage::Authenticate);
        }
    }

    pub(super) fn fail(&mut self) {
        self.failed_at.get_or_insert_with(Instant::now);
    }

    pub(super) fn remaining_animation(&self, now: Instant) -> Duration {
        self.advanced_at.map_or(Duration::ZERO, |advanced| {
            SEGMENT_DURATION.saturating_sub(now.duration_since(advanced))
        })
    }

    pub(super) fn render(&self, state: ProgressState, window: &Window, reduce_motion: bool) -> Div {
        let now = Instant::now();
        let chained_username = matches!(state, ProgressState::Username { chained: true });
        let reached: &[Stage] = match state {
            ProgressState::Username { chained: true } => &[Stage::Transport, Stage::Username],
            ProgressState::Username { chained: false } => &[Stage::Username],
            _ => &self.reached,
        };
        let current = reached.len() - 1;
        let destination = reached.len();
        let failed = matches!(state, ProgressState::Failed);
        let connecting = matches!(state, ProgressState::Connecting { .. });
        let waiting = matches!(state, ProgressState::Connecting { waiting: true });
        let started = now.saturating_duration_since(self.started_at);
        let movement_start = self
            .advanced_at
            .or_else(|| chained_username.then_some(self.started_at + USERNAME_LEAD_IN));
        let movement_elapsed = movement_start.map(|start| now.saturating_duration_since(start));
        let moving = !reduce_motion && movement_start.is_some() && !failed;
        let travel = if moving {
            ease_out_cubic(fraction(
                movement_elapsed.unwrap_or_default(),
                SEGMENT_DURATION,
            ))
        } else {
            1.
        };
        let shell_fill = match state {
            ProgressState::Shell(fill) => fill,
            ProgressState::Failed if !reduce_motion => {
                let elapsed = self.failed_at.map(|at| now.saturating_duration_since(at));
                if elapsed.is_some_and(|elapsed| elapsed < FAILURE_DURATION) {
                    window.request_animation_frame();
                }
                ease_out_cubic(fraction(
                    elapsed.unwrap_or(FAILURE_DURATION),
                    FAILURE_DURATION,
                ))
            }
            ProgressState::Failed => 1.,
            _ => 0.,
        };
        let ring = if reduce_motion
            || failed
            || matches!(state, ProgressState::Stopped | ProgressState::Shell(_))
        {
            0.
        } else if waiting || moving && travel < 1. {
            ease_out_cubic(fraction(started, RING_TRANSITION))
        } else if moving {
            1. - ease_out_cubic(fraction(
                movement_elapsed
                    .unwrap_or_default()
                    .saturating_sub(SEGMENT_DURATION),
                RING_TRANSITION,
            ))
        } else {
            0.
        };
        if !reduce_motion && (waiting || travel < 1. || ring > 0.) {
            window.request_animation_frame();
        }
        let spinning = (ring > 0.).then_some((started, ring));
        let mut stages = reached.to_vec();
        stages.push(self.destination);

        // Wrap long routes before the nodes crowd out the connecting lines.
        let panel_width = f32::from(window.viewport_size().width.min(px(420.)));
        let per_row = (((panel_width - 40.) / 40.) as usize).clamp(2, 9);
        div()
            .flex()
            .flex_col()
            .px_2()
            .children(
                stages
                    .chunks(per_row)
                    .enumerate()
                    .map(|(row_index, stages)| {
                        let first = row_index * per_row;
                        let last = first + stages.len() - 1;
                        let before_current = last < current;
                        let current_offset =
                            (first..=last).contains(&current).then(|| current - first);
                        let has_trailing_row = last < destination;
                        let active = if let Some(offset) = current_offset {
                            stage_position(offset, stages.len(), current_offset, travel)
                        } else if before_current {
                            1.
                        } else {
                            0.
                        };
                        let shell = if last == destination && current_offset.is_some() {
                            active + (1. - active) * shell_fill
                        } else {
                            active
                        };
                        let leading = if first == destination && current_offset.is_none() {
                            shell_fill
                        } else if before_current || current_offset.is_some() {
                            1.
                        } else {
                            0.
                        };
                        let color = if failed { FAILURE_COLOR } else { ACCENT };
                        let mut row = div()
                            .relative()
                            .h(px(ROW_HEIGHT))
                            .mx(px(NODE_SIZE / 2.))
                            .when(stages.len() > 1, |row| {
                                row.child(timeline_line(active, shell, failed))
                            })
                            .when(first > 0, |row| {
                                row.child(
                                    track()
                                        .left(px(-8.))
                                        .w(px(8.))
                                        .bg(STRONG_BORDER.rgb())
                                        .child(
                                            div().h_full().w(relative(leading)).bg((if first
                                                == destination
                                            {
                                                color
                                            } else {
                                                ACCENT
                                            })
                                            .rgb()),
                                        ),
                                )
                            })
                            .when(has_trailing_row, |row| {
                                row.child(
                                    track().right(px(-8.)).w(px(8.)).bg((if before_current {
                                        ACCENT
                                    } else {
                                        STRONG_BORDER
                                    })
                                    .rgb()),
                                )
                            });
                        for (offset, stage) in stages.iter().enumerate() {
                            let index = first + offset;
                            let is_current = index == current;
                            let is_destination = index == destination;
                            let is_previous = index + 1 == current;
                            let at = stage_position(offset, stages.len(), current_offset, travel);
                            // Keep the ring over the previous stage until the next icon has room to move.
                            let at_start = travel == 0. && is_current;
                            let ring_here = if travel == 0. {
                                is_previous
                            } else {
                                is_current
                            };
                            let show_ring = spinning.filter(|_| ring_here);
                            let scale = if is_current && moving {
                                ease_out_cubic((travel * 6.).min(1.))
                            } else {
                                1.
                            };
                            let glyph = stage.icon(failed && is_current);
                            let node_color = if is_destination {
                                STRONG_BORDER
                            } else if failed && is_current {
                                FAILURE_COLOR
                            } else {
                                ACCENT
                            };
                            row = row.child(
                                div()
                                    .absolute()
                                    .left(relative(at))
                                    .top(px((ROW_HEIGHT - NODE_SIZE) / 2.))
                                    .ml(px(-NODE_SIZE / 2.))
                                    .size(px(NODE_SIZE))
                                    .when(!at_start, |slot| {
                                        slot.child(timeline_node(glyph, node_color, scale))
                                    })
                                    .when(is_destination && shell_fill > 0., |slot| {
                                        slot.child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .opacity(shell_fill)
                                                .child(timeline_node(glyph, color, 1.)),
                                        )
                                    })
                                    .when(
                                        is_current
                                            && reduce_motion
                                            && (connecting
                                                || matches!(state, ProgressState::Username { .. })),
                                        |slot| {
                                            slot.child(
                                                div()
                                                    .absolute()
                                                    .inset(px(-3.))
                                                    .rounded_full()
                                                    .border_2()
                                                    .border_color(ACCENT.rgb()),
                                            )
                                        },
                                    )
                                    .when_some(show_ring, |slot, (elapsed, opacity)| {
                                        slot.child(spinner_ring(elapsed, opacity))
                                    }),
                            );
                        }
                        row
                    }),
            )
    }
}

fn fraction(elapsed: Duration, duration: Duration) -> f32 {
    (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.)
}

fn stage_position(offset: usize, count: usize, current: Option<usize>, travel: f32) -> f32 {
    let target = offset as f32 / count.saturating_sub(1).max(1) as f32;
    let Some(current) = current.filter(|current| *current > 0 && offset <= *current) else {
        return target;
    };
    // When the destination wraps, it occupied the last slot of this row before the new stage.
    let previous_intervals = if current == count - 1 {
        count - 1
    } else {
        count - 2
    };
    let previous = offset.min(current - 1) as f32 / previous_intervals.max(1) as f32;
    previous + (target - previous) * travel
}

fn track() -> Div {
    div()
        .absolute()
        .h(px(TRACK_HEIGHT))
        .top(px((ROW_HEIGHT - TRACK_HEIGHT) / 2.))
}

fn timeline_line(active: f32, fill: f32, failed: bool) -> Div {
    track()
        .left_0()
        .right_0()
        .bg(STRONG_BORDER.rgb())
        .child(
            div()
                .absolute()
                .left_0()
                .h_full()
                .w(relative(fill))
                .bg((if failed { FAILURE_COLOR } else { ACCENT }).rgb()),
        )
        .when(failed, |line| {
            line.child(
                div()
                    .absolute()
                    .left_0()
                    .h_full()
                    .w(relative(active))
                    .bg(ACCENT.rgb()),
            )
        })
}

fn timeline_node(icon: IconName, color: ui::Color, scale: f32) -> Div {
    ui::connection_progress_node(icon, NODE_SIZE * scale, 13. * scale, color)
        .absolute()
        .top(px(NODE_SIZE * (1. - scale) / 2.))
        .left(px(NODE_SIZE * (1. - scale) / 2.))
        .opacity(scale)
}

fn spinner_ring(elapsed: Duration, opacity: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let center = bounds.center();
            let radius = px(11. + 6.5 * opacity);
            let period = RING_PERIOD.as_secs_f32();
            let start = elapsed.as_secs_f32().rem_euclid(period) / period * TAU;
            let on_ring = |angle: f32| center + point(radius * angle.cos(), radius * angle.sin());
            let mut path = PathBuilder::stroke(px(5.5 * opacity));
            path.move_to(on_ring(start));
            path.arc_to(
                point(radius, radius),
                px(0.),
                true,
                true,
                on_ring(start + TAU * 0.75),
            );
            if let Ok(path) = path.build() {
                window.paint_path(path, ACCENT.rgb().opacity(opacity));
            }
        },
    )
    .absolute()
    .inset(px(-9.))
}
