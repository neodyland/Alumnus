use std::{cell::Cell, rc::Rc};

use gpui::{
    Background, Bounds, Div, Hsla, Pixels, Point, Rgba, canvas, div, hsla, linear_color_stop,
    linear_gradient, prelude::*, px, relative, rgb,
};

use super::SWATCH_RADIUS;

pub(super) const BASIC_COLORS: [[u32; 8]; 2] = [
    [
        0xf85d60, 0xff8a3d, 0xffc400, 0x81cf48, 0x31c4b5, 0x2196ec, 0x9083f5, 0xd24a93,
    ],
    [
        0x17191c, 0x363b46, 0x626b7b, 0xa1aab8, 0xdbdfe7, 0xf6f9ff, 0x98604f, 0xd8a077,
    ],
];
const HUES: [u32; 7] = [
    0xff0000, 0xffff00, 0x00ff00, 0x00ffff, 0x0000ff, 0xff00ff, 0xff0000,
];

#[derive(Clone, Copy)]
pub(super) struct Hsv {
    pub(super) hue: f32,
    pub(super) saturation: f32,
    pub(super) brightness: f32,
}

impl Hsv {
    pub(super) fn from_rgb(color: u32) -> Self {
        let hsl: Hsla = rgb(color).into();
        let brightness = hsl.l + hsl.s * hsl.l.min(1. - hsl.l);
        let saturation = if brightness > 0. {
            2. * (1. - hsl.l / brightness)
        } else {
            0.
        };
        Self {
            hue: hsl.h,
            saturation: saturation.clamp(0., 1.),
            brightness: brightness.clamp(0., 1.),
        }
    }

    pub(super) fn rgb(self) -> u32 {
        let lightness = self.brightness * (1. - self.saturation / 2.);
        let limit = lightness.min(1. - lightness);
        let saturation = if limit > 0. {
            (self.brightness - lightness) / limit
        } else {
            0.
        };
        let rgba: Rgba = hsla(
            self.hue.rem_euclid(1.),
            saturation.clamp(0., 1.),
            lightness,
            1.,
        )
        .into();
        let byte = |channel: f32| (channel.clamp(0., 1.) * 255.).round() as u32;
        (byte(rgba.r) << 16) | (byte(rgba.g) << 8) | byte(rgba.b)
    }

    pub(super) fn full_brightness(self) -> u32 {
        Self {
            brightness: 1.,
            ..self
        }
        .rgb()
    }
}

pub(super) fn palette_swatch() -> Div {
    let radius = px(SWATCH_RADIUS - 1.);
    // Paint the end caps at their full radius so the gradient meets the rounded border.
    let cap = || div().w(radius * 2.).h_full().flex_shrink_0();
    div()
        .flex()
        .size_full()
        .child(
            cap()
                .rounded_l(radius)
                .bg(horizontal_gradient(0xf098a2, 0xf5d28e)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .bg(horizontal_gradient(0xf5d28e, 0x9bd8c6)),
        )
        .child(
            cap()
                .rounded_r(radius)
                .bg(horizontal_gradient(0x9bd8c6, 0xb19ce8)),
        )
}

fn horizontal_gradient(from: u32, to: u32) -> Background {
    linear_gradient(
        90.,
        linear_color_stop(rgb(from), 0.),
        linear_color_stop(rgb(to), 1.),
    )
}

fn spectrum() -> Div {
    div()
        .flex()
        .size_full()
        .children(HUES.windows(2).map(|pair| {
            div()
                .flex_1()
                .h_full()
                .bg(horizontal_gradient(pair[0], pair[1]))
        }))
}

pub(super) fn color_plane(hsv: Hsv, bounds: Rc<Cell<Option<Bounds<Pixels>>>>) -> Div {
    let white = hsla(0., 0., 1., 1.);
    div()
        .relative()
        .h(px(126.))
        .w_full()
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(5.))
                .overflow_hidden()
                .child(spectrum())
                .child(div().absolute().inset_0().bg(linear_gradient(
                    180.,
                    linear_color_stop(white.opacity(0.), 0.),
                    linear_color_stop(white, 1.),
                ))),
        )
        .child(
            canvas(
                move |measured, _, _| bounds.set(Some(measured)),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .absolute()
                .left(relative(hsv.hue))
                .top(relative(1. - hsv.saturation))
                .ml(px(-6.))
                .mt(px(-6.))
                .size(px(12.))
                .rounded_full()
                .border_1()
                .border_color(rgb(0x202328))
                .bg(rgb(hsv.full_brightness()))
                .child(
                    div()
                        .size_full()
                        .rounded_full()
                        .border_1()
                        .border_color(white),
                ),
        )
}

pub(super) fn plane_coordinates(bounds: Bounds<Pixels>, point: Point<Pixels>) -> (f32, f32) {
    let relative = point - bounds.origin;
    let fraction = |coordinate, length| (f32::from(coordinate) / f32::from(length)).clamp(0., 1.);
    (
        fraction(relative.x, bounds.size.width),
        1. - fraction(relative.y, bounds.size.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_preserves_hex_values_including_grays_and_near_black_colors() {
        for color in [0x000000, 0x010004, 0x1f1f1f, 0x7db1c4, 0xa80037, 0xffffff] {
            assert_eq!(Hsv::from_rgb(color).rgb(), color);
        }
    }

    #[test]
    fn hue_strip_ends_are_the_same_red_and_brightness_preserves_hue() {
        let mut hsv = Hsv {
            hue: 1.,
            saturation: 1.,
            brightness: 1.,
        };
        assert_eq!(hsv.rgb(), 0xff0000);
        hsv.brightness = 0.5;
        assert_eq!(hsv.rgb(), 0x800000);
    }
}
