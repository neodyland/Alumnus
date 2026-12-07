use gpui::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, ScrollHandle, SharedString, Subscription, Window, div, point, prelude::*, px,
};
use gpui_component::{
    Selectable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    scroll::{Scrollbar, ScrollbarMode},
};
use gpui_kit_assets::IconName;

use super::{
    BORDER, CONTROL, FIELD_HEIGHT, FIELD_ICON_GAP, MUTED, SURFACE, field_frame,
    field_popup_with_height_limit, icon,
};

const OPTION_HEIGHT: f32 = 40.;
const LIST_HEIGHT: f32 = 202.;

pub struct SearchSelect {
    input: Entity<InputState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    selected: Option<usize>,
    display: String,
    placeholder: SharedString,
    _subscriptions: [Subscription; 3],
}

pub struct Confirm;

impl EventEmitter<Confirm> for SearchSelect {}

impl SearchSelect {
    pub fn new(placeholder: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = SharedString::from(placeholder);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
        let focus = cx.focus_handle();
        let subscriptions = [
            cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
                InputEvent::Change => {
                    this.reset_selection();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => cx.emit(Confirm),
                _ => {}
            }),
            cx.on_focus_in(&focus, window, |_, window, cx| {
                cx.defer_in(window, |this, window, cx| {
                    if this.is_open(window, cx) {
                        this.reset_input("", window, cx);
                    }
                });
            }),
            cx.on_focus_out(&focus, window, |_, _, window, cx| {
                cx.defer_in(window, |this, window, cx| {
                    if !this.is_open(window, cx) {
                        let display = this.display.clone();
                        this.reset_input(&display, window, cx);
                    }
                });
            }),
        ];
        Self {
            input,
            focus,
            scroll: ScrollHandle::new(),
            selected: None,
            display: String::new(),
            placeholder,
            _subscriptions: subscriptions,
        }
    }

    pub fn is_open(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub fn query(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    pub fn selected_index(&self, initial: usize, count: usize) -> usize {
        self.selected
            .unwrap_or(initial)
            .min(count.saturating_sub(1))
    }

    pub fn set_display(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.display != text {
            self.display = text;
            if !self.is_open(window, cx) {
                self.input.update(cx, |input, cx| {
                    input.set_value(self.display.as_str(), window, cx);
                });
            }
        }
    }

    pub fn set_placeholder(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text = text.into();
        if self.placeholder != text {
            self.placeholder = text.clone();
            self.input.update(cx, |input, cx| {
                input.set_placeholder(text, window, cx);
            });
        }
    }

    fn reset_selection(&mut self) {
        self.selected = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    pub(crate) fn reset_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_selection();
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }
}

pub struct SearchSelectField {
    pub id: &'static str,
    pub label: String,
    pub prefix: AnyElement,
    pub chevron: bool,
    pub enabled: bool,
    pub clear: Option<Button>,
    pub menu: Option<SearchSelectMenu>,
}

pub struct SearchSelectMenu {
    pub rows: Vec<Button>,
    pub selected: usize,
    pub empty: String,
}

impl SearchSelectField {
    pub fn render(
        self,
        state: &Entity<SearchSelect>,
        dismiss_focus: &FocusHandle,
        cx: &App,
    ) -> AnyElement {
        let SearchSelectField {
            id,
            label,
            prefix,
            chevron,
            enabled,
            clear,
            menu,
        } = self;
        let select = state.read(cx);
        let expanded = menu.is_some();
        div()
            .id(id)
            .relative()
            .child(
                div()
                    .track_focus(&select.focus)
                    .relative()
                    .child(Styled::h(
                        field_frame(
                            Input::new(&select.input)
                                .aria_label(label)
                                .prefix(prefix)
                                .when(chevron, |input| {
                                    input.suffix(
                                        icon(IconName::ChevronDown, 12.).text_color(MUTED.rgb()),
                                    )
                                })
                                .gap(px(FIELD_ICON_GAP))
                                .disabled(!enabled)
                                .focus_bordered(false),
                            expanded,
                        )
                        .when(clear.is_some(), |input| input.pr(px(38.))),
                        px(FIELD_HEIGHT),
                    ))
                    .when_some(menu, |field, menu| {
                        let count = menu.rows.len();
                        let selected = menu.selected;
                        let state = state.clone();
                        let dismiss_focus = dismiss_focus.clone();
                        field
                            .capture_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                                if event.keystroke.modifiers.modified() {
                                    return;
                                }
                                match event.keystroke.key.as_str() {
                                    "escape" => dismiss_focus.focus(window, cx),
                                    key @ ("up" | "down")
                                        if count != 0
                                            && state
                                                .read(cx)
                                                .input
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window) =>
                                    {
                                        let step = if key == "up" { -1 } else { 1 };
                                        let next =
                                            selected.saturating_add_signed(step).min(count - 1);
                                        state.update(cx, |select, cx| {
                                            select.selected = Some(next);
                                            select.scroll.scroll_to_item(next);
                                            cx.notify();
                                        });
                                    }
                                    _ => return,
                                }
                                cx.stop_propagation();
                            })
                            .child(choice_popup(
                                id,
                                &select.scroll,
                                menu.rows,
                                Some(menu.empty),
                            ))
                    }),
            )
            .when_some(clear.filter(|_| !expanded), |field, clear| {
                field.child(
                    div()
                        .absolute()
                        .right(px(3.))
                        .top(px(3.))
                        .occlude()
                        .child(clear),
                )
            })
            .into_any_element()
    }
}

pub fn choice_row(id: impl Into<ElementId>, label: String, highlighted: bool) -> Button {
    choice_button(id, label.clone())
        .selected(highlighted)
        .when(highlighted, |row| row.bg(CONTROL.rgb()))
        .child(
            div()
                .w_full()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
}

pub fn choice_button(id: impl Into<ElementId>, label: String) -> Button {
    Button::new(id)
        .ghost()
        .w_full()
        .h(px(OPTION_HEIGHT))
        .flex_shrink_0()
        .px_2()
        .accessibility_label(label)
}

pub fn choice_popup(
    id: &'static str,
    scroll: &ScrollHandle,
    rows: Vec<Button>,
    empty: Option<String>,
) -> impl IntoElement {
    let empty = empty.filter(|_| rows.is_empty());
    let list = div()
        .id("picker-choices")
        .occlude()
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .p_1()
        .pr(px(12.))
        .rounded(px(crate::ui::CONTROL_RADIUS))
        .bg(SURFACE.rgb())
        .shadow_md()
        .border_1()
        .border_color(BORDER.rgb())
        .when_some(empty, |list, empty| {
            list.child(div().px_2().py_2().text_color(MUTED.rgb()).child(empty))
        })
        .children(rows)
        .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Always));
    field_popup_with_height_limit(id, px(LIST_HEIGHT), list)
}
