use std::sync::Arc;

use alumnus_client_core::{cloud::Authorization, replica::Replica, store::ThemeSyncPreference};
use alumnus_sync_protocol::{
    InterfaceColor, InterfacePalette, InterfacePaletteBase, InterfaceThemeExchange,
    InterfaceThemeSettings,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::*;

#[derive(Default)]
pub(super) struct ThemeSyncWork {
    running: bool,
    requested: bool,
    response: Option<ThemeSyncResponse>,
    published: Option<ThemeSyncPreference>,
}

struct ThemeSyncResponse {
    sync: ThemeSyncPreference,
    settings: Option<InterfaceThemeSettings>,
}

impl ThemeSyncWork {
    pub(super) fn request(&mut self) {
        self.requested = true;
    }

    fn begin(&mut self, saving: bool) -> bool {
        if saving || self.running {
            self.request();
            return false;
        }
        self.requested = false;
        self.running = true;
        true
    }

    fn take_ready(&mut self, saving: bool) -> bool {
        !saving && !self.running && std::mem::take(&mut self.requested)
    }

    fn should_publish(&self, sync: ThemeSyncPreference) -> bool {
        sync.dirty && self.published != Some(sync)
    }

    fn finish(&mut self, sync: ThemeSyncPreference, settings: Option<InterfaceThemeSettings>) {
        self.running = false;
        if sync.dirty && settings.is_some() {
            // A failed local settings write must not republish an acknowledged change.
            self.published = Some(sync);
        }
        self.response = Some(ThemeSyncResponse { sync, settings });
    }

    fn take_response(
        &mut self,
        saving: bool,
        current: Option<ThemeSyncPreference>,
    ) -> Option<ThemeSyncResponse> {
        if saving {
            return None;
        }
        self.response
            .take()
            .filter(|response| Some(response.sync) == current)
    }
}

const COLOR_GROUPS: [&[InterfaceColor]; 3] = [
    &[
        InterfaceColor::Canvas,
        InterfaceColor::Chrome,
        InterfaceColor::Surface,
        InterfaceColor::Control,
        InterfaceColor::Selected,
        InterfaceColor::Border,
    ],
    &[
        InterfaceColor::Text,
        InterfaceColor::Muted,
        InterfaceColor::Accent,
        InterfaceColor::Primary,
        InterfaceColor::PrimaryText,
    ],
    &[
        InterfaceColor::Error,
        InterfaceColor::Warning,
        InterfaceColor::Success,
        InterfaceColor::Info,
    ],
];

impl Appearance {
    pub(super) fn interface_theme_settings(&self, cx: &Context<Self>) -> Div {
        ui::section(self.messages.format(&tr!("interface_appearance")))
            .gap_2()
            .child(self.theme_picker(cx))
            .child(self.theme_sync_picker(cx))
            .when(
                self.preferences.theme == InterfaceTheme::Custom,
                |section| section.child(self.palette_editor(cx)),
            )
            .when(self.error == Some(Setting::ThemeSync), |section| {
                section.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("appearance_theme_save_failed"))),
                )
            })
    }

    fn palette_editor(&self, cx: &Context<Self>) -> Div {
        let default = InterfacePalette::default();
        let palette = self
            .preferences
            .interface_palette
            .as_ref()
            .unwrap_or(&default);
        let disabled = self.pending || self.store.is_none();
        let reset = self.messages.format(&tr!("interface_palette_reset"));
        div()
            .flex()
            .flex_col()
            .child(
                setting_row(self.messages.format(&tr!("interface_palette_base"))).child(
                    div().flex().gap_1().children(
                        [
                            (InterfacePaletteBase::Light, InterfaceTheme::Light),
                            (InterfacePaletteBase::Dark, InterfaceTheme::Dark),
                        ]
                        .map(|(base, theme)| {
                            let selected = palette.base == base;
                            Button::new(("interface-palette-base", base as usize))
                                .when_else(
                                    selected,
                                    |button| button.secondary(),
                                    |button| button.ghost(),
                                )
                                .label(self.theme_label(theme))
                                .disabled(disabled)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_palette(window, cx, |palette| palette.base = base);
                                }))
                        }),
                    ),
                ),
            )
            .children(COLOR_GROUPS.into_iter().map(|group| {
                div()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(ui::DIVIDER.rgb())
                    .py_1()
                    .children(group.iter().copied().map(|slot| {
                        let label = color_label(slot, &self.messages);
                        let accessible = self
                            .messages
                            .format(&tr!("interface_edit_color", color = label.as_str()));
                        let default = default_color(slot, palette.base);
                        setting_row(label).child(self.color_picker(
                            ("interface-color", slot as usize),
                            (accessible, ui::palette_color(slot, palette)),
                            vec![(
                                self.messages.format(&tr!("interface_default_color")),
                                default,
                            )],
                            disabled,
                            move |this, value, window, cx| {
                                this.edit_palette(window, cx, |palette| {
                                    if value == default_color(slot, palette.base) {
                                        palette.colors.remove(&slot);
                                    } else {
                                        palette.colors.insert(slot, value);
                                    }
                                })
                            },
                            cx,
                        ))
                    }))
            }))
            .child(
                div().flex().justify_end().child(
                    Button::new("reset-interface-palette")
                        .ghost()
                        .label(reset)
                        .disabled(disabled || palette.colors.is_empty())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.edit_palette(window, cx, |palette| palette.colors.clear());
                        })),
                ),
            )
    }

    fn edit_palette(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut InterfacePalette),
    ) -> bool {
        if self.pending || self.preferences.theme != InterfaceTheme::Custom {
            return false;
        }
        let mut next = self.preferences.clone();
        edit(
            next.interface_palette
                .get_or_insert_with(InterfacePalette::default),
        );
        if self.preferences.interface_palette != next.interface_palette {
            self.save(next, Setting::Theme, window, cx);
        }
        true
    }

    fn theme_sync_picker(&self, cx: &Context<Self>) -> Div {
        let accounts = self.theme_sync_accounts.clone();
        let selected = self.theme_sync_connection();
        let off = self.messages.format(&tr!("appearance_theme_sync_off"));
        let account = accounts.iter().find(|(id, _)| Some(*id) == selected);
        let connected = account.is_some();
        let selection = account.map(|(_, label)| label.clone()).unwrap_or_else(|| {
            if selected.is_some() {
                self.messages
                    .format(&tr!("appearance_theme_sync_disconnected"))
            } else {
                off.clone()
            }
        });
        let label = self.messages.format(&tr!("appearance_theme_sync"));
        let accessible = self.messages.format(&tr!(
            "appearance_theme_sync_value",
            value = selection.as_str()
        ));
        let help = if accounts.is_empty() {
            self.messages.format(&tr!("appearance_theme_sync_sign_in"))
        } else {
            self.messages
                .format(&tr!("appearance_theme_sync_description"))
        };
        let owner = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(ui::DIVIDER.rgb())
            .child(
                Button::new("interface-theme-sync")
                    .ghost()
                    .w_full()
                    .h(px(ui::FIELD_HEIGHT))
                    .accessibility_label(accessible)
                    .disabled(
                        self.pending
                            || self.store.is_none()
                            || (accounts.is_empty() && selected.is_none()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .w_full()
                            .gap_2()
                            .child(label)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_right()
                                    .text_color(MUTED.rgb())
                                    .child(selection),
                            )
                            .child(ui::icon(IconName::ChevronDown, 12.).text_color(MUTED.rgb())),
                    )
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        std::iter::once((None, &off))
                            .chain(accounts.iter().map(|(id, label)| (Some(*id), label)))
                            .fold(menu.min_w(px(116.)), |menu, (option, label)| {
                                let owner = owner.clone();
                                menu.item(
                                    PopupMenuItem::new(label.clone())
                                        .checked(selected == option)
                                        .on_click(move |_, window, cx| {
                                            let _ = owner.update(cx, |this, cx| {
                                                if this.theme_sync_connection() != option {
                                                    let mut next = this.preferences.clone();
                                                    next.theme_sync = option.map(|connection| {
                                                        ThemeSyncPreference {
                                                            connection,
                                                            change: Uuid::new_v4(),
                                                            dirty: false,
                                                        }
                                                    });
                                                    this.save(next, Setting::ThemeSync, window, cx);
                                                }
                                            });
                                        }),
                                )
                            })
                    }),
            )
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(help),
            )
            .when(connected && self.theme_sync_failed, |row| {
                row.child(
                    div()
                        .text_size(px(ui::TEXT_SM))
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("appearance_theme_sync_failed"))),
                )
            })
    }

    pub(crate) fn theme_sync_connection(&self) -> Option<Uuid> {
        self.preferences.theme_sync.map(|sync| sync.connection)
    }

    pub(super) fn resume_theme_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(ThemeSyncResponse { sync, settings }) = self
            .theme_sync_work
            .take_response(self.pending, self.preferences.theme_sync)
        {
            let failed = settings.is_none();
            if self.theme_sync_failed != failed {
                self.theme_sync_failed = failed;
                cx.notify();
            }
            if let Some(settings) = settings
                && (sync.dirty || self.preferences.interface_theme() != settings)
            {
                let mut next = self.preferences.clone();
                next.theme = settings.theme;
                next.interface_palette = settings.palette;
                next.theme_sync = Some(ThemeSyncPreference {
                    dirty: false,
                    ..sync
                });
                self.save(next, Setting::ThemeSync, window, cx);
            }
        }
        if self.theme_sync_work.take_ready(self.pending) && self.theme_sync_connection().is_some() {
            let owner = self.owner.clone();
            cx.defer(move |cx| {
                let _ = owner.update(cx, |hosts, cx| hosts.sync_interface_theme(None, cx));
            });
        }
    }

    pub(crate) fn sync_interface_theme(
        &mut self,
        authorization: Arc<Mutex<Authorization>>,
        replica: Arc<Replica>,
        cx: &mut Context<Self>,
    ) {
        let (Some(window), Some(sync)) = (self.window, self.preferences.theme_sync) else {
            return;
        };
        if self.store.is_none() || !self.theme_sync_work.begin(self.pending) {
            return;
        }
        let exchange = InterfaceThemeExchange {
            settings: self.preferences.interface_theme(),
            publish: self.theme_sync_work.should_publish(sync),
        };
        let work = self.runtime.spawn(async move {
            authorization
                .lock()
                .await
                .exchange_interface_theme(&replica, &exchange)
                .await
        });
        cx.spawn(async move |owner, cx| {
            let response = work.await.ok().flatten();
            let _ = window.update(cx, |_, window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    this.theme_sync_work.finish(sync, response);
                    this.resume_theme_sync(window, cx);
                });
            });
        })
        .detach();
    }
}

fn default_color(slot: InterfaceColor, base: InterfacePaletteBase) -> u32 {
    ui::palette_color(
        slot,
        &InterfacePalette {
            base,
            ..Default::default()
        },
    )
}

fn color_label(slot: InterfaceColor, messages: &NativeI18n) -> String {
    match slot {
        InterfaceColor::Canvas => messages.format(&tr!("interface_color_canvas")),
        InterfaceColor::Chrome => messages.format(&tr!("interface_color_chrome")),
        InterfaceColor::Surface => messages.format(&tr!("interface_color_surface")),
        InterfaceColor::Control => messages.format(&tr!("interface_color_control")),
        InterfaceColor::Selected => messages.format(&tr!("interface_color_selected")),
        InterfaceColor::Border => messages.format(&tr!("interface_color_border")),
        InterfaceColor::Text => messages.format(&tr!("interface_color_text")),
        InterfaceColor::Muted => messages.format(&tr!("interface_color_muted")),
        InterfaceColor::Accent => messages.format(&tr!("interface_color_accent")),
        InterfaceColor::Primary => messages.format(&tr!("interface_color_primary")),
        InterfaceColor::PrimaryText => messages.format(&tr!("interface_color_primary_text")),
        InterfaceColor::Error => messages.format(&tr!("keyword_error")),
        InterfaceColor::Warning => messages.format(&tr!("keyword_warning")),
        InterfaceColor::Success => messages.format(&tr!("interface_color_success")),
        InterfaceColor::Info => messages.format(&tr!("keyword_info")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirty_theme() -> ThemeSyncPreference {
        ThemeSyncPreference {
            connection: Uuid::new_v4(),
            change: Uuid::new_v4(),
            dirty: true,
        }
    }

    #[test]
    fn requests_during_sync_are_coalesced_into_one_follow_up() {
        let mut work = ThemeSyncWork::default();
        assert!(work.begin(false));
        assert!(!work.begin(false));
        assert!(!work.begin(false));
        assert!(!work.take_ready(false));
        work.finish(dirty_theme(), None);
        assert!(work.take_ready(false));
        assert!(!work.take_ready(false));
    }

    #[test]
    fn an_acknowledged_theme_waits_for_the_current_save_without_republishing() {
        let mut work = ThemeSyncWork::default();
        let sync = dirty_theme();
        let settings = InterfaceThemeSettings {
            theme: InterfaceTheme::Dark,
            palette: None,
        };
        assert!(work.begin(false));
        assert!(work.should_publish(sync));
        work.finish(sync, Some(settings.clone()));
        assert!(work.take_response(true, Some(sync)).is_none());
        assert_eq!(
            work.take_response(false, Some(sync)).unwrap().settings,
            Some(settings)
        );
        assert!(!work.should_publish(sync));
        assert!(!work.take_ready(false));
    }

    #[test]
    fn a_newer_theme_is_published_even_if_an_older_change_was_acknowledged() {
        let mut work = ThemeSyncWork::default();
        let sync = dirty_theme();
        let newer = ThemeSyncPreference {
            change: Uuid::new_v4(),
            ..sync
        };
        assert!(work.begin(false));
        work.request();
        work.finish(sync, Some(InterfaceThemeSettings::default()));
        assert!(work.take_response(false, Some(newer)).is_none());
        assert!(work.take_ready(false));
        assert!(work.should_publish(newer));
    }
}
