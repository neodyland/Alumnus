use alacritty_terminal::{
    grid::{Dimensions as _, Scroll},
    index::{Column, Point, Side},
    selection::{Selection, SelectionType},
    term::{point_to_viewport, viewport_to_point},
};
use alumnus_sync_protocol::TerminalTheme;
use gpui::{
    Bounds, ElementInputHandler, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, ScrollDelta,
    Window, canvas, div, point, prelude::*, px, rgb, size,
};
use gpui_base::AutoScroll;

use super::{
    emulator::*,
    frame::{Frame, terminal_font},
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

#[cfg(test)]
mod tests {
    use alacritty_terminal::{Term, index::Line, term::Config, vte::ansi::Processor};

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
}
