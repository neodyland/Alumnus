use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, Bounds, Div, PathBuilder, Pixels, Point, Role, ScrollHandle,
    SharedString, Window, canvas, div, point, prelude::*, px,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    menu::ContextMenuExt as _,
};
use gpui_kit_assets::IconName;

use super::{Hosts, SERIAL_ICON, Tab, TabPane, Uuid};
use crate::{
    sessions::SessionTabStatus,
    tr,
    ui::{self, CONTROL, FAILURE_COLOR, MUTED, SELECTED, SUCCESS},
};

pub(in crate::hosts) const TAB_GAP: Pixels = px(4.);
const COMPACT_WIDTH: Pixels = px(140.);
const ACTIVE_WIDTH: Pixels = px(240.);
const WIDTH_TRANSITION: Duration = Duration::from_millis(220);

#[derive(Default)]
pub(in crate::hosts) struct TabStrip {
    pub(super) scroll: ScrollHandle,
    available: Rc<Cell<Option<Pixels>>>,
    last_layout: Option<(Option<Uuid>, usize, Option<Pixels>, bool)>,
    overflow: bool,
}

impl TabStrip {
    pub(in crate::hosts) fn measure(&self, row: Div) -> Div {
        let available = self.available.clone();
        row.on_children_prepainted(move |children, window, _| {
            if let [strip, controls, drag] = children.as_slice() {
                // Include the overflow button's space so adding it cannot change the threshold.
                let width = Some(
                    strip.size.width + drag.size.width + controls.size.width
                        - px(ui::BUTTON_HEIGHT),
                );
                if available.replace(width) != width {
                    window.request_animation_frame();
                }
            }
        })
    }

    pub(in crate::hosts) fn update(
        &mut self,
        tabs: &mut [Tab],
        active: Option<Uuid>,
        window: &Window,
        reduce_motion: bool,
    ) {
        let available = self.available.get();
        let gaps = TAB_GAP * tabs.len().saturating_sub(1) as f32;
        let natural_width = tabs.iter().map(Tab::normal_width).sum::<Pixels>() + gaps;
        let compact = tabs.len() > 1 && available.is_some_and(|width| natural_width > width);
        let now = Instant::now();
        let mut moving = false;
        let mut target_width = gaps;
        for tab in tabs.iter_mut() {
            let target = if !compact {
                tab.normal_width()
            } else if Some(tab.id) == active {
                ACTIVE_WIDTH
            } else {
                COMPACT_WIDTH
            };
            target_width += target;
            moving |= tab.width.update(target, now, reduce_motion);
        }
        self.overflow = available.is_some_and(|width| target_width > width);
        let layout = (active, tabs.len(), available, moving);
        if (self.last_layout != Some(layout) || moving)
            && let Some(index) = tabs.iter().position(|tab| Some(tab.id) == active)
        {
            self.scroll.scroll_to_item(index);
        }
        self.last_layout = Some(layout);
        if moving {
            window.request_animation_frame();
        }
    }

    pub(in crate::hosts) fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub(in crate::hosts) fn is_overflowing(&self) -> bool {
        self.overflow
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct TabWidth {
    current: Pixels,
    target: Option<Pixels>,
    transition: Option<(Instant, Pixels)>,
}

impl TabWidth {
    fn update(&mut self, target: Pixels, now: Instant, reduce_motion: bool) -> bool {
        let current = self.width_at(now);
        if reduce_motion || self.target.is_none() {
            self.transition = None;
        } else if self.target != Some(target) {
            self.transition = (current != target).then_some((now, current));
        }
        self.target = Some(target);
        self.current = self.width_at(now);
        if self.current == target {
            self.transition = None;
        }
        self.transition.is_some()
    }

    fn width_at(self, now: Instant) -> Pixels {
        let target = self.target.unwrap_or_default();
        let Some((start, from)) = self.transition else {
            return target;
        };
        let fraction = now.duration_since(start).as_secs_f32() / WIDTH_TRANSITION.as_secs_f32();
        if fraction >= 1. {
            return target;
        }
        let eased = 1. - (1. - fraction).powi(4);
        from + (target - from) * eased
    }
}

impl Tab {
    fn normal_width(&self) -> Pixels {
        match &self.pane {
            TabPane::Protocol(_) | TabPane::Launcher(_) => ACTIVE_WIDTH,
            TabPane::Local { .. } | TabPane::Session { .. } | TabPane::SerialSetup { .. } => {
                px(196.)
            }
        }
    }
}

impl Hosts {
    pub(in crate::hosts) fn strip_tab(&self, tab: &Tab, cx: &Context<Self>) -> impl IntoElement {
        let id = tab.id;
        let label = tab.label(cx);
        let shared = self.agent_shared(id);
        let selected = self.shell.active_tab == Some(id);
        let local = matches!(&tab.pane, TabPane::Local { terminal, .. } if terminal.read(cx).telnet.is_none());
        let serial = tab.is_serial(cx);
        let status = match &tab.pane {
            TabPane::Protocol(_) => Some(SessionTabStatus::AwaitingInput),
            TabPane::Launcher(_) => None,
            TabPane::Session { session, .. } => Some(session.read(cx).tab_status()),
            TabPane::Local { terminal, .. } => Some(terminal.read(cx).tab_status()),
            TabPane::SerialSetup { setup, .. } => Some(setup.read(cx).tab_status()),
        };
        let pending = selected
            && matches!(
                status,
                Some(SessionTabStatus::Connecting | SessionTabStatus::AwaitingInput)
            );
        let status_text = match status {
            Some(SessionTabStatus::Connecting) if serial => Some(self.text(tr!("serial_opening"))),
            Some(SessionTabStatus::Connecting) if local => {
                Some(self.text(tr!("local_terminal_starting")))
            }
            Some(SessionTabStatus::Connecting) => Some(self.text(tr!("connecting"))),
            Some(SessionTabStatus::Failed) if serial => Some(self.text(tr!("serial_unavailable"))),
            Some(SessionTabStatus::Failed) if local => {
                Some(self.text(tr!("local_terminal_unavailable")))
            }
            Some(SessionTabStatus::Failed) => Some(self.text(tr!("connection_failed"))),
            _ => None,
        };
        let close = self.text(tr!("close_tab"));
        let close_button = status.map_or_else(
            || {
                ui::icon_button(
                    SharedString::from(format!("close-session-{id}")),
                    IconName::X,
                    close.clone(),
                )
            },
            |status| {
                Button::new(SharedString::from(format!("close-session-{id}")))
                    .size(px(30.))
                    .p_0()
                    .accessibility_label(close.clone())
                    .tooltip(close.clone())
                    .child(session_icon(
                        if shared {
                            IconName::Bot
                        } else if serial {
                            SERIAL_ICON
                        } else if local {
                            IconName::SquareTerminal
                        } else {
                            IconName::Server
                        },
                        status,
                        cx.reduce_motion(),
                    ))
            },
        );
        let owner = cx.weak_entity();
        let frame = div()
            .id(SharedString::from(format!("strip-tab-{id}")))
            .role(Role::Group)
            .when_some(status_text, |tab, status| tab.aria_description(status))
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(crate::ui::BUTTON_HEIGHT))
            .w(tab.width.current)
            .when(cfg!(target_os = "windows"), |frame| {
                // The scroll container shields the caption so wheel events reach the strip.
                frame.relative().child(
                    div()
                        .absolute()
                        .left_full()
                        .top_0()
                        .w(TAB_GAP)
                        .h_full()
                        .window_control_area(gpui::WindowControlArea::Drag),
                )
            })
            .rounded(px(crate::ui::CONTROL_RADIUS))
            .when(shared, |tab| tab.border_1().border_color(ui::ACCENT.rgb()))
            .bg((if pending {
                crate::ui::SUCCESS_SURFACE
            } else if selected {
                SELECTED
            } else {
                CONTROL
            })
            .rgb())
            .child(div().group("tab-close").child(
                close_button.ghost().on_click(
                    cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)),
                ),
            ))
            .when(shared, |tab| {
                tab.child(
                    div()
                        .id(SharedString::from(format!("ai-tab-{id}")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.switch_tab(Some(id), window, cx)
                        }))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .px_1()
                        .bg(ui::ACCENT.rgb())
                        .text_color(ui::ACCENT_TEXT.rgb())
                        .text_size(px(ui::TEXT_XS))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("AI"),
                )
            });
        if let Some(editor) = self.tab_name_input(tab, cx) {
            return frame.child(editor).into_any_element();
        }
        frame
            .child(
                Button::new(SharedString::from(format!("session-{id}")))
                    .ghost()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl_1()
                    .pr_2()
                    .accessibility_label(if shared {
                        format!("AI · {label}")
                    } else {
                        label.clone()
                    })
                    .tooltip(if tab.title.custom.is_some() {
                        format!("{label} · {}", tab.default_label(cx))
                    } else {
                        label.clone()
                    })
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .when(pending, |label| label.text_color(SUCCESS.rgb()))
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_tab(Some(id), window, cx)
                    })),
            )
            .context_menu(move |menu, _, cx| Self::tab_menu(&owner, id, menu, cx))
            .into_any_element()
    }
}

fn session_icon(glyph: IconName, status: SessionTabStatus, reduce_motion: bool) -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(20.))
        .text_color(MUTED.rgb())
        .child(
            div()
                .flex()
                .group_hover("tab-close", |icon| icon.invisible())
                .child(ui::icon(glyph, 14.)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .invisible()
                .group_hover("tab-close", |icon| icon.visible())
                .child(ui::icon(IconName::X, 15.)),
        )
        .when(status == SessionTabStatus::Failed, |icon| {
            icon.child(
                div()
                    .absolute()
                    .right(px(-1.))
                    .top(px(-1.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(FAILURE_COLOR.rgb()),
            )
        })
        .when(
            status == SessionTabStatus::Connecting && reduce_motion,
            |icon| icon.border_1().rounded(px(4.)).border_color(SUCCESS.rgb()),
        )
        .when(
            status == SessionTabStatus::Connecting && !reduce_motion,
            |icon| {
                icon.child(div().absolute().inset_0().with_animation(
                    "tab-connection-border",
                    Animation::new(Duration::from_millis(1050)).repeat_synced(),
                    |frame, phase| frame.child(square_segment(phase)),
                ))
            },
        )
}

fn square_segment(phase: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let start = phase * 4.;
            let end = start + 1.15;
            let mut path = PathBuilder::stroke(px(1.5));
            path.move_to(square_point(bounds, start));
            for corner in (start.floor() as u32 + 1)..=(end.floor() as u32) {
                path.line_to(square_point(bounds, corner as f32));
            }
            path.line_to(square_point(bounds, end));
            if let Ok(path) = path.build() {
                window.paint_path(path, SUCCESS.rgb());
            }
        },
    )
    .size_full()
}

fn square_point(bounds: Bounds<Pixels>, distance: f32) -> Point<Pixels> {
    let left = bounds.left() + px(1.);
    let top = bounds.top() + px(1.);
    let side = bounds.size.width - px(2.);
    let step = side * distance.fract();
    match distance.floor() as u32 % 4 {
        0 => point(left + step, top),
        1 => point(left + side, top + step),
        2 => point(left + side - step, top + side),
        _ => point(left, top + side - step),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_tabs_again_uses_the_current_width_and_reduced_motion_snaps() {
        let start = Instant::now();
        let mut width = TabWidth::default();
        assert!(!width.update(COMPACT_WIDTH, start, false));
        assert!(width.update(ACTIVE_WIDTH, start, false));

        let middle = start + WIDTH_TRANSITION / 4;
        let expanded = width.width_at(middle);
        assert!(expanded > COMPACT_WIDTH && expanded < ACTIVE_WIDTH);
        assert!(width.update(COMPACT_WIDTH, middle, false));
        assert_eq!(width.current, expanded);
        assert!(!width.update(COMPACT_WIDTH, middle + WIDTH_TRANSITION, false));
        assert_eq!(width.current, COMPACT_WIDTH);

        assert!(!width.update(ACTIVE_WIDTH, middle + WIDTH_TRANSITION, true));
        assert_eq!(width.current, ACTIVE_WIDTH);
    }
}
