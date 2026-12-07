use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Entity, Focusable as _, IntoElement, Pixels, RenderOnce, SharedString,
    StyleRefinement, Window, div, prelude::*, px,
};
use gpui_component::{
    Colorize as _, Size, StyledExt as _,
    animation::ease_out_cubic,
    input::{Input, InputState, Textarea, TextareaState},
};
use gpui_kit_assets::IconName;

use super::{
    ACCENT, BORDER, CONTROL_RADIUS, Color, FAILURE_COLOR, FIELD_HEIGHT, FIELD_ICON_GAP, MUTED,
    SURFACE, TEXT_BASE, TEXT_XS, icon,
};

const DURATION: Duration = Duration::from_millis(130);
const LABEL_PADDING: f32 = 3.;
const PREFIX_SIZE: f32 = 14.;

enum Editor {
    Input(Entity<InputState>),
    Textarea(Entity<TextareaState>),
}

#[derive(IntoElement)]
pub struct FloatingField {
    editor: Editor,
    label: SharedString,
    aria_label: Option<SharedString>,
    height: Pixels,
    disabled: bool,
    readonly: bool,
    mask_toggle: bool,
    prefix: Option<IconName>,
    action: Option<AnyElement>,
    always_raised: bool,
    invalid: bool,
    background: Color,
    style: StyleRefinement,
}

impl FloatingField {
    pub fn input(state: &Entity<InputState>, label: impl Into<SharedString>) -> Self {
        Self::new(Editor::Input(state.clone()), label, px(FIELD_HEIGHT))
    }

    pub fn textarea(
        state: &Entity<TextareaState>,
        label: impl Into<SharedString>,
        height: Pixels,
    ) -> Self {
        Self::new(Editor::Textarea(state.clone()), label, height)
    }

    fn new(editor: Editor, label: impl Into<SharedString>, height: Pixels) -> Self {
        Self {
            editor,
            label: label.into(),
            aria_label: None,
            height,
            disabled: false,
            readonly: false,
            mask_toggle: false,
            prefix: None,
            action: None,
            always_raised: false,
            invalid: false,
            background: SURFACE,
            style: StyleRefinement::default(),
        }
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn readonly(mut self) -> Self {
        self.readonly = true;
        self
    }

    pub fn mask_toggle(mut self) -> Self {
        self.mask_toggle = true;
        self
    }

    pub fn prefix(mut self, icon: IconName) -> Self {
        self.prefix = Some(icon);
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub fn always_raised(mut self) -> Self {
        self.always_raised = true;
        self
    }

    pub fn invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }

    pub fn background(mut self, color: Color) -> Self {
        self.background = color;
        self
    }
}

impl Styled for FloatingField {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for FloatingField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (id, focus, empty) = match &self.editor {
            Editor::Input(state) => (
                state.entity_id(),
                state.focus_handle(cx),
                state.read(cx).text().len() == 0,
            ),
            Editor::Textarea(state) => (
                state.entity_id(),
                state.focus_handle(cx),
                state.read(cx).text().len() == 0,
            ),
        };
        let focused = !self.disabled && focus.is_focused(window);
        let raised = focused || !empty || self.always_raised;
        let target = [f32::from(raised), f32::from(focused)];
        let motion = window.use_keyed_state(("floating-field", id), cx, |_, _| {
            Cell::new(Motion::new(target))
        });
        let now = Instant::now();
        let [raised, focused] = if cx.reduce_motion() {
            motion.read(cx).set(Motion::new(target));
            target
        } else {
            let state = motion.read(cx);
            let mut transition = state.get();
            let value = transition.advance(target, now);
            if transition.started.is_some() {
                window.request_animation_frame();
            }
            state.set(transition);
            value
        };

        let accessible = self.aria_label.unwrap_or_else(|| self.label.clone());
        let multiline = matches!(self.editor, Editor::Textarea(_));
        let line_height = 16.;
        let inset = Size::default().input_px().as_f32() - LABEL_PADDING;
        let resting_top = if multiline {
            Size::default().input_py().as_f32() + 1.
        } else {
            (f32::from(self.height) - line_height) / 2. - 1.
        };
        let label_top = resting_top + (-line_height / 2. - resting_top) * raised;
        let prefix_width = if self.prefix.is_some() {
            PREFIX_SIZE + FIELD_ICON_GAP
        } else {
            0.
        };
        let label_left = inset + prefix_width * (1. - raised);
        let reserve = if self.action.is_some() {
            34.
        } else if self.mask_toggle {
            28.
        } else {
            0.
        };
        let border: gpui::Hsla = (if self.invalid { FAILURE_COLOR } else { BORDER })
            .rgb()
            .into();
        let muted: gpui::Hsla = (if self.invalid { FAILURE_COLOR } else { MUTED })
            .rgb()
            .into();
        let accent: gpui::Hsla = (if self.invalid { FAILURE_COLOR } else { ACCENT })
            .rgb()
            .into();

        let editor = match self.editor {
            Editor::Input(state) => Input::new(&state)
                .aria_label(accessible)
                .appearance(false)
                .disabled(self.disabled)
                .readonly(self.readonly)
                .when(self.mask_toggle, Input::mask_toggle)
                .when_some(self.prefix, |input, prefix| {
                    input.prefix(icon(prefix, PREFIX_SIZE).text_color(muted))
                })
                .h_full()
                .text_size(px(TEXT_BASE))
                .into_any_element(),
            Editor::Textarea(state) => Textarea::new(&state)
                .aria_label(accessible)
                .appearance(false)
                .disabled(self.disabled)
                .readonly(self.readonly)
                .h_full()
                .text_size(px(TEXT_BASE))
                .pr(px(reserve))
                .into_any_element(),
        };

        div()
            .relative()
            .h(self.height)
            .p(px(1.))
            .refine_style(&self.style)
            .child(
                // Paint the border behind the label so its background makes a notch.
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(CONTROL_RADIUS))
                    .border_1()
                    .border_color(accent.mix_oklab(border, focused))
                    .bg(self.background.rgb()),
            )
            .child(
                div()
                    .absolute()
                    .flex()
                    .top(px(label_top))
                    .left(px(label_left))
                    .right(px(reserve + 4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .px(px(LABEL_PADDING))
                            .line_height(px(line_height))
                            .text_size(px(TEXT_BASE + (TEXT_XS - TEXT_BASE) * raised))
                            .text_color(accent.mix_oklab(muted, focused))
                            .bg(self.background.rgb())
                            .child(self.label),
                    ),
            )
            .child(editor)
            .children(
                self.action
                    .map(|action| div().absolute().top_1().right_1().child(action)),
            )
    }
}

#[derive(Clone, Copy)]
struct Motion {
    from: [f32; 2],
    target: [f32; 2],
    started: Option<Instant>,
}

impl Motion {
    fn new(target: [f32; 2]) -> Self {
        Self {
            from: target,
            target,
            started: None,
        }
    }

    fn advance(&mut self, target: [f32; 2], now: Instant) -> [f32; 2] {
        let value = match self.started {
            Some(started) if now.duration_since(started) < DURATION => {
                let progress = ease_out_cubic(
                    now.duration_since(started).as_secs_f32() / DURATION.as_secs_f32(),
                );
                std::array::from_fn(|i| self.from[i] + (self.target[i] - self.from[i]) * progress)
            }
            _ => {
                self.started = None;
                self.target
            }
        };
        if self.target != target {
            self.from = value;
            self.target = target;
            self.started = Some(now);
        }
        value
    }
}
