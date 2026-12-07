use std::time::Instant;

use alumnus_sync_protocol::ForwardingMode;
use gpui::{
    App, Div, PathBuilder, Pixels, Point, Rgba, Window, canvas, div, point, prelude::*, px,
    relative,
};
use gpui_kit_assets::IconName;

use crate::ui::{self, ACCENT, CONTROL, FAILURE_COLOR, MUTED, SUCCESS, TEXT};

#[derive(Clone, Copy)]
pub(super) enum Emphasis {
    All,
    Configured,
    Listener,
    Host,
    Destination,
}

#[derive(IntoElement)]
pub(super) struct Diagram {
    pub mode: ForwardingMode,
    pub emphasis: Emphasis,
    pub started: Instant,
}

const LOOP_SECONDS: f32 = 8.;

impl RenderOnce for Diagram {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let reduced = cx.reduce_motion();
        let intro = matches!(self.emphasis, Emphasis::All);
        let all_nodes = matches!(self.emphasis, Emphasis::All | Emphasis::Configured);
        let elapsed = self.started.elapsed().as_secs_f32();
        let time = if reduced || !intro {
            5.
        } else {
            elapsed % LOOP_SECONDS
        };
        if !reduced && (intro || elapsed < 0.24) {
            window.request_animation_frame();
        }
        let transition = if reduced {
            1.
        } else {
            ease_out(elapsed / 0.24)
        };
        let tunnel = if time < 2.05 {
            0.
        } else {
            ease_out((time - 2.05) / 0.7) * ease_out((7.75 - time) / 0.5)
        };
        let route_progress = ((time - 2.5) / 1.4).clamp(0., 1.);
        let routes_dim = if all_nodes { 1. } else { 0.32 };
        let left_opacity = if all_nodes || matches!(self.emphasis, Emphasis::Listener) {
            1.
        } else {
            0.28
        };
        let host_opacity = if all_nodes || matches!(self.emphasis, Emphasis::Host) {
            1.
        } else {
            0.28
        };
        let right_opacity = if all_nodes || matches!(self.emphasis, Emphasis::Destination) {
            1.
        } else {
            0.28
        };
        let remote = self.mode == ForwardingMode::Remote;
        let dynamic = self.mode == ForwardingMode::Dynamic;
        div()
            .relative()
            .h(px(159.))
            .w_full()
            .opacity(transition)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let at = |x: f32, y: f32| {
                            bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
                        };
                        let start = at(0.27, 0.255);
                        let firewall = at(0.40, 0.255);
                        let signal = if time < 0.7 { ACCENT } else { FAILURE_COLOR };
                        let direct_opacity = if intro {
                            (1. - tunnel).max(if reduced { 0.45 } else { 0. })
                        } else {
                            0.45
                        };
                        stroke(
                            window,
                            start,
                            mix(start, firewall, ease_out(time / 0.55)),
                            2.3,
                            signal.rgb().opacity(direct_opacity),
                        );
                        let first = (at(0.235, 0.41), at(0.422, 0.68));
                        let second = (at(0.578, 0.68), at(0.765, 0.41));
                        let branch = (at(0.59, 0.79), at(0.765, 0.79));
                        for (index, (from, to)) in [first, second, branch].into_iter().enumerate() {
                            if index == 2 && !dynamic {
                                continue;
                            }
                            let reveal = ease_out(route_progress * 1.7 - 0.45 * index as f32);
                            let end = mix(from, to, reveal);
                            let rail = MUTED.rgb().opacity(0.52 * tunnel * routes_dim);
                            let shift = point(px(if index == 2 { 0. } else { 2.4 }), px(2.));
                            stroke(window, from - shift, end - shift, 1., rail);
                            stroke(window, from + shift, end + shift, 1., rail);
                            if !intro || reduced {
                                stroke(
                                    window,
                                    from,
                                    end,
                                    2.,
                                    SUCCESS.rgb().opacity(0.75 * tunnel * routes_dim),
                                );
                            } else if time >= 4. {
                                let pulse =
                                    ((time - 4.) * 0.95 - index as f32 * 0.42).rem_euclid(1.35);
                                if pulse <= 1.15 {
                                    let head = pulse.min(1.);
                                    let tail = (pulse - 0.23).clamp(0., 1.);
                                    let color = if pulse < 0.23 { ACCENT } else { SUCCESS };
                                    stroke(
                                        window,
                                        mix(from, end, tail),
                                        mix(from, end, head),
                                        2.6,
                                        color.rgb().opacity(tunnel),
                                    );
                                }
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(position(
                if remote { rack(SUCCESS) } else { device() },
                0.14,
                0.255,
                left_opacity,
            ))
            .child(position(
                firewall(),
                0.50,
                0.255,
                if all_nodes { 1. } else { 0.29 },
            ))
            .child(position(
                if dynamic { cloud() } else { rack(SUCCESS) },
                0.86,
                0.255,
                right_opacity,
            ))
            .when(dynamic, |body| {
                body.child(position(cloud(), 0.86, 0.79, right_opacity))
            })
            .child(position(
                if remote { device() } else { rack(ACCENT) },
                0.5,
                0.79 + (1. - tunnel) * 0.07,
                tunnel * host_opacity,
            ))
    }
}

fn ease_out(progress: f32) -> f32 {
    1. - (1. - progress.clamp(0., 1.)).powi(4)
}

fn mix(from: Point<Pixels>, to: Point<Pixels>, progress: f32) -> Point<Pixels> {
    from + (to - from) * progress
}

fn stroke(window: &mut Window, start: Point<Pixels>, end: Point<Pixels>, width: f32, color: Rgba) {
    if start == end {
        return;
    }
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(start);
    path.line_to(end);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn position(node: Div, x: f32, y: f32, opacity: f32) -> Div {
    div()
        .absolute()
        .left(relative(x))
        .top(relative(y))
        .ml(px(-24.))
        .mt(px(-28.))
        .w(px(48.))
        .h(px(56.))
        .flex()
        .justify_center()
        .items_center()
        .opacity(opacity)
        .child(node)
}

fn device() -> Div {
    div()
        .size(px(43.))
        .rounded(px(crate::ui::CONTROL_RADIUS))
        .bg(MUTED.rgb().opacity(0.37))
        .flex()
        .items_center()
        .justify_center()
        .child(ui::icon(IconName::Cloud, 30.).text_color(TEXT.rgb()))
        .child(
            div()
                .absolute()
                .child(ui::icon(IconName::Terminal, 12.).text_color(TEXT.rgb())),
        )
}

fn cloud() -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w(px(48.))
        .h(px(44.))
        .child(
            div()
                .absolute()
                .right_0()
                .child(ui::icon(IconName::Cloud, 36.).text_color(MUTED.rgb().opacity(0.40))),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .child(ui::icon(IconName::Cloud, 41.).text_color(MUTED.rgb().opacity(0.55))),
        )
}

fn rack(status: ui::Color) -> Div {
    div()
        .w(px(37.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.5))
        .children((0..4).map(|index| {
            div()
                .relative()
                .w_full()
                .h(px(9.))
                .rounded(px(2.))
                .bg(MUTED.rgb().opacity(0.49))
                .when(index == 0, |row| {
                    row.child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .left(px(3.))
                            .w(px(9.))
                            .h(px(2.))
                            .rounded_full()
                            .bg(status.rgb()),
                    )
                })
        }))
        .child(div().w(px(4.)).h(px(3.)).bg(MUTED.rgb().opacity(0.45)))
        .child(
            div()
                .w(px(24.))
                .h(px(3.))
                .rounded_full()
                .bg(MUTED.rgb().opacity(0.45)),
        )
}

fn firewall() -> Div {
    div()
        .relative()
        .w(px(36.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(1.5))
        .children((0..6).map(|row| {
            let widths = if row % 2 == 0 {
                [9., 14., 10.]
            } else {
                [15., 18., 0.]
            };
            div()
                .flex()
                .gap(px(1.5))
                .children(widths.into_iter().filter(|width| *width > 0.).map(|width| {
                    div()
                        .w(px(width))
                        .h(px(8.))
                        .rounded(px(2.))
                        .bg(FAILURE_COLOR.rgb())
                }))
        }))
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .rounded_full()
                        .bg(CONTROL.rgb().opacity(0.62))
                        .child(ui::icon(IconName::Flame, 22.).text_color(TEXT.rgb())),
                ),
        )
}
