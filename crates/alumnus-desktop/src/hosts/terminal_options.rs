use std::cell::{Cell, RefCell};

use alumnus_client_core::ssh::{Target, compatibility::LegacyRsaHostKey};
use alumnus_sync_protocol::{TerminalEncoding, TerminalTheme};
use gpui::{Div, FocusHandle, FontWeight, KeyDownEvent, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{Editor, Hosts, Pick, Picker, Store, Uuid};
use crate::{
    appearance::terminal_preferences,
    terminal::appearance::{THEMES, theme_button, theme_label, theme_option, theme_preview},
    tr,
    ui::{self, BORDER, FIELD_HEIGHT, MUTED, PanelMotion},
};

const OPTION_GAP: f32 = 10.;
const THEME_ROW_HEIGHT: f32 = 56.;

pub(super) enum TerminalPanel {
    Theme,
    TelnetTheme,
    Compatibility(ui::ssh_compatibility::Editor),
}

pub(super) struct TerminalFields {
    panel_scroll: gpui::ScrollHandle,
    pub(super) panel: Option<TerminalPanel>,
    pub(super) encoding_picker: Picker,
    expanded: bool,
    options_motion: RefCell<PanelMotion>,
    pub(super) encoding: Option<TerminalEncoding>,
    pub(super) theme: Option<TerminalTheme>,
    displayed_encoding: Cell<TerminalEncoding>,
    theme_trigger: FocusHandle,
    compatibility_trigger: FocusHandle,
    panel_back: FocusHandle,
}

impl TerminalFields {
    pub(super) fn new(
        encoding: Option<TerminalEncoding>,
        theme: Option<TerminalTheme>,
        draft: Uuid,
        messages: &NativeI18n,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let encoding_picker = Picker::new(Pick::Encoding, draft, messages, window, cx);
        let displayed_encoding = encoding.unwrap_or_default();
        encoding_picker.set_encoding_placeholder(displayed_encoding, window, cx);
        Self {
            panel_scroll: gpui::ScrollHandle::new(),
            panel: None,
            expanded: false,
            options_motion: RefCell::default(),
            encoding,
            encoding_picker,
            theme,
            displayed_encoding: Cell::new(displayed_encoding),
            theme_trigger: cx.focus_handle(),
            compatibility_trigger: cx.focus_handle(),
            panel_back: cx.focus_handle(),
        }
    }
}

impl Hosts {
    pub(super) fn refresh_terminal_encoding(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let fields = &editor.terminal;
        let encoding = fields
            .encoding
            .or_else(|| {
                self.group_defaults(editor.library, editor.inheritance_parent())
                    .encoding
            })
            .unwrap_or_default();
        if fields.displayed_encoding.replace(encoding) != encoding {
            fields
                .encoding_picker
                .set_encoding_placeholder(encoding, window, cx);
        }
    }

    pub(super) fn terminal_options(
        &self,
        editor: &Editor,
        writable: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let fields = &editor.terminal;
        let draft = editor.draft;
        let expanded = fields.expanded;
        let offset = fields
            .options_motion
            .borrow_mut()
            .offset(expanded, window, cx);
        let enabled = writable && !self.pending && self.delete.is_none() && !self.moving_storage;
        let show_all = editor.group.is_some();
        let row_enabled = |pinned| enabled && (show_all || pinned || expanded);
        let row_offset = |pinned| if show_all || pinned { Some(0.) } else { offset };
        let disclosure = if expanded {
            self.text(tr!("hide_terminal_options"))
        } else {
            self.text(tr!("show_terminal_options"))
        };
        let defaults = self.group_defaults(editor.library, editor.inheritance_parent());
        let inherited_chain = defaults.jump_hosts.as_deref();
        let default_encoding = TerminalEncoding::default();
        let inherited_encoding = defaults.encoding.unwrap_or(default_encoding);
        let encoding = fields.encoding.unwrap_or(inherited_encoding);
        let default_theme = terminal_preferences(cx).theme;
        let inherited_theme = defaults.theme.unwrap_or(default_theme);
        let theme = fields.theme.unwrap_or(inherited_theme);
        let chain_pinned = self.has_non_default_chain(editor, inherited_chain);
        let encoding_pinned = encoding != default_encoding || encoding != inherited_encoding;
        let theme_pinned = theme != default_theme || theme != inherited_theme;
        let connection = &editor.connection;
        let profile = editor.profile.as_ref();
        let forwarding = profile.map(|profile| &profile.agent_forwarding);
        let forwarding_pinned = forwarding.is_some_and(|field| field.show_collapsed());
        let startup_pinned = connection
            .startup_snippet
            .or(defaults.startup_snippet)
            .is_some();
        let proxy_pinned = connection.proxy.saved.is_some() || defaults.proxy.is_some();
        let environment_pinned =
            !connection.environment.saved.is_empty() || !defaults.environment.is_empty();
        let mosh_pinned = connection.mosh.enabled.is_some() || defaults.mosh == Some(true);
        let saved_profile = profile.is_some() && editor.original.is_some();
        let has_more = saved_profile
            || !(chain_pinned
                && encoding_pinned
                && theme_pinned
                && (profile.is_none() || forwarding_pinned)
                && startup_pinned
                && proxy_pinned
                && environment_pinned
                && mosh_pinned);
        div()
            .flex()
            .flex_col()
            .child(div().border_t_1().border_color(BORDER.rgb()))
            .children(
                forwarding
                    .zip(row_offset(forwarding_pinned))
                    .map(|(field, offset)| {
                        terminal_option_row(
                            FIELD_HEIGHT,
                            offset,
                            self.agent_forwarding_field(
                                draft,
                                field,
                                row_enabled(forwarding_pinned),
                                cx,
                            ),
                        )
                    }),
            )
            .children(row_offset(startup_pinned).map(|offset| {
                let enabled = row_enabled(startup_pinned);
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.search_picker(
                        &connection.startup_snippet_picker,
                        enabled,
                        (enabled && connection.startup_snippet.is_some())
                            .then(|| self.text(tr!("clear_startup_snippet"))),
                        window,
                        cx,
                    ),
                )
            }))
            .children(row_offset(chain_pinned).map(|offset| {
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.terminal_chain_field(
                        editor,
                        inherited_chain,
                        !row_enabled(chain_pinned),
                        cx,
                    ),
                )
            }))
            .children(row_offset(proxy_pinned).map(|offset| {
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.proxy_field(
                        &connection.proxy,
                        defaults.proxy.as_ref(),
                        (writable || connection.proxy.saved.is_some())
                            && !self.pending
                            && !self.moving_storage
                            && self.delete.is_none()
                            && (show_all || proxy_pinned || expanded),
                        cx,
                    ),
                )
            }))
            .children(row_offset(environment_pinned).map(|offset| {
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.environment_field(
                        &connection.environment,
                        &defaults.environment,
                        (writable || !connection.environment.saved.is_empty())
                            && !self.pending
                            && !self.moving_storage
                            && self.delete.is_none()
                            && (show_all || environment_pinned || expanded),
                        cx,
                    ),
                )
            }))
            .children(row_offset(encoding_pinned).map(|offset| {
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.search_picker(
                        &fields.encoding_picker,
                        row_enabled(encoding_pinned),
                        None,
                        window,
                        cx,
                    ),
                )
            }))
            .children(row_offset(mosh_pinned).map(|offset| {
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.mosh_field(
                        draft,
                        &connection.mosh,
                        defaults.mosh,
                        row_enabled(mosh_pinned),
                        cx,
                    ),
                )
            }))
            .children(offset.filter(|_| saved_profile).map(|offset| {
                terminal_option_row(
                    FIELD_HEIGHT,
                    offset,
                    self.ssh_compatibility_field(editor, cx),
                )
            }))
            .children(row_offset(theme_pinned).map(|offset| {
                terminal_option_row(
                    THEME_ROW_HEIGHT,
                    offset,
                    self.terminal_theme_field(editor, theme, !row_enabled(theme_pinned), false, cx),
                )
            }))
            .when(!show_all && has_more, |options| {
                options.child(
                    div().pt(px(OPTION_GAP)).child(
                        Button::new("host-terminal-options")
                            .ghost()
                            .h(px(28.))
                            .px_2()
                            .aria_expanded(expanded)
                            .accessibility_label(disclosure.clone())
                            .child(
                                div()
                                    .flex()
                                    .w_full()
                                    .items_center()
                                    .gap_1()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(px(crate::ui::TEXT_XS))
                                    .text_color(MUTED.rgb())
                                    .child(disclosure)
                                    .child(ui::icon(
                                        if expanded {
                                            IconName::ChevronUp
                                        } else {
                                            IconName::ChevronDown
                                        },
                                        14.,
                                    )),
                            )
                            .on_click(cx.listener(move |hosts, _, _, cx| {
                                if let Some(fields) = hosts.terminal_fields_mut(draft) {
                                    fields.expanded = !expanded;
                                    fields.options_motion.get_mut().set_open(fields.expanded);
                                    cx.notify();
                                }
                            })),
                    ),
                )
            })
    }

    pub(super) fn compatibility_saving(&self, cx: &gpui::App) -> bool {
        matches!(
            self.editor.as_ref().and_then(|editor| editor.terminal.panel.as_ref()),
            Some(TerminalPanel::Compatibility(settings)) if settings.saving(cx)
        )
    }

    fn ssh_compatibility_setting(
        &self,
        draft: Uuid,
        cx: &Context<Self>,
    ) -> Option<(Store, Target, LegacyRsaHostKey)> {
        let editor = self
            .editor
            .as_ref()
            .filter(|editor| editor.draft == draft)?;
        if !editor.terminal.expanded || !self.can_edit_draft() {
            return None;
        }
        let store = self.library_store.database.clone()?;
        let scope = self.credential_scope(editor.library)?;
        let (id, target) =
            self.effective_profile_target(editor.library, editor.original.as_ref()?)?;
        let (_, _, edited) = self.editor_profile_target(cx)?;
        if !target.matches_endpoint(&edited.host, edited.port) {
            return None;
        }
        let preference = LegacyRsaHostKey::new(&scope, id, &target, editor.library.connection());
        Some((store, target, preference))
    }

    fn ssh_compatibility_field(&self, editor: &Editor, cx: &Context<Self>) -> Button {
        let draft = editor.draft;
        let label = self.text(tr!("ssh_compatibility"));
        ui::field_frame(
            Button::new("host-ssh-compatibility").ghost().w_full(),
            false,
        )
        .accessibility_label(label.clone())
        .track_focus(&editor.terminal.compatibility_trigger)
        .disabled(self.ssh_compatibility_setting(draft, cx).is_none())
        .child(
            div()
                .flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap(px(ui::FIELD_ICON_GAP))
                .text_color(MUTED.rgb())
                .child(ui::icon(IconName::ShieldCheck, 14.))
                .child(div().flex_1().truncate().child(label))
                .child(ui::icon(IconName::ChevronRight, 14.)),
        )
        .on_click(cx.listener(move |hosts, _, window, cx| {
            let Some((store, target, preference)) = hosts.ssh_compatibility_setting(draft, cx)
            else {
                return;
            };
            let settings = ui::ssh_compatibility::editor(
                store,
                hosts.runtime.clone(),
                hosts.messages.clone(),
                preference,
                &target,
                window,
                cx,
            );
            if let Some(fields) = hosts.terminal_fields_mut(draft) {
                fields.panel = Some(TerminalPanel::Compatibility(settings));
                fields.panel_back.focus(window, cx);
                cx.notify();
            }
        }))
    }

    pub(super) fn terminal_theme_field(
        &self,
        editor: &Editor,
        theme: TerminalTheme,
        disabled: bool,
        telnet: bool,
        cx: &Context<Self>,
    ) -> Button {
        let draft = editor.draft;
        let name = theme_label(theme, &self.messages);
        Button::new(if telnet {
            "telnet-theme"
        } else {
            "host-terminal-theme"
        })
        .ghost()
        .w_full()
        .h(px(THEME_ROW_HEIGHT))
        .px_2()
        .accessibility_label(self.text(tr!("terminal_theme_selection", theme = name.as_str())))
        .track_focus(if telnet {
            &editor.profile.as_ref().unwrap().telnet.theme_focus
        } else {
            &editor.terminal.theme_trigger
        })
        .disabled(disabled)
        .child(
            div()
                .flex()
                .items_center()
                .w_full()
                .gap_2()
                .child(theme_preview(theme, false))
                .child(div().flex_1().truncate().child(name))
                .child(ui::icon(IconName::ChevronRight, 14.).text_color(MUTED.rgb())),
        )
        .on_click(cx.listener(move |hosts, _, window, cx| {
            if let Some(fields) = hosts.terminal_fields_mut(draft) {
                fields.panel = Some(if telnet {
                    TerminalPanel::TelnetTheme
                } else {
                    TerminalPanel::Theme
                });
                fields.panel_back.focus(window, cx);
                cx.notify();
            }
        }))
    }

    pub(super) fn terminal_option_panel(
        &self,
        panel: Div,
        editor: &Editor,
        option: &TerminalPanel,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let fields = &editor.terminal;
        let draft = editor.draft;
        let (title, saving, content) = match option {
            TerminalPanel::Theme | TerminalPanel::TelnetTheme => (
                self.text(tr!("select_terminal_theme")),
                false,
                self.terminal_themes(editor, disabled, cx)
                    .into_any_element(),
            ),
            TerminalPanel::Compatibility(settings) => (
                self.text(tr!("ssh_compatibility")),
                settings.saving(cx),
                settings.view(),
            ),
        };
        panel
            .capture_key_down(cx.listener(move |hosts, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    hosts.close_terminal_panel(draft, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                ui::inspector_header()
                    .pl_3()
                    .gap_2()
                    .child(
                        ui::icon_button(
                            "back-from-host-terminal-option",
                            IconName::ArrowLeft,
                            if editor.group.is_some() {
                                self.text(tr!("return_to_group_details"))
                            } else {
                                self.text(tr!("return_to_host_details"))
                            },
                        )
                        .ghost()
                        .disabled(saving)
                        .track_focus(&fields.panel_back)
                        .on_click(cx.listener(
                            move |hosts, _, window, cx| {
                                hosts.close_terminal_panel(draft, window, cx);
                            },
                        )),
                    )
                    .child(ui::inspector_title(title)),
            )
            .child(
                ui::vertical_scroll(div().id("host-terminal-option"), &fields.panel_scroll)
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .child(content),
            )
    }

    fn terminal_themes(&self, editor: &Editor, disabled: bool, cx: &Context<Self>) -> Div {
        let fields = &editor.terminal;
        let selected = if matches!(fields.panel, Some(TerminalPanel::TelnetTheme)) {
            editor
                .profile
                .as_ref()
                .and_then(|profile| profile.telnet.theme)
        } else {
            fields.theme
        };
        let draft = editor.draft;
        ui::section_surface()
            .gap_2()
            .child(
                theme_option(
                    "host-theme-inherited",
                    self.inherited_terminal_theme(editor, cx),
                    selected.is_none(),
                    self.text(tr!("inherit_setting")),
                )
                .h(px(THEME_ROW_HEIGHT))
                .disabled(disabled)
                .on_click(cx.listener(move |hosts, _, window, cx| {
                    hosts.set_terminal_theme(draft, None, window, cx);
                })),
            )
            .children(THEMES.map(|theme| {
                theme_button(theme, selected == Some(theme), &self.messages)
                    .h(px(THEME_ROW_HEIGHT))
                    .disabled(disabled)
                    .on_click(cx.listener(move |hosts, _, window, cx| {
                        hosts.set_terminal_theme(draft, Some(theme), window, cx);
                    }))
            }))
    }

    fn inherited_terminal_theme(&self, editor: &Editor, cx: &Context<Self>) -> TerminalTheme {
        self.group_defaults(editor.library, editor.inheritance_parent())
            .theme
            .unwrap_or_else(|| terminal_preferences(cx).theme)
    }

    fn set_terminal_theme(
        &mut self,
        draft: Uuid,
        theme: Option<TerminalTheme>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(fields) = self.terminal_fields_mut(draft) else {
            return;
        };
        if matches!(fields.panel, Some(TerminalPanel::TelnetTheme)) {
            if let Some(profile) = self
                .editor
                .as_mut()
                .and_then(|editor| editor.profile.as_mut())
            {
                profile.telnet.theme = theme;
                self.schedule_editor_save(cx);
            }
        } else if fields.theme != theme {
            fields.theme = theme;
            self.schedule_editor_save(cx);
        }
        self.close_terminal_panel(draft, window, cx);
    }

    fn close_terminal_panel(&mut self, draft: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = self.terminal_fields_mut(draft) else {
            return;
        };
        match &fields.panel {
            Some(TerminalPanel::Theme) => fields.theme_trigger.focus(window, cx),
            Some(TerminalPanel::TelnetTheme) => {
                fields.panel = None;
                fields.panel_scroll.set_offset(gpui::Point::default());
                if let Some(profile) = self
                    .editor
                    .as_ref()
                    .and_then(|editor| editor.profile.as_ref())
                {
                    profile.telnet.theme_focus.focus(window, cx);
                }
                cx.notify();
                return;
            }
            Some(TerminalPanel::Compatibility(settings)) if !settings.saving(cx) => {
                fields.compatibility_trigger.focus(window, cx);
            }
            _ => return,
        }
        fields.panel = None;
        fields.panel_scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    fn terminal_fields_mut(&mut self, draft: Uuid) -> Option<&mut TerminalFields> {
        let editor = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)?;
        Some(&mut editor.terminal)
    }

    pub(super) fn set_terminal_encoding(
        &mut self,
        encoding: Option<TerminalEncoding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if self.pending
            || self.delete.is_some()
            || self.moving_storage
            || !self.cloud.can_write(editor.library)
            || encoding.is_none() && !editor.shows_inherit_option()
        {
            return;
        }
        let fields = &mut editor.terminal;
        let changed = fields.encoding != encoding;
        fields.encoding = encoding;
        fields.encoding_picker.clear_query(window, cx);
        self.focus.focus(window, cx);
        if changed {
            self.schedule_editor_save(cx);
        }
        cx.notify();
    }
}

fn terminal_option_row(height: f32, offset: f32, field: impl IntoElement) -> Div {
    ui::reveal_row(height, OPTION_GAP, offset, field)
}
