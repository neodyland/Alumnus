use super::*;

#[derive(Clone)]
struct FontChoice {
    label: SharedString,
    family: Option<SharedString>,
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
    fn named(name: &SharedString) -> Self {
        Self {
            label: name.clone(),
            family: Some(name.clone()),
        }
    }

    fn sample(&self) -> Div {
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
    fn default_family(self) -> &'static str {
        match self {
            Self::Interface => ".SystemUIFont",
            Self::Terminal => TerminalFont::DEFAULT_FAMILY,
        }
    }

    fn values(self, preferences: &AppearancePreferences) -> (Option<&str>, &[String]) {
        match self {
            Self::Interface => (
                preferences.interface_font.as_deref(),
                &preferences.interface_font_fallbacks,
            ),
            Self::Terminal => (
                preferences.terminal_font.as_deref(),
                &preferences.terminal_font_fallbacks,
            ),
        }
    }

    fn font(self, preferences: &AppearancePreferences) -> gpui::Font {
        let (primary, fallbacks) = self.values(preferences);
        let mut selected = font(primary.unwrap_or(self.default_family()));
        selected.fallbacks =
            (!fallbacks.is_empty()).then(|| gpui::FontFallbacks::from_fonts(fallbacks.to_vec()));
        selected
    }

    fn edit(self, preferences: &mut AppearancePreferences, edit: FontEdit) -> bool {
        let (primary, fallbacks) = match self {
            Self::Interface => (
                &mut preferences.interface_font,
                &mut preferences.interface_font_fallbacks,
            ),
            Self::Terminal => (
                &mut preferences.terminal_font,
                &mut preferences.terminal_font_fallbacks,
            ),
        };
        match edit {
            FontEdit::Primary(value) => {
                *primary = value;
                let family = primary.as_deref().unwrap_or(self.default_family());
                fallbacks.retain(|item| item != family);
            }
            FontEdit::Add(value) => {
                if primary.as_deref().unwrap_or(self.default_family()) == value
                    || fallbacks.contains(&value)
                {
                    return false;
                }
                fallbacks.push(value);
            }
            FontEdit::Up(i) if i > 0 && i < fallbacks.len() => fallbacks.swap(i, i - 1),
            FontEdit::Down(i) if i < fallbacks.len().saturating_sub(1) => fallbacks.swap(i, i + 1),
            FontEdit::Remove(i) if i < fallbacks.len() => {
                fallbacks.remove(i);
            }
            _ => return false,
        }
        true
    }
}

#[derive(Clone)]
enum FontEdit {
    Primary(Option<String>),
    Add(String),
    Up(usize),
    Down(usize),
    Remove(usize),
}

type FontSelect = SelectState<SearchableVec<FontChoice>>;

pub(super) struct FontSetting {
    primary: Entity<FontSelect>,
    add: Entity<FontSelect>,
    families: Rc<[SharedString]>,
    owner: gpui::WeakEntity<Appearance>,
    _subscriptions: [Subscription; 2],
}

impl FontSetting {
    pub(super) fn pair(
        default: SharedString,
        interface: Vec<String>,
        terminal: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Appearance>,
    ) -> [Self; 2] {
        let families: Rc<[SharedString]> = interface.into_iter().map(SharedString::from).collect();
        let monospace = terminal
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>();
        let mut build = |kind: FontKind, names: &[SharedString]| {
            let choices = std::iter::once(FontChoice {
                label: default.clone(),
                family: None,
            })
            .chain(names.iter().map(FontChoice::named))
            .collect::<Vec<_>>();
            let primary = cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(choices),
                    Some(IndexPath::default().row(0)),
                    window,
                    cx,
                )
                .searchable(true)
            });
            let add = cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(Vec::<FontChoice>::new()),
                    None,
                    window,
                    cx,
                )
                .searchable(true)
            });
            let selected = cx.subscribe_in(&primary, window, move |this, _, event, window, cx| {
                if let SelectEvent::Confirm(Some(family)) = event {
                    let family = family.as_ref().map(ToString::to_string);
                    this.edit_font(kind, FontEdit::Primary(family), window, cx);
                }
            });
            let added = cx.subscribe_in(&add, window, move |this, _, event, window, cx| {
                if let SelectEvent::Confirm(Some(Some(family))) = event {
                    this.edit_font(kind, FontEdit::Add(family.to_string()), window, cx);
                }
            });
            Self {
                primary,
                add,
                families: families.clone(),
                owner: cx.weak_entity(),
                _subscriptions: [selected, added],
            }
        };
        [
            build(FontKind::Interface, &families),
            build(FontKind::Terminal, &monospace),
        ]
    }

    fn update(
        &self,
        primary: Option<&str>,
        family: &str,
        fallbacks: &[String],
        window: &mut Window,
        cx: &mut App,
    ) {
        self.primary.update(cx, |select, cx| {
            select.set_selected_value(&primary.map(SharedString::from), window, cx);
        });
        let options = self
            .families
            .iter()
            .filter(|name| {
                name.as_str() != family && !fallbacks.iter().any(|other| other == name.as_str())
            })
            .map(FontChoice::named)
            .collect::<Vec<_>>();
        self.add.update(cx, |select, cx| {
            select.set_selected_index(None, window, cx);
            select.set_items(SearchableVec::new(options), window, cx);
        });
    }
}

impl Appearance {
    fn edit_font(
        &mut self,
        kind: FontKind,
        edit: FontEdit,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.preferences.clone();
        if kind.edit(&mut next, edit) {
            self.save(next, Setting::Font(kind), window, cx);
        }
    }

    pub(super) fn apply_font(&self, kind: FontKind, window: &mut Window, cx: &mut Context<Self>) {
        let selected = kind.font(&self.preferences);
        if let Some(fonts) = &self.fonts {
            let (primary, fallbacks) = kind.values(&self.preferences);
            fonts[kind as usize].update(primary, &selected.family, fallbacks, window, cx);
        }
        match kind {
            FontKind::Interface => {
                Theme::update(cx, |theme| theme.font_family = selected.family);
                gpui_component::Root::update(window, cx, |root, _, cx| {
                    root.text_style().font_fallbacks = selected.fallbacks;
                    cx.notify();
                });
            }
            FontKind::Terminal => {
                cx.set_global(TerminalFont(selected));
                cx.refresh_windows();
            }
        }
    }

    pub fn terminal_picker(&self, cx: &App) -> impl IntoElement {
        self.font_picker(
            FontKind::Terminal,
            self.messages.format(&tr!("terminal_font")),
            cx,
        )
    }

    pub(super) fn font_picker(&self, kind: FontKind, label: String, cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_2()
            .min_w_0()
            .max_w(px(400.))
            .when(self.fonts.is_none() && !self.load_failed, |section| {
                section.child(ui::loading(
                    self.messages.format(&tr!("appearance_loading")),
                    cx,
                ))
            })
            .when_some(self.fonts.as_ref(), |section, fonts| {
                let setting = &fonts[kind as usize];
                let (_, fallbacks) = kind.values(&self.preferences);
                let add_label = self.messages.format(&tr!("font_fallback_add"));
                let search = self.messages.format(&tr!("search_fonts"));
                section.child(
                    div()
                        .id(("font-fields", kind as usize))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .min_w_0()
                        .child(
                            Select::new(&setting.primary)
                                .w_full()
                                .disabled(self.pending)
                                .accessibility_label(label)
                                .search_placeholder(search.clone()),
                        )
                        .child(
                            div()
                                .mt_1()
                                .font_weight(FontWeight::MEDIUM)
                                .child(self.messages.format(&tr!("font_fallbacks"))),
                        )
                        .child(
                            div()
                                .text_size(px(ui::TEXT_SM))
                                .text_color(MUTED.rgb())
                                .child(self.messages.format(&tr!("font_fallbacks_description"))),
                        )
                        .children(fallbacks.iter().enumerate().map(|(i, family)| {
                            self.fallback_row(
                                &setting.owner,
                                kind,
                                i,
                                family,
                                i + 1 == fallbacks.len(),
                            )
                        }))
                        .child(
                            Select::new(&setting.add)
                                .w_full()
                                .disabled(self.pending)
                                .accessibility_label(add_label.clone())
                                .placeholder(add_label)
                                .search_placeholder(search),
                        ),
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
    fn fallback_row(
        &self,
        owner: &gpui::WeakEntity<Appearance>,
        kind: FontKind,
        i: usize,
        name: &str,
        last: bool,
    ) -> Div {
        let action = |id: &'static str, icon, label, edit: FontEdit, disabled| {
            let owner = owner.clone();
            ui::icon_button((id, i), icon, label)
                .ghost()
                .size(px(26.))
                .disabled(self.pending || disabled)
                .on_click(move |_, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.edit_font(kind, edit.clone(), window, cx);
                    });
                })
        };
        div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .w(px(22.))
                    .text_color(MUTED.rgb())
                    .child((i + 1).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(SharedString::from(name))
                    .child(name.to_owned()),
            )
            .child(action(
                "fallback-up",
                IconName::ChevronUp,
                self.messages
                    .format(&tr!("font_fallback_up", family = name)),
                FontEdit::Up(i),
                i == 0,
            ))
            .child(action(
                "fallback-down",
                IconName::ChevronDown,
                self.messages
                    .format(&tr!("font_fallback_down", family = name)),
                FontEdit::Down(i),
                last,
            ))
            .child(action(
                "fallback-remove",
                IconName::X,
                self.messages
                    .format(&tr!("font_fallback_remove", family = name)),
                FontEdit::Remove(i),
                false,
            ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use FontEdit::*;
    use FontKind::*;

    #[test]
    fn font_stacks_are_independent_and_keep_explicit_priority() {
        let mut settings = AppearancePreferences::default();
        assert!(Interface.edit(&mut settings, Add("Meiryo".into())));
        assert!(Terminal.edit(&mut settings, Add("Noto Sans JP".into())));
        assert!(Terminal.edit(&mut settings, Add("Segoe UI Emoji".into())));
        assert!(!Terminal.edit(&mut settings, Add("Noto Sans JP".into())));
        assert!(Terminal.edit(&mut settings, Up(1)));
        let terminal = Terminal.font(&settings);
        assert_eq!(terminal.family.as_str(), TerminalFont::DEFAULT_FAMILY);
        assert_eq!(
            terminal.fallbacks.unwrap().fallback_list(),
            ["Segoe UI Emoji", "Noto Sans JP"]
        );
        assert!(Terminal.edit(&mut settings, Down(0)));
        assert!(Terminal.edit(&mut settings, Remove(1)));
        assert_eq!(settings.terminal_font_fallbacks, ["Noto Sans JP"]);
        assert!(Terminal.edit(&mut settings, Remove(0)));
        assert!(Terminal.font(&settings).fallbacks.is_none());
        assert_eq!(
            Interface.font(&settings).fallbacks.unwrap().fallback_list(),
            ["Meiryo"]
        );
    }

    #[test]
    fn switching_primary_removes_duplicates_including_terminal_default() {
        let mut settings = AppearancePreferences::default();
        let default = TerminalFont::DEFAULT_FAMILY.to_owned();
        assert!(!Terminal.edit(&mut settings, Add(default.clone())));
        assert!(Terminal.edit(&mut settings, Add("Example Mono".into())));
        assert!(Terminal.edit(&mut settings, Primary(Some("Example Mono".into()))));
        assert!(settings.terminal_font_fallbacks.is_empty());
        assert!(Terminal.edit(&mut settings, Add(default)));
        assert!(Terminal.edit(&mut settings, Primary(None)));
        assert!(Terminal.font(&settings).fallbacks.is_none());
    }
}
