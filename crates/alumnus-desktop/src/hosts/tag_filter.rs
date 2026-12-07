use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use gpui::{
    Anchor, AnyElement, App, Div, Entity, Focusable as _, FontWeight, ScrollHandle, SharedString,
    Subscription, WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    popover::Popover,
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use crate::{
    tr,
    ui::{self, ACCENT, BORDER, CANVAS, MUTED, SURFACE, search_select::choice_button},
};

pub(super) struct TagFilter {
    messages: Rc<NativeI18n>,
    search: Entity<InputState>,
    scroll: ScrollHandle,
    selected: HashSet<String>,
    _search_updates: Subscription,
}

impl TagFilter {
    pub(super) fn new(
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("search_host_tags")))
        });
        let scroll = ScrollHandle::new();
        let search_scroll = scroll.clone();
        let search_updates = cx.subscribe(&search, move |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                search_scroll.set_offset(gpui::Point::default());
                cx.notify();
            }
        });
        Self {
            messages,
            search,
            scroll,
            selected: HashSet::new(),
            _search_updates: search_updates,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        !self.selected.is_empty()
    }

    pub(super) fn matches(&self, tags: &[String]) -> bool {
        super::profile_search::matches_tags(&self.selected, tags)
    }
    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        if self.is_active() {
            self.selected.clear();
            cx.notify();
        }
    }

    pub(super) fn menu(
        filter: &Entity<Self>,
        id: &'static str,
        available: BTreeMap<String, &str>,
        enabled: bool,
        cx: &App,
    ) -> AnyElement {
        let state = filter.read(cx);
        let enabled = enabled && (!available.is_empty() || state.is_active());
        let trigger = ui::icon_button(
            id,
            IconName::Tag,
            state.messages.format(&tr!("filter_hosts_by_tag")),
        )
        .ghost()
        .selected(state.is_active())
        .toggled(state.is_active())
        .when(state.is_active(), |button| button.text_color(ACCENT.rgb()))
        .disabled(!enabled);
        if !enabled {
            return trigger.into_any_element();
        }

        let filter = filter.downgrade();
        let search = state.search.clone();
        let scroll = state.scroll.clone();
        let available = available
            .into_iter()
            .map(|(key, label)| (key, label.to_owned()))
            .collect();
        Popover::new(format!("{id}-tag-filter"))
            .anchor(Anchor::TopRight)
            .offset(px(6.))
            .appearance(false)
            .track_focus(&search.read(cx).focus_handle(cx))
            .trigger(trigger)
            .on_open_change(move |open, window, cx| {
                if *open {
                    scroll.set_offset(gpui::Point::default());
                    search.update(cx, |search, cx| search.set_value("", window, cx));
                }
            })
            .content(move |_, _, cx| {
                let panel = filter
                    .upgrade()
                    .map(|view| view.read(cx).panel(&filter, &available, cx))
                    .unwrap_or_else(div);
                ui::popup_entrance("host-tag-filter-entry", panel, cx)
            })
            .into_any_element()
    }

    fn panel(
        &self,
        filter: &WeakEntity<Self>,
        available: &BTreeMap<String, String>,
        cx: &App,
    ) -> Div {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let empty_label = if available.is_empty() {
            self.messages.format(&tr!("no_host_tags"))
        } else {
            self.messages.format(&tr!("no_matching_host_tags"))
        };
        let rows: Vec<_> = available
            .iter()
            .filter(|(key, _)| key.contains(&query))
            .map(|(key, label)| {
                let checked = self.selected.contains(key);
                let key = key.clone();
                let filter = filter.clone();
                filter_row(key.clone(), label.to_owned(), checked).on_click(move |_, _, cx| {
                    _ = filter.update(cx, |filter, cx| {
                        if !filter.selected.remove(&key) {
                            filter.selected.insert(key.clone());
                        }
                        cx.notify();
                    });
                })
            })
            .collect();
        let empty = rows.is_empty();
        let filter = filter.clone();
        let search_label = self.messages.format(&tr!("search_host_tags"));
        let clear_label = self.messages.format(&tr!("clear_tag_filter"));
        div()
            .flex()
            .flex_col()
            .w(px(200.))
            .p_2()
            .gap_2()
            .rounded(px(crate::ui::SECTION_RADIUS))
            .border_1()
            .border_color(BORDER.rgb())
            .bg(SURFACE.rgb())
            .shadow_md()
            .child(Styled::h(
                Input::new(&self.search)
                    .aria_label(search_label)
                    .prefix(ui::icon(IconName::Search, 14.))
                    .focus_bordered(false)
                    .bg(CANVAS.rgb()),
                px(28.),
            ))
            .child(
                crate::ui::vertical_scroll(div().id("tag-filter-choices"), &self.scroll)
                    .flex()
                    .flex_col()
                    .max_h(px(200.))
                    .when(empty, |list| {
                        list.child(
                            div()
                                .px_2()
                                .py_2()
                                .text_color(MUTED.rgb())
                                .child(empty_label),
                        )
                    })
                    .children(rows),
            )
            .child(div().mx_2().border_t_1().border_color(BORDER.rgb()))
            .child(
                Button::new("clear-host-tag-filter")
                    .ghost()
                    .w_full()
                    .h(px(crate::ui::FIELD_HEIGHT))
                    .px_4()
                    .accessibility_label(clear_label.clone())
                    .disabled(!self.is_active())
                    .child(
                        div()
                            .w_full()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(MUTED.rgb())
                            .child(clear_label),
                    )
                    .on_click(move |_, _, cx| {
                        _ = filter.update(cx, |filter, cx| filter.clear(cx));
                    }),
            )
    }
}

fn filter_row(key: String, label: String, checked: bool) -> Button {
    choice_button(
        SharedString::from(format!("tag-filter-{key}")),
        label.clone(),
    )
    .toggled(checked)
    .child(
        div()
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(px(16.))
                    .rounded_full()
                    .border_1()
                    .border_color((if checked { ui::PRIMARY } else { MUTED }).rgb())
                    .when(checked, |mark| {
                        mark.bg(ui::PRIMARY.rgb())
                            .text_color(ui::PRIMARY_TEXT.rgb())
                            .child(ui::icon(IconName::Check, 11.))
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            ),
    )
}
