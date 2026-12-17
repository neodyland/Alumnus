use super::*;

#[derive(Clone)]
pub(super) struct FontChoice {
    pub(super) label: SharedString,
    pub(super) family: Option<SharedString>,
}

impl SelectItem for FontChoice {
    type Value = Option<SharedString>;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        Some(self.sample().into_any_element())
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.sample()
    }

    fn value(&self) -> &Self::Value {
        &self.family
    }
}

impl FontChoice {
    pub(super) fn sample(&self) -> Div {
        div()
            .min_w_0()
            .truncate()
            .when_some(self.family.clone(), |label, family| {
                label.font_family(family)
            })
            .child(self.label.clone())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum FontKind {
    Interface,
    Terminal,
}

impl FontKind {
    pub(super) fn apply(self, family: Option<SharedString>, cx: &mut App) {
        match self {
            Self::Interface => Theme::update(cx, |theme| {
                theme.font_family = family.unwrap_or_else(|| ".SystemUIFont".into());
            }),
            Self::Terminal => {
                cx.set_global(TerminalFont(family));
                cx.refresh_windows();
            }
        }
    }
}

pub(super) type FontSelect = SelectState<SearchableVec<FontChoice>>;

pub(super) struct FontSetting {
    pub(super) select: Entity<FontSelect>,
    pub(super) _subscription: Subscription,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Setting {
    Font(FontKind),
    Theme,
    ThemeSync,
    LibrarySort,
    Motion,
    Terminal,
    TerminalAppearance,
    KeywordHighlighting,
    DetectOs,
    LocalTerminalPath,
    TerminalNumber(TerminalNumber),
    PostQuantumKeyExchange,
    SessionLogs,
    Shortcuts,
}

pub(super) struct ActiveTerminalPreferences(TerminalPreferences);
impl Global for ActiveTerminalPreferences {}

pub(crate) fn terminal_preferences(cx: &App) -> TerminalPreferences {
    cx.try_global::<ActiveTerminalPreferences>()
        .map(|settings| settings.0)
        .unwrap_or_default()
}

pub struct Appearance {
    pub(super) messages: Rc<NativeI18n>,
    pub(super) runtime: Handle,
    pub(super) store: Option<Store>,
    pub(super) fonts: Option<[FontSetting; 2]>,
    pub(super) local_shell: Option<super::local_terminal::ShellSetting>,
    pub(super) log_retention: Option<super::data::Retention>,
    pub(super) terminal_numbers: Option<[NumberSetting; 2]>,
    pub(super) preferences: AppearancePreferences,
    pub(super) pending: bool,
    pub(super) error: Option<Setting>,
    pub(super) load_failed: bool,
    pub(super) page: SettingsPage,
    pub(super) scroll: [gpui::ScrollHandle; 4],
    pub(super) shortcut_editor: ShortcutEditor,
    pub(super) owner: gpui::WeakEntity<crate::hosts::Hosts>,
    pub(super) data_reset_blocked: bool,
    pub(super) window: Option<gpui::AnyWindowHandle>,
    pub(super) theme_sync_work: super::interface_theme::ThemeSyncWork,
    pub(super) theme_sync_failed: bool,
    pub(super) theme_sync_accounts: Vec<(uuid::Uuid, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsPage {
    General,
    Shortcuts,
    Data,
    About,
}

impl Appearance {
    pub fn new(
        runtime: Handle,
        messages: Rc<NativeI18n>,
        owner: gpui::WeakEntity<crate::hosts::Hosts>,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Some(hosts) = owner.upgrade() {
            cx.observe(&hosts, |this, hosts, cx| {
                let accounts = hosts.read(cx).theme_sync_accounts();
                if this.theme_sync_accounts != accounts {
                    this.theme_sync_accounts = accounts;
                    cx.notify();
                }
            })
            .detach();
        }
        Self {
            messages,
            runtime,
            store: None,
            fonts: None,
            local_shell: None,
            terminal_numbers: None,
            log_retention: None,
            preferences: AppearancePreferences::default(),
            pending: true,
            error: None,
            load_failed: false,
            page: SettingsPage::General,
            scroll: std::array::from_fn(|_| gpui::ScrollHandle::new()),
            shortcut_editor: ShortcutEditor::new(cx),
            owner,
            data_reset_blocked: false,
            window: None,
            theme_sync_work: Default::default(),
            theme_sync_failed: false,
            theme_sync_accounts: Vec::new(),
        }
    }

    pub fn load(&mut self, store: Option<Store>, window: &Window, cx: &mut Context<Self>) {
        self.window = Some(window.window_handle());
        let Some(store) = store else {
            self.pending = false;
            self.load_failed = true;
            cx.notify();
            return;
        };
        let text_system = cx.text_system().clone();
        let fonts = self
            .runtime
            .spawn_blocking(move || available_fonts(&text_system));
        let database = store.clone();
        let preferences = self
            .runtime
            .spawn(async move { database.appearance().await });
        cx.spawn_in(window, async move |this, cx| {
            let preferences = preferences.await;
            let loaded = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                if let Ok(Ok(preferences)) = preferences {
                    this.preferences = preferences;
                    this.store = Some(store);
                    this.local_shell = Some(super::local_terminal::ShellSetting::new(
                        this.preferences.local_terminal_path.as_deref(),
                        window,
                        cx,
                    ));
                    this.log_retention = Some(super::data::Retention::new(
                        this.preferences.terminal.session_log_days,
                        window,
                        cx,
                    ));
                    this.terminal_numbers = Some(TerminalNumber::ALL.map(|field| {
                        NumberSetting::new(field, this.preferences.terminal, window, cx)
                    }));
                    this.apply(Setting::Motion, window, cx);
                    this.apply(Setting::Theme, window, cx);
                    this.apply(Setting::Terminal, window, cx);
                    this.apply(Setting::Shortcuts, window, cx);
                    this.apply(Setting::Font(FontKind::Interface), window, cx);
                    this.apply(Setting::Font(FontKind::Terminal), window, cx);
                } else {
                    this.load_failed = true;
                }
                cx.notify();
                this.store.is_some()
            });
            if !matches!(loaded, Ok(true)) {
                return;
            }
            let fonts = fonts.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if let Ok([interface, terminal]) = fonts {
                    let default = SharedString::from(this.messages.format(&tr!("system_font")));
                    this.fonts = Some([
                        FontSetting::new(
                            FontKind::Interface,
                            default.clone(),
                            interface,
                            window,
                            cx,
                        ),
                        FontSetting::new(FontKind::Terminal, default, terminal, window, cx),
                    ]);
                    this.apply(Setting::Font(FontKind::Interface), window, cx);
                    this.apply(Setting::Font(FontKind::Terminal), window, cx);
                } else {
                    this.load_failed = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply(&self, setting: Setting, window: &mut Window, cx: &mut Context<Self>) {
        match setting {
            Setting::Theme | Setting::ThemeSync => {
                ui::set_theme_preference(self.preferences.interface_theme(), window, cx);
            }
            Setting::Motion => cx.set_reduce_motion(self.preferences.reduce_motion),
            Setting::LibrarySort => cx.refresh_windows(),
            Setting::LocalTerminalPath => {
                if self.error == Some(setting)
                    && let Some(shell) = &self.local_shell
                    && shell.autosave.is_none()
                {
                    shell.set_path(self.preferences.local_terminal_path.as_deref(), window, cx);
                }
            }
            Setting::Shortcuts => crate::shortcuts::install(&self.preferences.shortcuts, cx),
            Setting::Terminal
            | Setting::TerminalAppearance
            | Setting::KeywordHighlighting
            | Setting::DetectOs
            | Setting::TerminalNumber(_)
            | Setting::SessionLogs
            | Setting::PostQuantumKeyExchange => {
                crate::session_logs::set_retention(self.preferences.terminal.session_log_days, cx);
                cx.set_global(ActiveTerminalPreferences(self.preferences.terminal));
                cx.refresh_windows();
            }
            Setting::Font(kind) => {
                let (index, family) = match kind {
                    FontKind::Interface => (0, &self.preferences.interface_font),
                    FontKind::Terminal => (1, &self.preferences.terminal_font),
                };
                let family = family.as_deref().map(SharedString::from);
                if let Some(fonts) = &self.fonts {
                    fonts[index].select.update(cx, |select, cx| {
                        select.set_selected_value(&family, window, cx)
                    });
                }
                kind.apply(family, cx);
            }
        }
    }

    pub(super) fn save(
        &mut self,
        mut next: AppearancePreferences,
        setting: Setting,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store.clone().filter(|_| !self.pending) else {
            return;
        };
        if setting == Setting::Theme
            && let Some(sync) = &mut next.theme_sync
        {
            sync.change = uuid::Uuid::new_v4();
            sync.dirty = true;
        }
        let sync_changed = next.theme_sync.map(|sync| sync.connection)
            != self.preferences.theme_sync.map(|sync| sync.connection);
        let sync_after_save =
            next.theme_sync.is_some() && (setting == Setting::Theme || sync_changed);
        self.pending = true;
        self.error = None;
        let save = self.runtime.spawn(async move {
            store.set_appearance(&next).await?;
            Ok::<_, alumnus_client_core::store::StoreError>(next)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = save.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.pending = false;
                if let Ok(Ok(preferences)) = result {
                    this.preferences = preferences;
                    if sync_changed {
                        this.theme_sync_failed = false;
                    }
                    if sync_after_save {
                        this.theme_sync_work.request();
                    }
                } else {
                    this.error = Some(setting);
                }
                this.apply(setting, window, cx);
                this.resume_theme_sync(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn terminal_picker(&self, cx: &App) -> impl IntoElement {
        self.font_picker(
            FontKind::Terminal,
            self.messages.format(&tr!("terminal_font")),
            cx,
        )
    }

    pub fn saving(&self) -> bool {
        self.store.is_some()
            && (!self.local_terminal_ready()
                || self
                    .terminal_numbers
                    .iter()
                    .flatten()
                    .any(|setting| setting.autosave.is_some()))
    }

    pub fn has_save_error(&self) -> bool {
        self.error.is_some()
    }

    pub(super) fn font_picker(&self, kind: FontKind, label: String, cx: &App) -> Div {
        div()
            .when(self.fonts.is_none() && !self.load_failed, |section| {
                section.child(ui::loading(
                    self.messages.format(&tr!("appearance_loading")),
                    cx,
                ))
            })
            .when_some(self.fonts.as_ref(), |section, fonts| {
                let index = if kind == FontKind::Interface { 0 } else { 1 };
                section.child(
                    Select::new(&fonts[index].select)
                        .w_full()
                        .max_w(px(400.))
                        .disabled(self.pending)
                        .accessibility_label(label)
                        .search_placeholder(self.messages.format(&tr!("search_fonts"))),
                )
            })
            .when(self.load_failed, |section| {
                section.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("appearance_load_failed"))),
                )
            })
            .when(self.error == Some(Setting::Font(kind)), |section| {
                section.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("font_save_failed"))),
                )
            })
    }

    pub(super) fn motion_setting(&self, cx: &Context<Self>) -> Div {
        let label = self.messages.format(&tr!("reduce_motion"));
        ui::section_surface()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label.clone()))
                    .child(
                        Switch::new("reduce-motion")
                            .accessibility_label(label)
                            .checked(cx.reduce_motion())
                            .disabled(self.store.is_none() || self.pending)
                            .on_change(cx.listener(|this, &reduce: &bool, window, cx| {
                                let mut next = this.preferences.clone();
                                next.reduce_motion = reduce;
                                this.save(next, Setting::Motion, window, cx);
                            })),
                    ),
            )
            .when(self.error == Some(Setting::Motion), |panel| {
                panel.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("reduce_motion_save_failed"))),
                )
            })
    }

    pub(super) fn terminal_appearance(&self, window: &Window, cx: &Context<Self>) -> Div {
        let settings = self.preferences.terminal;
        let disabled = self.store.is_none() || self.pending;
        ui::section(self.messages.format(&tr!("terminal_appearance")))
            .child(
                div().text_color(MUTED.rgb()).child(
                    self.messages
                        .format(&tr!("terminal_appearance_description")),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.messages.format(&tr!("terminal_font")))
                    .child(self.terminal_picker(cx)),
            )
            .child(
                setting_row(self.messages.format(&tr!("terminal_text_size"))).child(
                    font_size_stepper(
                        settings.font_size,
                        disabled,
                        &self.messages,
                        |this: &mut Self, step, window, cx| {
                            let mut next = this.preferences.clone();
                            next.terminal.font_size = TerminalPreferences::adjusted_font_size(
                                next.terminal.font_size,
                                step,
                            );
                            this.save(next, Setting::TerminalAppearance, window, cx);
                        },
                        cx,
                    ),
                ),
            )
            .child(div().border_t_1().border_color(ui::DIVIDER.rgb()))
            .child(self.messages.format(&tr!("default_terminal_theme")))
            .child(
                div()
                    .grid()
                    .grid_cols(if window.viewport_size().width < px(760.) {
                        1
                    } else {
                        2
                    })
                    .gap_2()
                    .children(THEMES.map(|theme| {
                        theme_button(theme, theme == settings.theme, &self.messages)
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.preferences.terminal.theme != theme {
                                    let mut next = this.preferences.clone();
                                    next.terminal.theme = theme;
                                    this.save(next, Setting::TerminalAppearance, window, cx);
                                }
                            }))
                    })),
            )
            .when(self.error == Some(Setting::TerminalAppearance), |section| {
                section.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("terminal_settings_save_failed"))),
                )
            })
    }

    fn terminal_choice<T: Copy + Eq + 'static, const N: usize>(
        &self,
        id: &'static str,
        label: String,
        options: [T; N],
        field: fn(&mut TerminalPreferences) -> &mut T,
        display: impl Fn(T) -> SharedString,
        cx: &Context<Self>,
    ) -> Div {
        let mut settings = self.preferences.terminal;
        let selected = *field(&mut settings);
        let choices = options.map(|value| (value, display(value)));
        let target = cx.entity().downgrade();
        setting_row(label.clone()).child(
            Button::new(id)
                .ghost()
                .h(px(ui::BUTTON_HEIGHT))
                .accessibility_label(label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(display(selected))
                        .child(ui::icon(IconName::ChevronDown, 13.)),
                )
                .disabled(self.store.is_none() || self.pending)
                .dropdown_menu(move |menu, _, _| {
                    choices
                        .iter()
                        .fold(menu.min_w(px(148.)), |menu, (option, name)| {
                            let option = *option;
                            let target = target.clone();
                            menu.item(
                                PopupMenuItem::new(name.clone())
                                    .checked(option == selected)
                                    .on_click(move |_, window, cx| {
                                        let _ = target.update(cx, |this, cx| {
                                            let mut next = this.preferences.clone();
                                            let current = field(&mut next.terminal);
                                            if *current != option {
                                                *current = option;
                                                this.save(next, Setting::Terminal, window, cx);
                                            }
                                        });
                                    }),
                            )
                        })
                }),
        )
    }

    pub(super) fn terminal_settings(&self, cx: &Context<Self>) -> Div {
        let settings = self.preferences.terminal;
        let disabled = self.store.is_none() || self.pending;
        ui::section(self.messages.format(&tr!("terminal_settings")))
            .gap_1()
            .children(
                [
                    (
                        "autoreconnect",
                        self.messages.format(&tr!("terminal_autoreconnect")),
                        settings.autoreconnect,
                        (|preferences: &mut TerminalPreferences| &mut preferences.autoreconnect)
                            as fn(&mut TerminalPreferences) -> &mut bool,
                    ),
                    (
                        "copy-on-selection",
                        self.messages.format(&tr!("terminal_copy_on_selection")),
                        settings.copy_on_selection,
                        |preferences| &mut preferences.copy_on_selection,
                    ),
                    (
                        "allow-osc52-copy",
                        self.messages.format(&tr!("terminal_allow_osc52_copy")),
                        settings.allow_osc52_copy,
                        |preferences| &mut preferences.allow_osc52_copy,
                    ),
                    (
                        "terminal-bell",
                        self.messages.format(&tr!("terminal_bell_sound")),
                        settings.bell_sound,
                        |preferences| &mut preferences.bell_sound,
                    ),
                    (
                        "bright-bold",
                        self.messages.format(&tr!("terminal_bright_bold")),
                        settings.bright_bold,
                        |preferences| &mut preferences.bright_bold,
                    ),
                    (
                        "clear-snippet-inputs-on-success",
                        self.messages
                            .format(&tr!("terminal_clear_snippet_inputs_on_success")),
                        settings.clear_snippet_inputs_on_success,
                        |preferences| &mut preferences.clear_snippet_inputs_on_success,
                    ),
                ]
                .into_iter()
                .map(|(id, label, checked, field)| {
                    setting_row(label.clone()).child(
                        Switch::new(id)
                            .accessibility_label(label)
                            .disabled(disabled)
                            .checked(checked)
                            .on_change(cx.listener(move |this, &checked: &bool, window, cx| {
                                let mut next = this.preferences.clone();
                                *field(&mut next.terminal) = checked;
                                this.save(next, Setting::Terminal, window, cx);
                            })),
                    )
                }),
            )
            .child(self.terminal_choice(
                "terminal-emulation-type",
                self.messages.format(&tr!("terminal_emulation_type")),
                TerminalType::ALL,
                |prefs| &mut prefs.emulation,
                |value| value.as_str().into(),
                cx,
            ))
            .child(self.terminal_choice(
                "terminal-colorterm",
                self.messages.format(&tr!("terminal_colorterm")),
                ColorTerm::ALL,
                |prefs| &mut prefs.colorterm,
                |value| {
                    match value.as_str() {
                        Some(value) => value.into(),
                        None => self
                            .messages
                            .format(&tr!("terminal_colorterm_disabled"))
                            .into(),
                    }
                },
                cx,
            ))
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.messages.format(&tr!("terminal_colorterm_description"))),
            )
            .when(self.error == Some(Setting::Terminal), |section| {
                section.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("terminal_settings_save_failed"))),
                )
            })
    }
}

pub(super) fn setting_row(label: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .min_h(px(35.))
        .child(div().flex_1().min_w_0().child(label))
}

impl FontSetting {
    pub(super) fn new(
        kind: FontKind,
        default: SharedString,
        fonts: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Appearance>,
    ) -> Self {
        let choices = std::iter::once(FontChoice {
            label: default,
            family: None,
        })
        .chain(fonts.into_iter().map(|name| {
            let name = SharedString::from(name);
            FontChoice {
                label: name.clone(),
                family: Some(name),
            }
        }))
        .collect::<Vec<_>>();
        let select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(choices),
                Some(IndexPath::default().row(0)),
                window,
                cx,
            )
            .searchable(true)
        });
        let subscription = cx.subscribe_in(&select, window, move |this, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(family)) = event {
                let mut next = this.preferences.clone();
                let family = family.as_ref().map(ToString::to_string);
                match kind {
                    FontKind::Interface => next.interface_font = family,
                    FontKind::Terminal => next.terminal_font = family,
                }
                this.save(next, Setting::Font(kind), window, cx);
            }
        });
        Self {
            select,
            _subscription: subscription,
        }
    }
}

impl Appearance {
    pub(super) fn theme_label(&self, theme: InterfaceTheme) -> String {
        match theme {
            InterfaceTheme::Auto => self.messages.format(&tr!("appearance_theme_auto")),
            InterfaceTheme::Light => self.messages.format(&tr!("appearance_theme_light")),
            InterfaceTheme::Dark => self.messages.format(&tr!("appearance_theme_dark")),
            InterfaceTheme::Custom => self.messages.format(&tr!("appearance_theme_custom")),
        }
    }

    pub(super) fn theme_picker(&self, cx: &Context<Self>) -> Div {
        let choices = [
            InterfaceTheme::Auto,
            InterfaceTheme::Light,
            InterfaceTheme::Dark,
            InterfaceTheme::Custom,
        ]
        .map(|option| (option, self.theme_label(option)));
        let theme = self.preferences.theme;
        let selected = self.theme_label(theme);
        let label = self.messages.format(&tr!("appearance_theme"));
        let accessible = self
            .messages
            .format(&tr!("appearance_theme_value", value = selected.as_str()));
        let owner = cx.weak_entity();
        div()
            .child(
                Button::new("interface-theme")
                    .ghost()
                    .w_full()
                    .h(px(ui::FIELD_HEIGHT))
                    .accessibility_label(accessible)
                    .disabled(self.pending || self.store.is_none())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .w_full()
                            .child(label)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_color(MUTED.rgb())
                                    .child(selected)
                                    .child(ui::icon(IconName::ChevronDown, 12.)),
                            ),
                    )
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        choices
                            .iter()
                            .fold(menu.min_w(px(116.)), |menu, (option, label)| {
                                let option = *option;
                                let owner = owner.clone();
                                menu.item(
                                    PopupMenuItem::new(label.clone())
                                        .checked(option == theme)
                                        .on_click(move |_, window, cx| {
                                            let _ = owner.update(cx, |settings, cx| {
                                                if settings.preferences.theme != option {
                                                    let mut next = settings.preferences.clone();
                                                    next.theme = option;
                                                    if option == InterfaceTheme::Custom {
                                                        next.interface_palette.get_or_insert_with(|| {
                                                            alumnus_sync_protocol::InterfacePalette {
                                                                base: ui::interface_palette_base(),
                                                                ..Default::default()
                                                            }
                                                        });
                                                    }
                                                    settings.save(next, Setting::Theme, window, cx);
                                                }
                                            });
                                        }),
                                )
                            })
                    }),
            )
            .when(self.error == Some(Setting::Theme), |picker| {
                picker.child(
                    div()
                        .px_3()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("appearance_theme_save_failed"))),
                )
            })
    }

    pub(super) fn general_settings(&self, window: &Window, cx: &Context<Self>) -> Div {
        let interface_font = self.messages.format(&tr!("ui_font"));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .max_w(px(600.))
            .mx_auto()
            .child(self.interface_theme_settings(cx))
            .child(
                ui::section(interface_font.clone())
                    .child(
                        div()
                            .text_color(MUTED.rgb())
                            .child(self.messages.format(&tr!("ui_font_description"))),
                    )
                    .child(self.font_picker(FontKind::Interface, interface_font, cx)),
            )
            .child(self.terminal_appearance(window, cx))
            .child(self.keyword_highlight_settings(cx))
            .child(self.motion_setting(cx))
            .child(self.terminal_settings(cx))
            .children(
                self.terminal_numbers
                    .as_ref()
                    .map(|numbers| self.terminal_number_settings(numbers)),
            )
            .child(self.post_quantum_setting(cx))
            .children(
                self.local_shell
                    .as_ref()
                    .map(|shell| self.local_terminal_settings(shell, cx)),
            )
            .child(self.os_detection_settings(cx))
    }
}

impl Render for Appearance {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nav_width = if window.viewport_size().width < px(760.) {
            130.
        } else {
            168.
        };
        let body = match self.page {
            SettingsPage::General => self.general_settings(window, cx),
            SettingsPage::Shortcuts => self.shortcut_settings(window, cx),
            SettingsPage::Data => self.data_settings(cx),
            SettingsPage::About => self.about_settings(),
        };
        div()
            .id("settings-page")
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(ui::TOOLBAR_HEIGHT))
                    .px_5()
                    .bg(ui::SURFACE.rgb())
                    .border_b_1()
                    .border_color(ui::DIVIDER.rgb())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.messages.format(&tr!("settings"))),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(
                        div()
                            .w(px(nav_width))
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .p_2()
                            .gap_1()
                            .bg(ui::SURFACE.rgb())
                            .border_r_1()
                            .border_color(ui::DIVIDER.rgb())
                            .children(
                                [
                                    (
                                        SettingsPage::General,
                                        "settings-nav-general",
                                        self.messages.format(&tr!("settings_general")),
                                    ),
                                    (
                                        SettingsPage::Shortcuts,
                                        "settings-nav-shortcuts",
                                        self.messages.format(&tr!("settings_shortcuts")),
                                    ),
                                    (
                                        SettingsPage::Data,
                                        "settings-nav-data",
                                        self.messages.format(&tr!("settings_data")),
                                    ),
                                    (
                                        SettingsPage::About,
                                        "settings-nav-about",
                                        self.messages.format(&tr!("settings_about")),
                                    ),
                                ]
                                .map(|(page, id, label)| {
                                    Button::new(id)
                                        .w_full()
                                        .h(px(36.))
                                        .px_3()
                                        .accessibility_label(label.clone())
                                        .when_else(
                                            self.page == page,
                                            |button| button.secondary(),
                                            |button| button.ghost(),
                                        )
                                        .child(div().w_full().text_left().child(label))
                                        .on_click(cx.listener(move |settings, _, window, cx| {
                                            settings.shortcut_editor.cancel(window, cx);
                                            settings.page = page;
                                            settings.data_reset_blocked = false;
                                            cx.notify();
                                        }))
                                }),
                            ),
                    )
                    .child(
                        ui::vertical_scroll(
                            div().id(("settings-content", self.page as usize)),
                            &self.scroll[self.page as usize],
                        )
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .p_5()
                        .child(body),
                    ),
            )
    }
}

pub(super) fn available_fonts(text_system: &TextSystem) -> [Vec<String>; 2] {
    let mut fonts = text_system.all_font_names();
    fonts.retain(|name| !name.is_empty() && !name.starts_with('.'));
    fonts.sort_by_cached_key(|name| name.to_lowercase());
    fonts.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let terminal_fonts = fonts
        .iter()
        .filter(|name| {
            let id = text_system.resolve_font(&font(name.as_str()));
            let size = px(16.);
            let Ok(width) = text_system.em_advance(id, size) else {
                return false;
            };
            width > px(0.)
                && ['i', 'W', '0', ' '].into_iter().all(|ch| {
                    text_system
                        .advance(id, size, ch)
                        .is_ok_and(|advance| (advance.width - width).abs() < px(0.05))
                })
        })
        .cloned()
        .collect();
    [fonts, terminal_fonts]
}
