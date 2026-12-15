use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use alumnus_client_core::store::TerminalPreferences;
use alumnus_sync_protocol::TerminalTheme;
use gpui::{Div, ElementId, FontWeight, ScrollHandle, Stateful, Window, div, prelude::*, px, rgb};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use crate::{
    appearance::Appearance,
    tr,
    ui::{self, ACCENT, DIVIDER, MUTED, SURFACE, TEXT},
};

#[derive(Clone, Copy)]
pub struct TerminalAppearance {
    pub theme: TerminalTheme,
    pub font_size: u8,
}

impl TerminalAppearance {
    pub fn row_height(self) -> f32 {
        (f32::from(self.font_size) * 1.38).round()
    }

    pub fn colors(self) -> TerminalColors {
        colors(self.theme)
    }
}

pub struct TerminalColors {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
    pub selection: u32,
    pub ansi: [u32; 16],
}

const DARK: [u32; 16] = [
    0x282834, 0xf07489, 0x4ce1af, 0xe7c87d, 0x83aefc, 0xc696e8, 0x74cec8, 0xd0cfdf, 0x89889b,
    0xff9ab1, 0x7df5c9, 0xffe49e, 0xa6c9ff, 0xe0b5f7, 0x96efe9, 0xf4f3fc,
];
const LIGHT: [u32; 16] = [
    0x2d3240, 0x99253c, 0x156244, 0x735000, 0x244f9d, 0x733888, 0x266469, 0x464d5d, 0x5e6474,
    0xab2945, 0x1b684e, 0x805700, 0x305eab, 0x7f4592, 0x2f6e71, 0x282f3e,
];

pub(crate) const THEMES: [TerminalTheme; 8] = [
    TerminalTheme::Dark,
    TerminalTheme::Light,
    TerminalTheme::Graphite,
    TerminalTheme::Midnight,
    TerminalTheme::Forest,
    TerminalTheme::Hacker,
    TerminalTheme::Kankitsu,
    TerminalTheme::Shimokitazawa,
];

fn colors(theme: TerminalTheme) -> TerminalColors {
    let (background, foreground, cursor, selection, green) = match theme {
        TerminalTheme::Dark => (0x21202e, 0xf4f3fc, 0xf4f3fc, 0x474760, 0x4ce1af),
        TerminalTheme::Light => (0xe8ecf2, 0x303747, 0x303747, 0xb4c9eb, 0x156244),
        TerminalTheme::Graphite => (0x17191c, 0xebe8e1, 0xebbe83, 0x424146, 0xebbe83),
        TerminalTheme::Midnight => (0x0e1c33, 0xe3edfb, 0x81bdff, 0x25456b, 0x81bdff),
        TerminalTheme::Forest => (0x19231f, 0xe2ede5, 0x9fdbc2, 0x386454, 0x91c69a),
        TerminalTheme::Hacker => (0x000000, 0x00ff41, 0x00ff41, 0x0f5323, 0x00ff41),
        TerminalTheme::Kankitsu => (0x2d1800, 0xff7700, 0xffa347, 0x6c3500, 0xffb000),
        TerminalTheme::Shimokitazawa => (0x3e343f, 0xc9bfb6, 0xa1736b, 0x664d51, 0x979f9b),
    };
    let mut ansi = if theme == TerminalTheme::Light {
        LIGHT
    } else {
        DARK
    };
    ansi[2] = green;
    TerminalColors {
        background,
        foreground,
        cursor,
        selection,
        ansi,
    }
}

pub(super) fn color(
    color: Color,
    palette: &alacritty_terminal::term::color::Colors,
    bold: bool,
    colors: &TerminalColors,
) -> u32 {
    let index = match color {
        Color::Spec(rgb) => return packed_color(rgb),
        Color::Indexed(index) => index as usize,
        Color::Named(color) if bold && (color as usize) < 8 => color as usize + 8,
        Color::Named(color) => color as usize,
    };
    palette[index].map_or_else(|| index_color(index, colors), packed_color)
}

fn packed_color(rgb: Rgb) -> u32 {
    u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b])
}

pub(super) fn rgb_channels(color: u32) -> Rgb {
    let [_, r, g, b] = color.to_be_bytes();
    Rgb { r, g, b }
}

pub(super) fn index_color(index: usize, colors: &TerminalColors) -> u32 {
    match index {
        0..=15 => colors.ansi[index],
        16..=231 => {
            let cube = index - 16;
            let level = |n| if n == 0 { 0 } else { 55 + n * 40 };
            packed_color(Rgb {
                r: level((cube / 36) as u8),
                g: level(((cube / 6) % 6) as u8),
                b: level((cube % 6) as u8),
            })
        }
        232..=255 => {
            let gray = 8 + (index as u8 - 232) * 10;
            packed_color(Rgb {
                r: gray,
                g: gray,
                b: gray,
            })
        }
        index if index == NamedColor::Background as usize => colors.background,
        index if index == NamedColor::Cursor as usize => colors.cursor,
        _ => colors.foreground,
    }
}

pub(crate) fn theme_label(theme: TerminalTheme, messages: &NativeI18n) -> String {
    match theme {
        TerminalTheme::Dark => messages.format(&tr!("theme_dark")),
        TerminalTheme::Light => messages.format(&tr!("theme_light")),
        TerminalTheme::Graphite => messages.format(&tr!("theme_graphite")),
        TerminalTheme::Midnight => messages.format(&tr!("theme_midnight")),
        TerminalTheme::Forest => messages.format(&tr!("theme_forest")),
        TerminalTheme::Hacker => messages.format(&tr!("theme_hacker")),
        TerminalTheme::Kankitsu => messages.format(&tr!("theme_kankitsu")),
        TerminalTheme::Shimokitazawa => messages.format(&tr!("theme_shimokitazawa")),
    }
}

pub(crate) fn theme_preview(theme: TerminalTheme, selected: bool) -> Div {
    let colors = colors(theme);
    div()
        .w(px(72.))
        .h(px(48.))
        .flex_shrink_0()
        .rounded(px(6.))
        .p(px(6.))
        .flex()
        .flex_col()
        .gap_1()
        .bg(rgb(colors.background))
        .border_1()
        .border_color(
            (if selected {
                ACCENT
            } else {
                crate::ui::STRONG_BORDER
            })
            .rgb(),
        )
        .child(
            div()
                .w(px(53.))
                .h(px(4.))
                .rounded_full()
                .bg(rgb(colors.ansi[2])),
        )
        .child(
            div()
                .w(px(39.))
                .h(px(4.))
                .rounded_full()
                .bg(rgb(colors.foreground)),
        )
        .child(
            div()
                .flex()
                .gap_1()
                .child(
                    div()
                        .w(px(18.))
                        .h(px(4.))
                        .rounded_full()
                        .bg(rgb(colors.ansi[4])),
                )
                .child(
                    div()
                        .w(px(22.))
                        .h(px(4.))
                        .rounded_full()
                        .bg(rgb(colors.ansi[3])),
                ),
        )
}

pub(crate) fn theme_button(theme: TerminalTheme, selected: bool, messages: &NativeI18n) -> Button {
    theme_option(
        ("terminal-theme", theme as usize),
        theme,
        selected,
        theme_label(theme, messages),
    )
}

pub(crate) fn theme_option(
    id: impl Into<ElementId>,
    theme: TerminalTheme,
    selected: bool,
    label: String,
) -> Button {
    Button::new(id)
        .accessibility_label(label.clone())
        .ghost()
        .w_full()
        .h(px(52.))
        .px_1()
        .child(
            div()
                .flex()
                .items_center()
                .w_full()
                .gap_2()
                .child(theme_preview(theme, selected))
                .child(div().flex_1().truncate().child(label))
                .when(selected, |row| {
                    row.child(ui::icon(IconName::Check, 14.).text_color(ACCENT.rgb()))
                }),
        )
}

pub(crate) fn font_size_stepper<V: 'static>(
    size: u8,
    disabled: bool,
    messages: &NativeI18n,
    adjust: impl Fn(&mut V, i8, &mut Window, &mut Context<V>) + Copy + 'static,
    cx: &Context<V>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .child(
            ui::icon_button(
                "terminal-font-smaller",
                IconName::Minus,
                messages.format(&tr!("decrease_font_size")),
            )
            .disabled(disabled || size <= *TerminalPreferences::FONT_RANGE.start())
            .on_click(cx.listener(move |view, _, window, cx| adjust(view, -1, window, cx))),
        )
        .child(
            div()
                .min_w(px(40.))
                .text_center()
                .child(messages.format(&tr!("terminal_font_size", size = size))),
        )
        .child(
            ui::icon_button(
                "terminal-font-larger",
                IconName::Plus,
                messages.format(&tr!("increase_font_size")),
            )
            .disabled(disabled || size >= *TerminalPreferences::FONT_RANGE.end())
            .on_click(cx.listener(move |view, _, window, cx| adjust(view, 1, window, cx))),
        )
}

pub(crate) fn appearance_controls<V: 'static>(
    appearance: TerminalAppearance,
    expanded: bool,
    preferences: &Appearance,
    messages: &NativeI18n,
    toggle: fn(&mut V, &mut Context<V>),
    change: fn(&mut V, TerminalAppearance, &mut Context<V>),
    cx: &Context<V>,
) -> Div {
    let font_label = messages.format(&tr!("font"));
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            Button::new("terminal-font-settings")
                .ghost()
                .w_full()
                .aria_expanded(expanded)
                .accessibility_label(font_label.clone())
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().flex_1().text_color(MUTED.rgb()).child(font_label))
                        .child(ui::icon(
                            if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                            14.,
                        )),
                )
                .on_click(cx.listener(move |view, _, _, cx| toggle(view, cx))),
        )
        .when(expanded, |panel| {
            panel.child(preferences.terminal_picker(cx)).child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .child(
                        div()
                            .flex_1()
                            .child(messages.format(&tr!("terminal_text_size"))),
                    )
                    .child(font_size_stepper(
                        appearance.font_size,
                        false,
                        messages,
                        move |view, step, _, cx| {
                            let font_size =
                                TerminalPreferences::adjusted_font_size(appearance.font_size, step);
                            change(
                                view,
                                TerminalAppearance {
                                    font_size,
                                    ..appearance
                                },
                                cx,
                            );
                        },
                        cx,
                    )),
            )
        })
        .child(div().border_t_1().border_color(DIVIDER.rgb()))
        .child(
            div()
                .px_2()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(MUTED.rgb())
                .child(messages.format(&tr!("themes"))),
        )
        .children(THEMES.map(|theme| {
            theme_button(theme, theme == appearance.theme, messages).on_click(cx.listener(
                move |view, _, _, cx| {
                    change(
                        view,
                        TerminalAppearance {
                            theme,
                            ..appearance
                        },
                        cx,
                    )
                },
            ))
        }))
}

pub(crate) fn appearance_rail(window: &Window, closing: bool) -> Stateful<Div> {
    let narrow = window.viewport_size().width < px(760.);
    div()
        .id("terminal-appearance-rail")
        .flex()
        .flex_col()
        .w(px(300.))
        .max_w_full()
        .min_h_0()
        .flex_shrink_0()
        .when(narrow || closing, |panel| {
            panel.absolute().right_2().top_1().bottom_1().occlude()
        })
        .when(closing && !narrow, |panel| {
            panel.right_0().top_0().bottom_0()
        })
        .m_2()
        .mt(px(1.))
        .overflow_hidden()
        .rounded(px(crate::ui::SECTION_RADIUS))
        .bg(SURFACE.rgb())
        .text_color(TEXT.rgb())
}

pub(crate) fn appearance_rail_body(scroll: &ScrollHandle) -> Stateful<Div> {
    ui::vertical_scroll(div().id("terminal-appearance-content"), scroll)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .px_3()
        .pb_3()
}
