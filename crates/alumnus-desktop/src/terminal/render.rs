use std::ops::RangeInclusive;

use alacritty_terminal::{
    Term,
    grid::{Dimensions as _, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{cell::Flags, point_to_viewport, viewport_to_point},
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use alumnus_client_core::store::{KeywordHighlighting, TerminalPreferences};
use alumnus_sync_protocol::TerminalTheme;
use gpui::{
    App, Bounds, ElementInputHandler, FontWeight, MouseButton, MouseMoveEvent, MouseUpEvent,
    Pixels, ScrollDelta, TextAlign, TextRun, Window, canvas, div, fill, font, point, prelude::*,
    px, rgb, size,
};
use gpui_base::AutoScroll;

use super::{
    appearance::{TerminalAppearance, TerminalColors},
    emulator::*,
    highlighting::{self, HighlightKind},
};
use crate::shortcuts::{
    ClearScrollback, CopyTerminal, FindTerminal, PasteTerminal, ResetTerminal, SelectAllTerminal,
};

fn selection_type(event: &gpui::MouseDownEvent) -> SelectionType {
    match event.click_count {
        _ if event.modifiers.alt => SelectionType::Block,
        2 => SelectionType::Semantic,
        3.. => SelectionType::Lines,
        _ => SelectionType::Simple,
    }
}

fn web_link(uri: &str) -> Option<url::Url> {
    if uri.len() > 4096 || uri.chars().any(char::is_control) {
        return None;
    }
    let url = url::Url::parse(uri).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

impl Terminal {
    fn follow_link(
        &self,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let shortcut = if cfg!(target_os = "macos") {
            event.modifiers.platform
        } else {
            event.modifiers.control
        };
        if event.button != MouseButton::Left
            || !shortcut
            || !self.viewport.contains(&event.position)
        {
            return false;
        }
        let (point, _) = self.mouse_cell(event.position);
        let Some(link) = self.term.grid()[point].hyperlink() else {
            return false;
        };
        let Some(url) = web_link(link.uri()) else {
            return false;
        };
        // A remote process can put any label over the actual destination.
        let [title, cancel, open] = &self.link_prompt;
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            title,
            Some(url.as_str()),
            &[
                gpui::PromptButton::cancel(cancel.clone()),
                gpui::PromptButton::ok(open.clone()),
            ],
            cx,
        );
        cx.spawn(async move |terminal, cx| {
            if answer.await == Ok(1) {
                let _ = terminal.update(cx, |_, cx| cx.open_url(url.as_str()));
            }
        })
        .detach();
        true
    }

    fn geometry(
        &mut self,
        viewport: Bounds<Pixels>,
        column_width: Pixels,
        grid: GridSize,
        cx: &mut Context<Self>,
    ) {
        self.viewport = viewport;
        self.column_width = column_width;
        if self.grid != grid {
            self.shell.resize(&mut self.term, grid);
            self.search.invalidate();
            self.grid = grid;
            if self.connected {
                self.send_resize(cx);
            }
            cx.notify();
        }
    }

    pub(super) fn cursor_bounds(
        &self,
        viewport: Bounds<Pixels>,
        column_width: Pixels,
    ) -> Option<Bounds<Pixels>> {
        let content = self.term.renderable_content();
        let cursor = point_to_viewport(content.display_offset, content.cursor.point)?;
        let row_height = px(self.appearance.row_height());
        Some(Bounds::new(
            viewport.origin
                + point(
                    column_width * cursor.column.0 as f32,
                    row_height * cursor.line as f32,
                ),
            size(column_width, row_height),
        ))
    }

    pub(super) fn viewport_cell(&self, position: gpui::Point<Pixels>) -> (Point<usize>, Side) {
        let relative = position - self.viewport.origin;
        let column = (relative.x / self.column_width).clamp(0., self.grid.columns as f32 - 0.01);
        let row =
            ((relative.y / px(self.appearance.row_height())) as usize).min(self.grid.rows - 1);
        (
            Point::new(row, Column(column as usize)),
            if column.fract() < 0.5 {
                Side::Left
            } else {
                Side::Right
            },
        )
    }

    fn mouse_cell(&self, position: gpui::Point<Pixels>) -> (Point, Side) {
        let (cell, side) = self.viewport_cell(position);
        (
            viewport_to_point(self.term.grid().display_offset(), cell),
            side,
        )
    }

    fn extend_selection(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let (cell, side) = self.mouse_cell(position);
        if let Some(selection) = &mut self.term.selection {
            selection.update(cell, side);
            cx.notify();
        }
    }

    fn drag_selection(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) || !self.focus.is_focused(window) {
            self.selection_scroll.stop();
            return;
        }
        self.selection_scroll.last_drag_position = Some(event.position);
        self.extend_selection(event.position, cx);

        let delta = AutoScroll::compute_delta(event.position.y, self.viewport);
        if delta.map(|delta| delta > px(0.))
            != self.selection_scroll.delta().map(|delta| delta > px(0.))
        {
            self.selection_scroll_pixels = 0.;
        }
        let window = window.window_handle();
        self.selection_scroll
            .set(delta, cx, move |delta, this, cx| {
                let focused = window
                    .update(cx, |_, window, _| {
                        this.focus.is_focused(window) && window.is_window_active()
                    })
                    .unwrap_or(false);
                if !focused || this.term.selection.is_none() {
                    this.selection_scroll.stop();
                    return;
                }
                this.scroll_selection(delta, cx);
            });
    }

    fn scroll_selection(&mut self, delta: Pixels, cx: &mut Context<Self>) {
        let Some(position) = self.selection_scroll.last_drag_position else {
            return;
        };
        let offset = self.term.grid().display_offset();
        if (delta > px(0.) && offset == 0) || (delta < px(0.) && offset == self.term.history_size())
        {
            // Keep the drag active at the end of the buffer so it can reverse direction.
            self.selection_scroll.set(None, cx, |_, _, _| {});
            return;
        }
        let row_height = self.appearance.row_height();
        // Alacritty's display offset increases toward older lines.
        self.selection_scroll_pixels -= f32::from(delta);
        let lines = (self.selection_scroll_pixels / row_height) as i32;
        if lines != 0 {
            self.selection_scroll_pixels -= lines as f32 * row_height;
            self.term.scroll_display(Scroll::Delta(lines));
            self.extend_selection(position, cx);
        }
    }

    fn finish_selection(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let previous = self.selection_scroll.last_drag_position;
        self.selection_scroll.stop();
        if previous != Some(event.position) {
            self.extend_selection(event.position, cx);
        }
        if crate::appearance::terminal_preferences(cx).copy_on_selection {
            self.copy(cx);
        }
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.observe_focus(window, cx);
        self.update_options(cx);
        self.refresh_search(cx);
        self.update_blink(window, cx);
        let terminal = cx.entity();
        let focus = self.focus.clone();
        let input = terminal.clone();
        let colors = self.appearance.colors();
        let surface = div()
            .id("ssh-terminal")
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(rgb(colors.background))
            .cursor_text()
            .track_focus(&self.focus)
            .key_context("AlumnusTerminal")
            .on_action(cx.listener(|terminal, _: &FindTerminal, window, cx| {
                terminal.open_search(window, cx);
            }))
            .on_action(cx.listener(|terminal, _: &SelectAllTerminal, _, cx| {
                terminal.select_all(cx);
            }))
            .on_action(cx.listener(|terminal, _: &ClearScrollback, _, cx| {
                terminal.clear_scrollback(cx);
            }))
            .on_action(cx.listener(|terminal, _: &ResetTerminal, window, cx| {
                terminal.reset_terminal(window, cx);
            }))
            .on_action(cx.listener(|terminal, _: &CopyTerminal, _, cx| {
                terminal.copy(cx);
            }))
            .on_action(cx.listener(|terminal, _: &PasteTerminal, window, cx| {
                terminal.paste(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.focus.is_focused(window) && this.key_down(event, window.capslock().on, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, window, cx| {
                if this.focus.is_focused(window)
                    && this.key_up(&event.keystroke, window.capslock().on, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, window, cx| {
                    if this.connected && this.focus.is_focused(window) && this.marked.is_empty() {
                        let text = this
                            .keyboard
                            .modifiers_changed(event.modifiers, event.capslock.on);
                        if !text.is_empty() {
                            this.queue_input(
                                alumnus_client_core::ssh::Command::Input(text.into_bytes()),
                                cx,
                            );
                        }
                    }
                },
            ))
            .on_any_mouse_down(
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if matches!(event.button, MouseButton::Navigate(_)) {
                        return;
                    }
                    if this.follow_link(event, window, cx) {
                        cx.stop_propagation();
                    } else if this.tracks_mouse(event.modifiers) {
                        this.focus.focus(window, cx);
                        this.mouse_press(event, cx);
                        cx.stop_propagation();
                    } else if event.button == MouseButton::Left {
                        this.focus.focus(window, cx);
                        let (cell, side) = this.mouse_cell(event.position);
                        this.term.selection =
                            Some(Selection::new(selection_type(event), cell, side));
                        this.selection_scroll.stop();
                        this.selection_scroll.last_drag_position = Some(event.position);
                        cx.notify();
                    } else if event.button == MouseButton::Right
                        && this.connected
                        && crate::appearance::terminal_preferences(cx).copy_on_selection
                    {
                        this.focus.focus(window, cx);
                        this.paste(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.mouse_move(event, cx);
            }))
            .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, _, cx| {
                cx.stop_propagation();
                if this.forwards_wheel(event.modifiers)
                    && this.selection_scroll.last_drag_position.is_none()
                {
                    this.mouse_wheel(event, cx);
                    return;
                }
                let row_height = this.appearance.row_height();
                let pixels = match event.delta {
                    ScrollDelta::Pixels(delta) => f32::from(delta.y),
                    // Windows reports Shift+wheel on the horizontal axis.
                    ScrollDelta::Lines(delta) if event.modifiers.shift && delta.y == 0. => {
                        delta.x * row_height * 3.
                    }
                    ScrollDelta::Lines(delta) => delta.y * row_height * 3.,
                };
                this.scroll_pixels += pixels;
                let lines = (this.scroll_pixels / row_height) as i32;
                this.scroll_pixels -= lines as f32 * row_height;
                if lines != 0 {
                    this.term.scroll_display(Scroll::Delta(lines));
                    if let Some(position) = this.selection_scroll.last_drag_position {
                        this.extend_selection(position, cx);
                    }
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let mono = terminal_font(cx);
                        let view = terminal.read(cx);
                        let font_size = f32::from(view.appearance.font_size);
                        let column_width = window
                            .text_system()
                            .em_advance(window.text_system().resolve_font(&mono), px(font_size))
                            .unwrap_or(px(font_size * 0.6));
                        let grid = GridSize::from_viewport(
                            bounds.size,
                            column_width,
                            view.appearance.row_height(),
                        );
                        let needs_update = view.viewport != bounds
                            || view.column_width != column_width
                            || view.grid != grid;
                        if needs_update {
                            let terminal = terminal.downgrade();
                            cx.defer(move |cx| {
                                let _ = terminal.update(cx, |view, cx| {
                                    view.geometry(bounds, column_width, grid, cx)
                                });
                            });
                        }
                        let focused = focus.is_focused(window);
                        let ime_bounds = {
                            let terminal = terminal.read(cx);
                            if focused && terminal.connected {
                                terminal.cursor_bounds(bounds, column_width)
                            } else {
                                None
                            }
                        };
                        let last_ime_bounds = window.use_state(cx, |_, _| None::<Bounds<Pixels>>);
                        if *last_ime_bounds.read(cx) != ime_bounds {
                            last_ime_bounds.update(cx, |previous, _| *previous = ime_bounds);
                            if ime_bounds.is_some() {
                                window.invalidate_character_coordinates();
                            }
                        }
                        Frame::new(
                            terminal.read(cx),
                            column_width,
                            focused,
                            crate::appearance::terminal_preferences(cx),
                        )
                    },
                    move |bounds, frame, window, cx| {
                        // A selection started here keeps tracking the pointer outside the terminal.
                        let drag = input.downgrade();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase.capture()
                                && let Some(view) = drag.upgrade()
                                && view.read(cx).selection_scroll.last_drag_position.is_some()
                            {
                                view.update(cx, |view, cx| view.drag_selection(event, window, cx));
                            }
                        });
                        let release = input.downgrade();
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if !phase.capture() {
                                return;
                            }
                            let Some(view) = release.upgrade() else {
                                return;
                            };
                            if view.read(cx).mouse.pressed(event.button) {
                                view.update(cx, |view, _| view.mouse_release(event));
                            } else if event.button == MouseButton::Left
                                && view.read(cx).selection_scroll.last_drag_position.is_some()
                            {
                                view.update(cx, |view, cx| view.finish_selection(event, cx));
                            }
                        });
                        let focus = input.read(cx).focus.clone();
                        if input.read(cx).connected {
                            window.handle_input(
                                &focus,
                                ElementInputHandler::new(bounds, input),
                                cx,
                            );
                        }
                        frame.paint(bounds, window, cx);
                    },
                )
                .flex_1()
                .min_h(px(0.))
                .m(px(7.)),
            )
            .children(self.shell_bar(cx))
            .when_some(self.input_issue.as_ref(), |view, issue| {
                view.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_size(px(crate::ui::TEXT_SM))
                        .text_color(crate::ui::WARNING.rgb_for(
                            if self.appearance.theme == TerminalTheme::Light {
                                gpui_component::ThemeMode::Light
                            } else {
                                gpui_component::ThemeMode::Dark
                            },
                        ))
                        .child(match issue {
                            InputIssue::Busy => self.busy_text.clone(),
                            InputIssue::Unmappable => self.unmappable_text.clone(),
                        }),
                )
            });
        div()
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .capture_key_down(cx.listener(Self::search_key))
            .child(surface)
            .children(self.search_bar(cx))
    }
}

fn terminal_font(cx: &App) -> gpui::Font {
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

struct Frame {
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
    fn new(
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

    fn paint(self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App) {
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

fn color(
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

#[cfg(test)]
mod tests {
    use alacritty_terminal::{term::Config, vte::ansi::Processor};

    use super::*;

    #[test]
    fn alt_drag_selects_only_the_requested_columns_across_rows() {
        let grid = GridSize {
            columns: 8,
            rows: 2,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(Config::default(), &grid, Replies::default());
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"abcde\r\nfghij");
        let mut event = gpui::MouseDownEvent::default();
        event.modifiers.alt = true;
        event.modifiers.shift = true;
        let mut selection = Selection::new(
            selection_type(&event),
            Point::new(Line(0), Column(1)),
            Side::Left,
        );
        selection.update(Point::new(Line(1), Column(2)), Side::Right);
        term.selection = Some(selection);
        assert_eq!(term.selection_to_string().as_deref(), Some("bc\ngh"));
    }

    #[test]
    fn faint_text_blends_channels_against_the_actual_background() {
        assert_eq!(faint(0xffffff, 0), 0x7f7f7f);
        assert_eq!(faint(0, 0xffffff), 0x7f7f7f);
        assert_eq!(faint(0x1133fe, 0x213500), 0x19347f);
    }

    #[test]
    fn osc8_links_end_at_the_terminator_and_only_web_destinations_can_open() {
        let grid = GridSize {
            columns: 80,
            rows: 24,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(Config::default(), &grid, Replies::default());
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut term,
            b"\x1b]8;id=a;https://example.org/#ok\x1b\\X\x1b]8;;\x1b\\Y",
        );
        let link = term.grid()[Line(0)][Column(0)].hyperlink().unwrap();
        assert_eq!(
            web_link(link.uri()).unwrap().as_str(),
            "https://example.org/#ok"
        );
        assert!(term.grid()[Line(0)][Column(1)].hyperlink().is_none());
        for uri in [
            "file:///test",
            "javascript:void(0)",
            "https://user@example.org",
            "https://example.org/\n",
        ] {
            assert!(web_link(uri).is_none());
        }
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
