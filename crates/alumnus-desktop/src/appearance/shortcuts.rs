use gpui::{
    Anchor, App, Div, FocusHandle, FontWeight, Keystroke, OperatingSystem, Role, Subscription,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::DropdownMenu as _,
};
use gpui_kit_assets::IconName;

use super::{Appearance, Setting, SettingsPage};
use crate::{
    shortcuts::{self, Shortcut},
    tr, ui,
};

pub(super) struct ShortcutEditor {
    focus: FocusHandle,
    selected: Option<Shortcut>,
    previous_focus: Option<FocusHandle>,
    conflict: Option<Shortcut>,
    invalid: bool,
    _capture: Subscription,
}

impl ShortcutEditor {
    pub(super) fn new(cx: &mut Context<Appearance>) -> Self {
        let focus = cx.focus_handle();
        let target = cx.weak_entity();
        let capture_focus = focus.clone();
        let capture = cx.intercept_keystrokes(move |event, window, cx| {
            if capture_focus.is_focused(window) {
                cx.stop_propagation();
                let _ = target.update(cx, |settings, cx| {
                    settings.capture_shortcut(event.keystroke.clone(), window, cx)
                });
            }
        });
        Self {
            focus,
            selected: None,
            previous_focus: None,
            conflict: None,
            invalid: false,
            _capture: capture,
        }
    }

    fn begin(&mut self, shortcut: Shortcut, window: &mut Window, cx: &mut App) {
        if !self.focus.is_focused(window) {
            self.previous_focus = window.focused(cx);
        }
        self.selected = Some(shortcut);
        self.conflict = None;
        self.invalid = false;
        self.focus.focus(window, cx);
    }

    pub(super) fn cancel(&mut self, window: &mut Window, cx: &mut App) {
        self.selected = None;
        self.conflict = None;
        self.invalid = false;
        if let Some(previous) = self.previous_focus.take()
            && self.focus.is_focused(window)
        {
            previous.focus(window, cx);
        }
    }
}

impl Appearance {
    fn capture_shortcut(&mut self, key: Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shortcut) = self.shortcut_editor.selected else {
            return;
        };
        if self.page != SettingsPage::Shortcuts
            || self.pending
            || !self.preferences.shortcuts.enabled
        {
            return;
        }
        let os = cx.platform_info().os;
        let unmodified = !key.modifiers.modified();
        let binding = match key.key.as_str() {
            "escape" if unmodified => {
                self.shortcut_editor.cancel(window, cx);
                cx.notify();
                return;
            }
            "backspace" | "delete" if unmodified => None,
            _ if key.is_modifier_key() || key.key == "capslock" => return,
            _ => {
                // Windows reports shifted punctuation as a symbol without the Shift modifier.
                let mapped = cx.keyboard_mapper().map_key_equivalent(key, false);
                let key = Keystroke {
                    key: mapped.key().to_owned(),
                    modifiers: *mapped.modifiers(),
                    key_char: None,
                };
                let Some(key) = shortcut.normalize(key) else {
                    self.shortcut_editor.invalid = true;
                    self.shortcut_editor.conflict = None;
                    cx.notify();
                    return;
                };
                if let Some(conflict) = shortcut.conflict(&key, &self.preferences.shortcuts, os) {
                    self.shortcut_editor.conflict = Some(conflict);
                    self.shortcut_editor.invalid = false;
                    cx.notify();
                    return;
                }
                Some(key)
            }
        };
        self.shortcut_editor.cancel(window, cx);
        let mut next = self.preferences.clone();
        shortcut.set(binding, &mut next.shortcuts, os);
        self.save(next, Setting::Shortcuts, window, cx);
    }

    fn set_shortcuts_enabled(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preferences.shortcuts.enabled == enabled {
            return;
        }
        self.shortcut_editor.cancel(window, cx);
        let mut next = self.preferences.clone();
        next.shortcuts.enabled = enabled;
        self.save(next, Setting::Shortcuts, window, cx);
    }

    pub(super) fn shortcut_settings(&self, window: &Window, cx: &Context<Self>) -> Div {
        let os = cx.platform_info().os;
        let key_width = if window.viewport_size().width < px(900.) {
            154.
        } else {
            210.
        };
        let enabled = self.preferences.shortcuts.enabled;
        let unavailable = self.pending || self.store.is_none();
        let preset = if os == OperatingSystem::Mac {
            self.messages.format(&tr!("shortcut_mac"))
        } else {
            self.messages.format(&tr!("shortcut_pc"))
        };
        let disabled = self.messages.format(&tr!("shortcut_disabled"));
        let owner = cx.weak_entity();
        let active_preset = if enabled {
            preset.clone()
        } else {
            disabled.clone()
        };
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .max_w(px(820.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .mb_3()
                    .child(
                        ui::field_frame(Button::new("shortcut-preset").ghost(), false)
                            .w(px(210.))
                            .h(px(ui::FIELD_HEIGHT))
                            .min_w_0()
                            .accessibility_label(active_preset.clone())
                            .disabled(unavailable)
                            .child(
                                div()
                                    .flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(div().min_w_0().truncate().child(active_preset))
                                    .child(ui::icon(IconName::ChevronDown, 14.)),
                            )
                            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                                [(false, &disabled), (true, &preset)].into_iter().fold(
                                    menu.min_w(px(210.)),
                                    |menu, (activate, label)| {
                                        let owner = owner.clone();
                                        menu.item(
                                            gpui_component::menu::PopupMenuItem::new(label.clone())
                                                .checked(activate == enabled)
                                                .on_click(move |_, window, cx| {
                                                    let _ = owner.update(cx, |settings, cx| {
                                                        settings.set_shortcuts_enabled(
                                                            activate, window, cx,
                                                        )
                                                    });
                                                }),
                                        )
                                    },
                                )
                            }),
                    )
                    .child(
                        Button::new("reset-shortcuts")
                            .ghost()
                            .h(px(30.))
                            .label(self.messages.format(&tr!("shortcuts_reset")))
                            .disabled(unavailable || self.preferences.shortcuts.bindings.is_empty())
                            .on_click(cx.listener(|settings, _, window, cx| {
                                let messages = settings.messages.clone();
                                ui::confirmation_dialog::confirm_action(
                                    window,
                                    cx,
                                    messages.clone(),
                                    ui::confirmation_dialog::Confirmation {
                                        title: messages.format(&tr!("shortcuts_reset")),
                                        description: messages
                                            .format(&tr!("shortcuts_confirm_reset")),
                                        action_id: "confirm-reset-shortcuts",
                                        action_label: messages.format(&tr!("shortcuts_reset")),
                                        enabled: true,
                                        destructive: true,
                                    },
                                    |settings, window, cx| {
                                        settings.shortcut_editor.cancel(window, cx);
                                        let mut next = settings.preferences.clone();
                                        next.shortcuts.bindings.clear();
                                        settings.save(next, Setting::Shortcuts, window, cx);
                                    },
                                );
                            })),
                    ),
            )
            .when(
                self.load_failed || self.error == Some(Setting::Shortcuts),
                |page| {
                    page.child(div().px_2().py_2().text_color(ui::ERROR.rgb()).child(
                        if self.load_failed {
                            self.messages.format(&tr!("appearance_load_failed"))
                        } else {
                            self.messages.format(&tr!("shortcuts_save_failed"))
                        },
                    ))
                },
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_2()
                    .h(px(32.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        div()
                            .w(px(key_width))
                            .flex_shrink_0()
                            .child(self.messages.format(&tr!("shortcut_label"))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.messages.format(&tr!("shortcut_action"))),
                    ),
            )
            .children(
                Shortcut::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, shortcut)| {
                        self.shortcut_row(index, shortcut, key_width, os, window, cx)
                    }),
            )
    }

    fn shortcut_row(
        &self,
        index: usize,
        shortcut: Shortcut,
        key_width: f32,
        os: OperatingSystem,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let label = shortcut.label(&self.messages);
        let enabled = self.preferences.shortcuts.enabled;
        let editing = self.shortcut_editor.selected == Some(shortcut)
            && self.shortcut_editor.focus.is_focused(window);
        let key = shortcut.current(&self.preferences.shortcuts, os);
        let text = key
            .as_ref()
            .map(|key| shortcuts::key_labels(shortcut, key, os));
        let feedback = if editing {
            if let Some(action) = self.shortcut_editor.conflict {
                let action = action.label(&self.messages);
                Some((
                    self.messages
                        .format(&tr!("shortcut_conflict", action = action.as_str())),
                    true,
                ))
            } else if self.shortcut_editor.invalid {
                Some((self.messages.format(&tr!("shortcut_invalid")), true))
            } else {
                Some((self.messages.format(&tr!("shortcut_capture_help")), false))
            }
        } else {
            None
        };
        let keys = || {
            if enabled && let Some(keys) = &text {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .children(keys.iter().map(|key| {
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_w(px(23.))
                            .h(px(22.))
                            .px_1()
                            .rounded(px(4.))
                            .bg(ui::SELECTED.rgb())
                            .text_size(px(ui::TEXT_XS))
                            .text_color(ui::TEXT.rgb())
                            .child(key.clone())
                    }))
                    .into_any_element()
            } else {
                div()
                    .text_color(ui::MUTED.rgb())
                    .child(self.messages.format(&tr!("shortcut_disabled")))
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .when(editing, |row| row.bg(ui::SURFACE.rgb()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(40.))
                    .px_2()
                    .text_size(px(ui::TEXT_SM))
                    .child(div().w(px(key_width)).flex_shrink_0().child(if editing {
                        div()
                            .id(("shortcut-capture", index))
                            .role(Role::Group)
                            .aria_label(label.clone())
                            .track_focus(&self.shortcut_editor.focus)
                            .flex()
                            .items_center()
                            .h(px(28.))
                            .w(px(key_width - 14.))
                            .border_b_1()
                            .border_color(ui::ACCENT.rgb())
                            .child(keys())
                            .into_any_element()
                    } else {
                        Button::new(("shortcut-edit", index))
                            .ghost()
                            .w(px(key_width - 12.))
                            .h(px(32.))
                            .px_0()
                            .accessibility_label(label.clone())
                            .disabled(!enabled || self.pending || self.store.is_none())
                            .child(div().w_full().flex().items_center().child(keys()))
                            .on_click(cx.listener(move |settings, _, window, cx| {
                                settings.shortcut_editor.begin(shortcut, window, cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui::MUTED.rgb())
                            .child(label),
                    ),
            )
            .children(feedback.map(|(text, error)| {
                div()
                    .id("shortcut-feedback")
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .px_2()
                    .pb_2()
                    .text_size(px(ui::TEXT_XS))
                    .text_color((if error { ui::ERROR } else { ui::MUTED }).rgb())
                    .child(text)
            }))
    }
}
