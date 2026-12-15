use std::ops::RangeInclusive;

use alacritty_terminal::{
    Term,
    index::{Line, Point},
    term::{cell::Flags, point_to_viewport},
    vte::ansi::{Color, CursorShape, NamedColor},
};
use alumnus_client_core::store::{KeywordHighlighting, TerminalPreferences};
use alumnus_sync_protocol::TerminalTheme;
use gpui::{
    App, Bounds, FontWeight, Pixels, TextAlign, TextRun, Window, fill, font, point, px, rgb, size,
};

use super::{
    appearance::{TerminalAppearance, color},
    emulator::{Terminal, TerminalFont},
    highlighting::{self, HighlightKind},
};

pub(super) fn terminal_font(cx: &App) -> gpui::Font {
    if let Some(family) = cx
        .try_global::<TerminalFont>()
        .and_then(|font| font.0.clone())
    {
        return font(family);
    }
    let family = if cfg!(windows) {
        "Consolas"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "DejaVu Sans Mono"
    };
    font(family)
}

pub(super) struct Frame {
    column_width: Pixels,
    cells: Vec<PaintCell>,
    cursor: Option<(CursorShape, Point<usize>, Pixels)>,
    composition: Option<(Point<usize>, String)>,
    appearance: TerminalAppearance,
}

struct PaintCell {
    pos: Point<usize>,
    columns: u8,
    bg: u32,
    fg: u32,
    text: String,
    flags: Flags,
    underline: Option<u32>,
}

#[derive(Default)]
struct HighlightLine {
    text: String,
    glyphs: Vec<(usize, usize)>,
    input_lines: Option<RangeInclusive<Line>>,
}

impl HighlightLine {
    fn new<T>(term: &Term<T>, editing_input: bool) -> Self {
        // The PTY can redraw input anywhere on the wrapped line containing its cursor.
        let input_lines = editing_input.then(|| {
            let cursor = term.grid().cursor.point;
            term.line_search_left(cursor).line..=term.line_search_right(cursor).line
        });
        Self {
            input_lines,
            ..Self::default()
        }
    }

    fn is_input(&self, line: Line) -> bool {
        self.input_lines
            .as_ref()
            .is_some_and(|rows| rows.contains(&line))
    }

    fn apply(&mut self, cells: &mut [PaintCell], palette: &[u32; 6]) {
        for (range, kind) in highlighting::matches(&self.text) {
            let start = self
                .glyphs
                .partition_point(|&(offset, _)| offset < range.start);
            let end = self
                .glyphs
                .partition_point(|&(offset, _)| offset < range.end);
            for &(_, index) in &self.glyphs[start..end] {
                cells[index].fg = palette[kind as usize];
            }
        }
        self.text.clear();
        self.glyphs.clear();
    }
}

impl Frame {
    pub(super) fn new(
        view: &Terminal,
        column_width: Pixels,
        focused: bool,
        preferences: TerminalPreferences,
    ) -> Self {
        let content = view.term.renderable_content();
        let cursor = content.cursor;
        let mut overlay = None;
        let colors = view.appearance.colors();
        let mut cells = Vec::new();
        let mut highlighting = preferences.keyword_highlighting.enabled.then(|| {
            (
                HighlightLine::new(&view.term, view.editing_input),
                highlight_palette(preferences.keyword_highlighting, view.appearance.theme),
            )
        });
        let mut hits = view.search.matches.highlights();
        for indexed in content.display_iter {
            let Some(pos) = point_to_viewport(content.display_offset, indexed.point) else {
                continue;
            };
            let cell = indexed.cell;
            let mut flags = cell.flags;
            if cell.hyperlink().is_some() {
                flags.insert(Flags::UNDERLINE);
            }
            let mut fg = color(
                cell.fg,
                content.colors,
                preferences.bright_bold && flags.contains(Flags::BOLD),
                &colors,
            );
            let mut bg = color(cell.bg, content.colors, false, &colors);
            let spacer =
                flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER);
            let text: String = if !spacer && !flags.contains(Flags::HIDDEN) && cell.c != ' ' {
                std::iter::once(cell.c)
                    .chain(cell.zerowidth().into_iter().flatten().copied())
                    .collect()
            } else {
                String::new()
            };
            if flags.contains(Flags::DIM) {
                fg = faint(fg, bg);
            }
            if spacer || flags.contains(Flags::HIDDEN) {
                flags.remove(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            }
            let hit = hits.as_mut().and_then(|hits| {
                hits.cell(indexed.point, if spacer { 0 } else { text.len().max(1) })
            });
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if content.selection.is_some_and(|selection| {
                selection.contains_cell(&indexed, cursor.point, cursor.shape)
            }) {
                bg = colors.selection;
            } else if let Some(current) = hit {
                (fg, bg) = if current {
                    (0x201708, 0xffc857)
                } else {
                    (0xf5faff, 0x255d88)
                };
            }
            let drawing_cursor = focused
                && view.connected
                && indexed.point == cursor.point
                && !view.cursor_off
                && cursor.shape != CursorShape::Hidden;
            let columns = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            if drawing_cursor {
                if cursor.shape == CursorShape::Block {
                    (fg, bg) = (colors.background, colors.cursor);
                } else {
                    overlay = Some((cursor.shape, pos, column_width * f32::from(columns)));
                }
            }
            if let Some((line, _)) = &mut highlighting
                && !spacer
                && !line.is_input(indexed.point.line)
            {
                if text.is_empty() {
                    line.text.push(' ');
                } else {
                    if !drawing_cursor
                        && hit.is_none()
                        && !flags.intersects(Flags::INVERSE | Flags::DIM)
                        && cell.fg == Color::Named(NamedColor::Foreground)
                    {
                        line.glyphs.push((line.text.len(), cells.len()));
                    }
                    line.text.push_str(&text);
                }
            }
            if bg != colors.background
                || !text.is_empty()
                || drawing_cursor
                || flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
            {
                cells.push(PaintCell {
                    pos,
                    columns,
                    bg,
                    fg,
                    text,
                    flags,
                    underline: cell
                        .underline_color()
                        .map(|c| color(c, content.colors, false, &colors)),
                });
            }
            if let Some((line, palette)) = &mut highlighting
                && pos.column.0 + 1 == view.grid.columns
                && !flags.contains(Flags::WRAPLINE)
            {
                line.apply(&mut cells, palette);
            }
        }
        if let Some((line, palette)) = &mut highlighting {
            line.apply(&mut cells, palette);
        }
        let composition = if focused && !view.marked.is_empty() {
            point_to_viewport(content.display_offset, cursor.point)
                .map(|pos| (pos, view.marked.clone()))
        } else {
            None
        };
        Self {
            column_width,
            cells,
            cursor: overlay,
            composition,
            appearance: view.appearance,
        }
    }

    pub(super) fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
        let colors = self.appearance.colors();
        let height = px(self.appearance.row_height());
        let origin = |pos: Point<usize>| {
            bounds.origin
                + point(
                    self.column_width * pos.column.0 as f32,
                    height * pos.line as f32,
                )
        };
        let mono = terminal_font(cx);
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for cell in &self.cells {
                if cell.bg != colors.background {
                    window.paint_quad(fill(
                        Bounds::new(
                            origin(cell.pos),
                            size(self.column_width * f32::from(cell.columns), height),
                        ),
                        rgb(cell.bg),
                    ));
                }
            }
            for cell in &self.cells {
                if cell
                    .flags
                    .intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT)
                {
                    let width = self.column_width * f32::from(cell.columns);
                    paint_decoration(window, cell, origin(cell.pos), width, height);
                }
            }
            let mut cells = self.cells.into_iter().peekable();
            while let Some(mut cell) = cells.next() {
                if !cell.text.is_empty() {
                    let style = Flags::BOLD | Flags::ITALIC;
                    // Shape wide glyphs and combining sequences at their own grid positions.
                    if cell.columns == 1 && cell.text.is_ascii() {
                        while cells.peek().is_some_and(|next| {
                            next.pos.line == cell.pos.line
                                && next.pos.column.0 == cell.pos.column.0 + cell.text.len()
                                && next.columns == 1
                                && next.fg == cell.fg
                                && next.flags & style == cell.flags & style
                                && next.text.len() == 1
                                && next.text.is_ascii()
                        }) && let Some(next) = cells.next()
                        {
                            cell.text.push_str(&next.text);
                        }
                    }
                    let mut font = mono.clone();
                    if cell.flags.contains(Flags::BOLD) {
                        font.weight = FontWeight::BOLD;
                    }
                    if cell.flags.contains(Flags::ITALIC) {
                        font.style = gpui::FontStyle::Italic;
                    }
                    paint_text(
                        text_run(cell.text.len(), font, cell.fg, false),
                        cell.text,
                        origin(cell.pos),
                        self.appearance,
                        window,
                        cx,
                    );
                }
            }
            if let Some((shape, position, width)) = self.cursor {
                let pos = origin(position);
                let mut bar = |x, y, w, h| {
                    window.paint_quad(fill(
                        Bounds::new(pos + point(x, y), size(w, h)),
                        rgb(colors.cursor),
                    ))
                };
                let edge = px(1.);
                match shape {
                    CursorShape::Beam => bar(px(0.), px(0.), px(2.), height),
                    CursorShape::Underline => bar(px(0.), height - px(2.), width, px(2.)),
                    CursorShape::HollowBlock => {
                        bar(px(0.), px(0.), width, edge);
                        bar(px(0.), height - edge, width, edge);
                        bar(px(0.), px(0.), edge, height);
                        bar(width - edge, px(0.), edge, height);
                    }
                    _ => {}
                }
            }
            if let Some((pos, text)) = self.composition {
                let origin = origin(pos);
                window.paint_quad(fill(
                    Bounds::new(origin, size(bounds.right() - origin.x, height)),
                    rgb(colors.background),
                ));
                paint_text(
                    text_run(text.len(), mono, colors.cursor, true),
                    text,
                    origin,
                    self.appearance,
                    window,
                    cx,
                );
            }
        });
    }
}

fn faint(fg: u32, bg: u32) -> u32 {
    // Blend each channel separately, including on light themes and custom backgrounds.
    (fg & bg) + (((fg ^ bg) & 0xfefefe) >> 1)
}

fn paint_decoration(
    window: &mut Window,
    cell: &PaintCell,
    pos: gpui::Point<Pixels>,
    width: Pixels,
    height: Pixels,
) {
    let line = |window: &mut Window, x, y, w, color| {
        window.paint_quad(fill(
            Bounds::new(pos + point(x, y), size(w, px(1.))),
            rgb(color),
        ));
    };
    if cell.flags.contains(Flags::STRIKEOUT) {
        line(window, px(0.), height * 0.5, width, cell.fg);
    }
    if !cell.flags.intersects(Flags::ALL_UNDERLINES) {
        return;
    }
    let color = cell.underline.unwrap_or(cell.fg);
    let y = height - px(2.);
    if cell.flags.contains(Flags::UNDERCURL) {
        window.paint_underline(
            pos + point(px(0.), y - px(2.)),
            width,
            &gpui::UnderlineStyle {
                thickness: px(1.),
                color: Some(rgb(color).into()),
                wavy: true,
            },
        );
    } else if cell
        .flags
        .intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE)
    {
        let count = usize::from(cell.columns)
            * if cell.flags.contains(Flags::DOTTED_UNDERLINE) {
                3
            } else {
                1
            };
        let step = width / count as f32;
        for i in 0..count {
            line(window, step * i as f32, y, step * 0.55, color);
        }
    } else {
        line(window, px(0.), y, width, color);
        if cell.flags.contains(Flags::DOUBLE_UNDERLINE) {
            line(window, px(0.), y - px(2.), width, color);
        }
    }
}

fn highlight_palette(settings: KeywordHighlighting, theme: TerminalTheme) -> [u32; 6] {
    let defaults = KeywordHighlighting::default();
    let light = [0xaa303a, 0x805700, 0x356311, 0x1f599e, 0x5447b6, 0x94356f];
    HighlightKind::ALL.map(|kind| {
        let color = kind.color(settings);
        if theme == TerminalTheme::Light && color == kind.color(defaults) {
            light[kind as usize]
        } else {
            color
        }
    })
}

fn text_run(len: usize, font: gpui::Font, color: u32, underline: bool) -> TextRun {
    let color = rgb(color).into();
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: underline.then_some(gpui::UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    }
}

fn paint_text(
    run: TextRun,
    text: String,
    origin: gpui::Point<Pixels>,
    appearance: TerminalAppearance,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let line = window.text_system().shape_line(
        text.into(),
        px(f32::from(appearance.font_size)),
        &[run],
        None,
    );
    let _ = line.paint(
        origin,
        px(appearance.row_height()),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{term::Config, vte::ansi::Processor};

    use super::*;
    use crate::terminal::emulator::{GridSize, Replies};

    #[test]
    fn faint_text_blends_channels_against_the_actual_background() {
        assert_eq!(faint(0xffffff, 0), 0x7f7f7f);
        assert_eq!(faint(0, 0xffffff), 0x7f7f7f);
        assert_eq!(faint(0x1133fe, 0x213500), 0x19347f);
    }

    #[test]
    fn only_actively_edited_lines_are_skipped_even_without_a_final_newline() {
        let geometry = GridSize {
            columns: 12,
            rows: 5,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(Config::default(), &geometry, Replies::default());
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
        parser.advance(&mut term, b"INFO\r\n$ WARNING and ERROR");

        let highlighting = HighlightLine::new(&term, true);
        assert!(!highlighting.is_input(Line(0)));
        assert!(highlighting.is_input(Line(1)));
        assert!(highlighting.is_input(Line(2)));

        // Submitting the input releases the line before the remote side moves the cursor.
        let highlighting = HighlightLine::new(&term, false);
        assert!(!highlighting.is_input(Line(1)));
        assert!(!highlighting.is_input(Line(2)));

        parser.advance(&mut term, b"\r\nDEBUG");
        assert!(!HighlightLine::new(&term, false).is_input(Line(3)));
    }
}
