use std::cell::Cell;

use gpui::{
    Bounds, FocusHandle, Focusable as _, KeyDownEvent, MouseButton, MouseMoveEvent, Pixels, Point,
    rgb,
};
use gpui_component::{
    input::{InputEvent, InputState},
    popover::Popover,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
};

use super::*;
use palette::{BASIC_COLORS, Hsv, color_plane, palette_swatch, plane_coordinates};

mod palette;

const SWATCH_RADIUS: f32 = 6.;

impl Appearance {
    pub(super) fn color_picker(
        &self,
        id: (&'static str, usize),
        (label, color): (String, u32),
        presets: Vec<(String, u32)>,
        disabled: bool,
        commit: impl Fn(&mut Self, u32, &mut Window, &mut Context<Self>) -> bool + Clone + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        let trigger = color_swatch("color-swatch", color, 50.)
            .accessibility_label(label.clone())
            .tooltip(hex_color(color))
            .disabled(disabled);
        if disabled {
            return div().id(id).child(trigger.opacity(0.55)).into_any_element();
        }

        let owner = cx.weak_entity();
        let messages = self.messages.clone();
        Popover::new(id)
            .anchor(Anchor::TopRight)
            .offset(px(6.))
            .trigger(trigger)
            .content(move |_, window, cx| {
                let owner = owner.clone();
                let commit = commit.clone();
                let popover = cx.weak_entity();
                window.use_state(cx, |window, cx| {
                    ColorEditor::new(
                        (label.clone(), color),
                        presets.clone(),
                        messages.clone(),
                        move |value, window, cx| {
                            let saved = owner.update(cx, |this, cx| {
                                !this.pending && commit(this, value, window, cx)
                            });
                            if matches!(saved, Ok(true)) {
                                let _ =
                                    popover.update(cx, |popover, cx| popover.dismiss(window, cx));
                            }
                        },
                        window,
                        cx,
                    )
                })
            })
            .into_any_element()
    }
}

type ApplyColor = Box<dyn Fn(u32, &mut Window, &mut App)>;

struct ColorEditor {
    label: String,
    messages: Rc<NativeI18n>,
    presets: Vec<(String, u32)>,
    input: Entity<InputState>,
    apply: ApplyColor,
    palette_open: bool,
    hsv: Hsv,
    brightness: Entity<SliderState>,
    plane_focus: FocusHandle,
    plane_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging: bool,
}

impl ColorEditor {
    fn new(
        (label, color): (String, u32),
        presets: Vec<(String, u32)>,
        messages: Rc<NativeI18n>,
        apply: impl Fn(u32, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hsv = Hsv::from_rgb(color);
        let input = cx.new(|cx| InputState::new(window, cx).default_value(hex_color(color)));
        let brightness = cx.new(|_| {
            SliderState::new()
                .max(255.)
                .default_value(hsv.brightness * 255.)
        });
        cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(color) = this.hex_value(cx)
                    && color != this.hsv.rgb()
                {
                    this.hsv = Hsv::from_rgb(color);
                    this.update_brightness(window, cx);
                }
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&brightness, window, |this, _, event, window, cx| {
            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                this.hsv.brightness = *value / 255.;
                this.write_hex(window, cx);
            }
        })
        .detach();
        Self {
            label,
            messages,
            presets,
            input,
            apply: Box::new(apply),
            palette_open: false,
            hsv,
            brightness,
            plane_focus: cx.focus_handle(),
            plane_bounds: Rc::default(),
            dragging: false,
        }
    }

    fn hex_value(&self, cx: &App) -> Option<u32> {
        parse_hex_color(self.input.read(cx).value().as_ref())
    }

    fn update_brightness(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.brightness.update(cx, |slider, cx| {
            slider.set_value(self.hsv.brightness * 255., window, cx);
        });
    }

    fn write_hex(&self, window: &mut Window, cx: &mut Context<Self>) {
        let value = hex_color(self.hsv.rgb());
        if self.input.read(cx).value().as_ref() != value {
            self.input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        cx.notify();
    }

    fn choose_at(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bounds) = self.plane_bounds.get() {
            let (hue, saturation) = plane_coordinates(bounds, position);
            self.choose_hue(hue, saturation, window, cx);
        }
    }

    fn choose_hue(
        &mut self,
        hue: f32,
        saturation: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hsv.hue = hue;
        self.hsv.saturation = saturation;
        if self.hsv.brightness == 0. {
            self.hsv.brightness = 1.;
            self.update_brightness(window, cx);
        }
        self.write_hex(window, cx);
    }

    fn palette(&self, cx: &Context<Self>) -> Div {
        let brightness = self.messages.format(&tr!("palette_brightness"));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                color_plane(self.hsv, self.plane_bounds.clone())
                    .id("color-plane")
                    .track_focus(&self.plane_focus)
                    .tab_index(0)
                    .role(gpui::Role::Group)
                    .aria_label(self.messages.format(&tr!("palette_hue_saturation")))
                    .focus_visible(|plane| plane.border_1().border_color(ui::ACCENT.rgb()))
                    .cursor(gpui::CursorStyle::Crosshair)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                            this.plane_focus.focus(window, cx);
                            this.dragging = true;
                            this.choose_at(event.position, window, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        if this.dragging && event.pressed_button == Some(MouseButton::Left) {
                            this.choose_at(event.position, window, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.dragging = false),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.dragging = false),
                    )
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let (hue, saturation) = match event.keystroke.key.as_str() {
                            "left" => (-0.01, 0.),
                            "right" => (0.01, 0.),
                            "up" => (0., 0.01),
                            "down" => (0., -0.01),
                            _ => return,
                        };
                        this.choose_hue(
                            (this.hsv.hue + hue).clamp(0., 1.),
                            (this.hsv.saturation + saturation).clamp(0., 1.),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(ui::TEXT_SM))
                            .text_color(MUTED.rgb())
                            .child(brightness.clone()),
                    )
                    .child(
                        Slider::new(&self.brightness)
                            .accessibility_label(brightness)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(swatch(self.hsv.rgb()).size(px(22.)).flex_shrink_0()),
            )
            .children(BASIC_COLORS.into_iter().enumerate().map(|(row, colors)| {
                div()
                    .flex()
                    .justify_between()
                    .gap_1()
                    .children(colors.into_iter().enumerate().map(|(column, color)| {
                        let hex = hex_color(color);
                        color_swatch(("palette-color", row * colors.len() + column), color, 23.)
                            .accessibility_label(
                                self.messages
                                    .format(&tr!("palette_select_color", hex = hex.as_str())),
                            )
                            .tooltip(hex)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.hsv = Hsv::from_rgb(color);
                                this.update_brightness(window, cx);
                                this.write_hex(window, cx);
                            }))
                    }))
            }))
    }
}

impl Render for ColorEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let value = self.hex_value(cx);
        let input_focus = self.input.focus_handle(cx);
        let palette_label = self.messages.format(&tr!("open_color_palette"));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w(px(238.))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter"
                    && input_focus.is_focused(window)
                    && let Some(value) = value
                {
                    (this.apply)(value, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.label.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .children(
                        self.presets
                            .iter()
                            .enumerate()
                            .map(|(index, (label, value))| {
                                let value = *value;
                                color_swatch(("color-preset", index), value, 27.)
                                    .accessibility_label(label.clone())
                                    .tooltip(format!("{label} · {}", hex_color(value)))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        (this.apply)(value, window, cx)
                                    }))
                            }),
                    )
                    .child(
                        swatch_button("color-palette", 27.)
                            .accessibility_label(palette_label.clone())
                            .tooltip(palette_label)
                            .aria_expanded(self.palette_open)
                            .child(
                                swatch_frame()
                                    .size_full()
                                    .border_color(if self.palette_open {
                                        ui::ACCENT.rgb()
                                    } else {
                                        ui::BORDER.rgb()
                                    })
                                    .child(palette_swatch()),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.palette_open = !this.palette_open;
                                this.dragging = false;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.palette_open, |editor| editor.child(self.palette(cx)))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .child(div().min_w_0().flex_1().child(ui::field(
                        self.messages.format(&tr!("keyword_hex_color")),
                        &self.input,
                    )))
                    .child(
                        Button::new("apply-color")
                            .primary()
                            .h(px(ui::FIELD_HEIGHT))
                            .label(self.messages.format(&tr!("apply_keyword_color")))
                            .disabled(value.is_none())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(value) = value {
                                    (this.apply)(value, window, cx);
                                }
                            })),
                    ),
            )
    }
}

fn color_swatch(id: impl Into<gpui::ElementId>, color: u32, width: f32) -> Button {
    swatch_button(id, width).child(swatch(color).size_full())
}

fn swatch_button(id: impl Into<gpui::ElementId>, width: f32) -> Button {
    Button::new(id).ghost().p_0().w(px(width)).h(px(25.))
}

fn swatch(color: u32) -> Div {
    swatch_frame().bg(rgb(color))
}

fn swatch_frame() -> Div {
    div()
        .rounded(px(SWATCH_RADIUS))
        .border_1()
        .border_color(ui::BORDER.rgb())
}

fn hex_color(color: u32) -> String {
    format!("#{color:06X}")
}

fn parse_hex_color(value: &str) -> Option<u32> {
    let value = value.trim();
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}
