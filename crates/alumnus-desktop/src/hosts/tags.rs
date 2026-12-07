use std::collections::HashSet;

use alumnus_sync_protocol::{MAX_HOST_TAGS, valid_tag};
use gpui::{
    Entity, FocusHandle, Focusable as _, KeyDownEvent, ScrollHandle, Subscription, Window, div,
    point, prelude::*, px,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{Document, Editor, Hosts, Library, Uuid};
use crate::{
    tr,
    ui::{
        self, ERROR, FIELD_HEIGHT, FIELD_ICON_GAP, MUTED, SELECTED,
        search_select::{choice_popup, choice_row},
    },
};

pub(super) struct TagEditor {
    pub(super) values: Vec<String>,
    input: Entity<InputState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    selected: usize,
    placeholder: gpui::SharedString,
    _subscriptions: [Subscription; 3],
}

struct Choice {
    value: String,
    create: bool,
}

impl TagEditor {
    pub(super) fn new(
        values: Vec<String>,
        draft: Uuid,
        messages: &NativeI18n,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let placeholder: gpui::SharedString = messages.format(&tr!("host_tags")).into();
        let input = cx.new(|cx| {
            let input = InputState::new(window, cx);
            if values.is_empty() {
                input.placeholder(placeholder.clone())
            } else {
                input
            }
        });
        let focus = cx.focus_handle();
        let subscriptions = [
            cx.subscribe_in(
                &input,
                window,
                move |this, _, event, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(tags) = this.tag_editor_mut(draft) {
                            tags.selected = 0;
                            tags.scroll.set_offset(point(px(0.), px(0.)));
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let choice = this
                            .editor
                            .as_ref()
                            .filter(|editor| editor.draft == draft)
                            .and_then(|editor| {
                                let tags = &editor.profile.as_ref()?.tags;
                                let choices = this.tag_choices(editor.library, tags, cx);
                                let selected = tags.selected.min(choices.len().saturating_sub(1));
                                choices.into_iter().nth(selected)
                            });
                        if let Some(choice) = choice {
                            this.add_host_tag(draft, choice.value, window, cx);
                        }
                    }
                    _ => {}
                },
            ),
            cx.on_focus_in(&focus, window, |_, window, cx| {
                cx.defer_in(window, |_, _, cx| cx.notify());
            }),
            cx.on_focus_out(&focus, window, move |_, _, window, cx| {
                cx.defer_in(window, move |this, window, cx| {
                    if let Some(tags) = this.tag_editor_mut(draft)
                        && !tags.focus.contains_focused(window, cx)
                    {
                        tags.input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        cx.notify();
                    }
                });
            }),
        ];
        Self {
            values,
            input,
            focus,
            scroll: ScrollHandle::new(),
            selected: 0,
            placeholder,
            _subscriptions: subscriptions,
        }
    }
}

impl Hosts {
    fn tag_editor_mut(&mut self, draft: Uuid) -> Option<&mut TagEditor> {
        let editor = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)?;
        Some(&mut editor.profile.as_mut()?.tags)
    }

    fn editable_tags(&mut self, draft: Uuid) -> Option<&mut TagEditor> {
        let editor = self.editor.as_ref()?;
        if self.pending || self.delete.is_some() || !self.cloud.can_write(editor.library) {
            return None;
        }
        self.tag_editor_mut(draft)
    }

    fn tag_choices(&self, library: Library, tags: &TagEditor, cx: &gpui::App) -> Vec<Choice> {
        if tags.values.len() >= MAX_HOST_TAGS {
            return Vec::new();
        }
        let input = tags.input.read(cx).value();
        let query = input.trim();
        let needle = query.to_lowercase();
        let already_used = tags.values.iter().any(|tag| tag.to_lowercase() == needle);
        let mut seen: HashSet<_> = tags.values.iter().map(|tag| tag.to_lowercase()).collect();
        let mut choices = self
            .library_documents(library)
            .iter()
            .filter_map(|document| match document {
                Document::Profile { tags, .. } => Some(tags),
                _ => None,
            })
            .flatten()
            .filter(|tag| {
                let normalized = tag.to_lowercase();
                normalized.contains(&needle) && seen.insert(normalized)
            })
            .map(|tag| Choice {
                value: tag.clone(),
                create: false,
            })
            .collect::<Vec<_>>();
        choices.sort_by_cached_key(|choice| {
            let key = choice.value.to_lowercase();
            (key != needle, key)
        });
        if valid_tag(query) && !already_used && !seen.contains(&needle) {
            choices.push(Choice {
                value: query.to_owned(),
                create: true,
            });
        }
        choices
    }

    fn add_host_tag(
        &mut self,
        draft: Uuid,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tags) = self.editable_tags(draft) else {
            return;
        };
        if tags.values.len() >= MAX_HOST_TAGS || !valid_tag(&value) {
            return;
        }
        let normalized = value.to_lowercase();
        if tags
            .values
            .iter()
            .any(|tag| tag.to_lowercase() == normalized)
        {
            return;
        }
        tags.values.push(value);
        tags.selected = 0;
        tags.scroll.set_offset(point(px(0.), px(0.)));
        tags.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_placeholder("", window, cx);
        });
        if tags.values.len() == MAX_HOST_TAGS {
            self.focus.focus(window, cx);
        } else {
            cx.focus_view(&tags.input, window);
        }
        self.schedule_editor_save(cx);
    }

    fn remove_host_tag(
        &mut self,
        draft: Uuid,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tags) = self.editable_tags(draft) else {
            return;
        };
        if index < tags.values.len() {
            tags.values.remove(index);
            tags.selected = 0;
            tags.scroll.set_offset(point(px(0.), px(0.)));
            if tags.values.is_empty() {
                tags.input.update(cx, |input, cx| {
                    input.set_placeholder(tags.placeholder.clone(), window, cx)
                });
            }
            cx.focus_view(&tags.input, window);
            self.schedule_editor_save(cx);
        }
    }

    pub(super) fn host_tags_field(
        &self,
        editor: &Editor,
        tags: &TagEditor,
        writable: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let draft = editor.draft;
        let enabled = writable && !self.pending && self.delete.is_none();
        let focused = enabled && tags.focus.contains_focused(window, cx);
        let choices = if focused {
            self.tag_choices(editor.library, tags, cx)
        } else {
            Vec::new()
        };
        let count = choices.len();
        let input = tags.input.read(cx).value();
        let label = self.text(tr!("host_tags"));
        let full = tags.values.len() >= MAX_HOST_TAGS;
        let invalid = focused && !input.trim().is_empty() && !valid_tag(input.trim());
        let focus_input = tags.input.clone();
        div()
            .relative()
            .child(
                ui::field_frame(div().id("host-tags-field"), focused)
                    .track_focus(&tags.focus)
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(FIELD_ICON_GAP))
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(ui::icon(IconName::Tag, 14.).text_color(MUTED.rgb())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(FIELD_HEIGHT - 2.))
                            .items_center()
                            .flex_wrap()
                            .gap_1()
                            .py_1()
                            .children(tags.values.iter().enumerate().map(|(index, tag)| {
                                div()
                                    .flex()
                                    .min_w_0()
                                    .max_w_full()
                                    .items_center()
                                    .gap_1()
                                    .h(px(22.))
                                    .px_2()
                                    .rounded_full()
                                    .bg(SELECTED.rgb())
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(crate::ui::TEXT_XS))
                                            .child(tag.clone()),
                                    )
                                    .when(enabled, |chip| {
                                        let label =
                                            self.text(tr!("remove_host_tag", tag = tag.as_str()));
                                        chip.child(
                                            Button::new(("remove-host-tag", index))
                                                .ghost()
                                                .size(px(17.))
                                                .px_0()
                                                .icon(ui::icon(IconName::CircleX, 13.))
                                                .accessibility_label(label.clone())
                                                .tooltip(label)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.remove_host_tag(
                                                            draft, index, window, cx,
                                                        );
                                                    },
                                                )),
                                        )
                                    })
                            }))
                            .when(enabled && !full, |field| {
                                field.child(Styled::h(
                                    Input::new(&tags.input)
                                        .appearance(false)
                                        .aria_label(label.clone())
                                        .flex_1()
                                        .min_w(px(60.))
                                        .px_0()
                                        .py_0(),
                                    px(FIELD_HEIGHT - 10.),
                                ))
                            })
                            .when(!enabled && tags.values.is_empty(), |field| {
                                field.child(div().text_color(MUTED.rgb()).child(label))
                            }),
                    )
                    .when(enabled && !full, |field| {
                        field.on_click(move |_, window, cx| {
                            focus_input.read(cx).focus_handle(cx).focus(window, cx);
                        })
                    })
                    .when(focused, |field| {
                        field.capture_key_down(cx.listener(
                            move |this, event: &KeyDownEvent, window, cx| {
                                if event.keystroke.modifiers.modified() {
                                    return;
                                }
                                let Some(tags) = this.tag_editor_mut(draft) else {
                                    return;
                                };
                                match event.keystroke.key.as_str() {
                                    "escape" => this.focus.focus(window, cx),
                                    "up" | "down" if count != 0 => {
                                        let step = if event.keystroke.key == "up" { -1 } else { 1 };
                                        tags.selected = tags
                                            .selected
                                            .min(count.saturating_sub(1))
                                            .saturating_add_signed(step)
                                            .min(count - 1);
                                        tags.scroll.scroll_to_item(tags.selected);
                                        cx.notify();
                                    }
                                    _ => return,
                                }
                                cx.stop_propagation();
                            },
                        ))
                    })
                    .when(count != 0, |field| {
                        let rows = choices
                            .into_iter()
                            .enumerate()
                            .map(|(index, choice)| {
                                let label = if choice.create {
                                    self.text(tr!("create_host_tag", tag = choice.value.as_str()))
                                } else {
                                    choice.value.clone()
                                };
                                choice_row(
                                    ("choose-host-tag", index),
                                    label,
                                    index == tags.selected.min(count.saturating_sub(1)),
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.add_host_tag(draft, choice.value.clone(), window, cx);
                                    },
                                ))
                            })
                            .collect();
                        field.child(div().absolute().inset(px(-1.)).child(choice_popup(
                            "tag-picker-open",
                            &tags.scroll,
                            rows,
                            None,
                        )))
                    }),
            )
            .when(invalid || (full && writable), |field| {
                field.child(
                    div()
                        .mt_1()
                        .text_size(px(crate::ui::TEXT_XS))
                        .text_color((if invalid { ERROR } else { MUTED }).rgb())
                        .child(if invalid {
                            self.text(tr!("tags_invalid"))
                        } else {
                            self.text(tr!("tags_limit", count = MAX_HOST_TAGS as u64))
                        }),
                )
            })
    }
}
