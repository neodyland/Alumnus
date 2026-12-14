use std::{sync::Arc, time::Duration};

use alacritty_terminal::grid::{Dimensions, Scroll};
use gpui::{
    App, Entity, FocusHandle, Focusable as _, KeyDownEvent, Subscription, Task, Window, div,
    prelude::*, px,
};
use gpui_component::{
    Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::Terminal;
use crate::{tr, ui};
use buffer::{Matches, Options, Snapshot};

mod buffer;

const BAR_WIDTH: f32 = 448.;

pub(super) struct Search {
    labels: Labels,
    options: Options,
    query: String,
    field: Option<(Entity<InputState>, Subscription)>,
    pub(super) matches: Matches,
    snapshot: Option<Arc<Snapshot>>,
    dirty: bool,
    invalid: bool,
    task: Option<Task<()>>,
}

struct Labels {
    find: String,
    case: String,
    regex: String,
    previous: String,
    next: String,
    close: String,
    invalid: String,
    empty: String,
}

impl Search {
    pub(super) fn new(messages: &NativeI18n) -> Self {
        Self {
            labels: Labels {
                find: messages.format(&tr!("terminal_find")),
                case: messages.format(&tr!("terminal_find_case")),
                regex: messages.format(&tr!("terminal_find_regex")),
                previous: messages.format(&tr!("terminal_find_previous")),
                next: messages.format(&tr!("terminal_find_next")),
                close: messages.format(&tr!("terminal_find_close")),
                invalid: messages.format(&tr!("terminal_find_invalid")),
                empty: messages.format(&tr!("terminal_find_empty")),
            },
            options: Options::default(),
            query: String::new(),
            field: None,
            matches: Matches::default(),
            snapshot: None,
            dirty: false,
            invalid: false,
            task: None,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.snapshot = None;
        self.dirty = self.field.is_some() && !self.query.is_empty() && !self.invalid;
    }

    pub(super) fn reset(&mut self) {
        self.task = None;
        self.matches = Matches::default();
        self.invalid = false;
        self.dirty = self.field.is_some() && !self.query.is_empty();
        if !self.dirty {
            self.snapshot = None;
        }
    }

    fn status(&self) -> String {
        if self.query.is_empty() {
            String::new()
        } else if self.invalid {
            self.labels.invalid.clone()
        } else if self.matches.len() > 0 {
            format!("{} / {}", self.matches.current + 1, self.matches.len())
        } else if self.task.is_some() || self.dirty {
            "…".into()
        } else {
            self.labels.empty.clone()
        }
    }
}

impl Terminal {
    pub(crate) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.field.is_none() {
            let search = &mut self.search;
            if let Some(selection) = self.term.selection_to_string().filter(|text| {
                !text.is_empty() && !text.contains(['\n', '\r']) && text.len() <= 1024
            }) {
                search.query = selection;
                search.options.regex = false;
            }
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(search.labels.find.clone())
                    .default_value(search.query.clone())
            });
            let events = cx.subscribe_in(&input, window, |this, input, event, _, cx| match event {
                InputEvent::Change => {
                    this.search.query = input.read(cx).value().to_string();
                    this.search.reset();
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } => this.step_search(*shift, cx),
                _ => {}
            });
            search.field = Some((input, events));
            search.reset();
        }
        if let Some((input, _)) = &self.search.field {
            cx.focus_view(input, window);
            input.update(cx, |input, cx| input.select_all(window, cx));
        }
        cx.notify();
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.field = None;
        self.search.reset();
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn preferred_focus(&self, cx: &App) -> FocusHandle {
        self.search
            .field
            .as_ref()
            .map_or_else(|| self.focus.clone(), |(input, _)| input.focus_handle(cx))
    }

    pub(super) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let search = &mut self.search;
        if !search.dirty || search.task.is_some() {
            return;
        }
        let query = search.query.clone();
        let options = search.options;
        let clock = cx.background_executor().clone();
        search.task = Some(cx.spawn(async move |view, cx| {
            // Coalesce bursts of PTY output without restarting the timer on every byte.
            clock.timer(Duration::from_millis(90)).await;
            let Ok(snapshot) = view.update(cx, |view, _| {
                view.search.dirty = false;
                view.search
                    .snapshot
                    .get_or_insert_with(|| Arc::new(Snapshot::capture(&view.term)))
                    .clone()
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move { snapshot.find(&query, options) })
                .await;
            let _ = view.update(cx, |view, cx| {
                let offset = view.term.grid().display_offset() as i32;
                let bottom = view.term.bottommost_line().0 - offset;
                let search = &mut view.search;
                search.task = None;
                match result {
                    Ok(mut matches) => {
                        let previous = search.matches.position();
                        matches.select(previous, bottom);
                        search.matches = matches;
                        if previous.is_none() {
                            view.reveal_match();
                        }
                    }
                    Err(_) => {
                        search.invalid = true;
                        search.dirty = false;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn reveal_match(&mut self) {
        let Some(line) = self.search.matches.current_line() else {
            return;
        };
        let row = line + self.term.grid().display_offset() as i32;
        let height = self.term.screen_lines() as i32;
        if !(0..height).contains(&row) {
            self.term.scroll_display(Scroll::Delta(height / 2 - row));
        }
    }

    fn step_search(&mut self, backwards: bool, cx: &mut Context<Self>) {
        self.search.matches.step(backwards);
        self.reveal_match();
        cx.notify();
    }

    pub(super) fn search_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let search = &self.search;
        let (input, _) = search.field.as_ref()?;
        let labels = &search.labels;
        let left = ((self.viewport.size.width - px(BAR_WIDTH)) / self.column_width) as usize;
        let at_top = search.matches.overlaps_bar(
            -(self.term.grid().display_offset() as i32),
            (48. / self.appearance.row_height()).ceil() as i32,
            left,
        );
        let toggle = |id: &'static str, text: &'static str, label: &String, active: bool| {
            Button::new(id)
                .ghost()
                .label(text)
                .accessibility_label(label.clone())
                .tooltip(label.clone())
                .selected(active)
                .when(active, |button| button.bg(ui::SELECTED.rgb()))
                .size(px(30.))
                .px_0()
        };
        let navigate = |id: &'static str, icon, label: &String, backwards| {
            ui::icon_button(id, icon, label.clone())
                .ghost()
                .disabled(search.matches.len() == 0)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.step_search(backwards, cx);
                    view.preferred_focus(cx).focus(window, cx);
                }))
        };
        Some(
            div()
                .id("terminal-search")
                .absolute()
                .right_0()
                .when(at_top, |bar| bar.bottom_0())
                .when(!at_top, |bar| bar.top_0())
                .occlude()
                .w(px(BAR_WIDTH))
                .max_w_full()
                .p_1()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(ui::CONTROL_RADIUS))
                .border_1()
                .border_color(ui::BORDER.rgb())
                .shadow_lg()
                .bg(ui::SURFACE.rgb())
                .child(
                    Input::new(input)
                        .aria_label(labels.find.clone())
                        .prefix(ui::icon(IconName::Search, 14.))
                        .h(px(ui::BUTTON_HEIGHT))
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    div()
                        .px_1()
                        .text_size(px(ui::TEXT_XS))
                        .text_color(if search.invalid {
                            ui::ERROR.rgb()
                        } else {
                            ui::MUTED.rgb()
                        })
                        .child(search.status()),
                )
                .child(
                    toggle(
                        "terminal-find-case",
                        "Aa",
                        &labels.case,
                        search.options.case_sensitive,
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.search.options.case_sensitive ^= true;
                        view.search.reset();
                        view.preferred_focus(cx).focus(window, cx);
                        cx.notify();
                    })),
                )
                .child(
                    toggle(
                        "terminal-find-regex",
                        ".*",
                        &labels.regex,
                        search.options.regex,
                    )
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.search.options.regex ^= true;
                        view.search.reset();
                        view.preferred_focus(cx).focus(window, cx);
                        cx.notify();
                    })),
                )
                .child(navigate(
                    "terminal-find-prev",
                    IconName::ChevronUp,
                    &labels.previous,
                    true,
                ))
                .child(navigate(
                    "terminal-find-next",
                    IconName::ChevronDown,
                    &labels.next,
                    false,
                ))
                .child(
                    ui::icon_button("terminal-find-close", IconName::X, labels.close.clone())
                        .ghost()
                        .on_click(cx.listener(|view, _, window, cx| view.close_search(window, cx))),
                ),
        )
    }

    pub(super) fn search_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape"
            && !event.keystroke.modifiers.modified()
            && let Some((input, _)) = &self.search.field
            && !input.read(cx).is_composing()
        {
            self.close_search(window, cx);
            cx.stop_propagation();
        }
    }
}
