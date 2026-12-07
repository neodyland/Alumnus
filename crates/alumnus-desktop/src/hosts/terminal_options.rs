use std::cell::{Cell, RefCell};

use alumnus_sync_protocol::{TerminalEncoding, TerminalTheme};
use gpui::{Div, FocusHandle, FontWeight, KeyDownEvent, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;

use super::{Editor, Hosts, Pick, Picker, Uuid};
use crate::{
    appearance::terminal_preferences,
    terminal::appearance::{THEMES, theme_button, theme_label, theme_option, theme_preview},
    tr,
    ui::{self, BORDER, FIELD_HEIGHT, MUTED, PanelMotion},
};

const OPTION_GAP: f32 = 10.;
const THEME_ROW_HEIGHT: f32 = 56.;

pub(super) struct TerminalFields {
    theme_scroll: gpui::ScrollHandle,
    pub(super) show_theme_picker: bool,
    pub(super) encoding_picker: Picker,
    expanded: bool,
    options_motion: RefCell<PanelMotion>,
    pub(super) encoding: Option<TerminalEncoding>,
    pub(super) theme: Option<TerminalTheme>,
    displayed_encoding: Cell<TerminalEncoding>,
    theme_trigger: FocusHandle,
    theme_back: FocusHandle,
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
            theme_scroll: gpui::ScrollHandle::new(),
            show_theme_picker: false,
            expanded: false,
            options_motion: RefCell::default(),
            encoding,
            encoding_picker,
            theme,
            displayed_encoding: Cell::new(displayed_encoding),
            theme_trigger: cx.focus_handle(),
            theme_back: cx.focus_handle(),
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
        let row_enabled = |pinned| enabled && (pinned || expanded);
        let row_offset = |pinned| if pinned { Some(0.) } else { offset };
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
        let profile = editor.profile.as_ref();
        let forwarding = profile.map(|profile| &profile.agent_forwarding);
        let forwarding_pinned = forwarding.is_some_and(|field| field.show_collapsed());
        let startup_pinned = profile.is_some_and(|profile| profile.startup_snippet.is_some());
        let proxy_pinned = profile.is_some_and(|profile| profile.proxy.saved.is_some());
        let environment_pinned =
            profile.is_some_and(|profile| !profile.environment.saved.is_empty());
        let mosh_pinned = profile.is_some_and(|profile| profile.mosh.enabled);
        let has_more = !(chain_pinned
            && encoding_pinned
            && theme_pinned
            && (profile.is_none()
                || forwarding_pinned
                    && startup_pinned
                    && proxy_pinned
                    && environment_pinned
                    && mosh_pinned));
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
            .children(
                profile
                    .zip(row_offset(startup_pinned))
                    .map(|(profile, offset)| {
                        let enabled = row_enabled(startup_pinned);
                        terminal_option_row(
                            FIELD_HEIGHT,
                            offset,
                            self.search_picker(
                                &profile.startup_snippet_picker,
                                enabled,
                                (enabled && startup_pinned)
                                    .then(|| self.text(tr!("clear_startup_snippet"))),
                                window,
                                cx,
                            ),
                        )
                    }),
            )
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
            .children(
                profile
                    .zip(row_offset(proxy_pinned))
                    .map(|(profile, offset)| {
                        terminal_option_row(
                            FIELD_HEIGHT,
                            offset,
                            self.proxy_field(
                                &profile.proxy,
                                (writable || proxy_pinned)
                                    && !self.pending
                                    && !self.moving_storage
                                    && self.delete.is_none()
                                    && (proxy_pinned || expanded),
                                cx,
                            ),
                        )
                    }),
            )
            .children(
                profile
                    .zip(row_offset(environment_pinned))
                    .map(|(profile, offset)| {
                        terminal_option_row(
                            FIELD_HEIGHT,
                            offset,
                            self.environment_field(
                                &profile.environment,
                                (writable || environment_pinned)
                                    && !self.pending
                                    && !self.moving_storage
                                    && self.delete.is_none()
                                    && (environment_pinned || expanded),
                                cx,
                            ),
                        )
                    }),
            )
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
            .children(
                profile
                    .zip(row_offset(mosh_pinned))
                    .map(|(profile, offset)| {
                        terminal_option_row(
                            FIELD_HEIGHT,
                            offset,
                            self.mosh_field(draft, &profile.mosh, row_enabled(mosh_pinned), cx),
                        )
                    }),
            )
            .children(row_offset(theme_pinned).map(|offset| {
                terminal_option_row(
                    THEME_ROW_HEIGHT,
                    offset,
                    self.terminal_theme_field(editor, theme, !row_enabled(theme_pinned), cx),
                )
            }))
            .when(has_more, |options| {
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

    fn terminal_theme_field(
        &self,
        editor: &Editor,
        theme: TerminalTheme,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Button {
        let draft = editor.draft;
        let name = theme_label(theme, &self.messages);
        Button::new("host-terminal-theme")
            .ghost()
            .w_full()
            .h(px(THEME_ROW_HEIGHT))
            .px_2()
            .accessibility_label(self.text(tr!("terminal_theme_selection", theme = name.as_str())))
            .track_focus(&editor.terminal.theme_trigger)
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
                    fields.show_theme_picker = true;
                    fields.theme_back.focus(window, cx);
                    cx.notify();
                }
            }))
    }

    pub(super) fn terminal_theme_panel(
        &self,
        panel: Div,
        editor: &Editor,
        disabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let fields = &editor.terminal;
        let draft = editor.draft;
        panel
            .capture_key_down(cx.listener(move |hosts, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    hosts.close_theme_picker(draft, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                ui::inspector_header()
                    .pl_3()
                    .gap_2()
                    .child(
                        ui::icon_button(
                            "back-from-host-theme",
                            IconName::ArrowLeft,
                            if editor.group.is_some() {
                                self.text(tr!("return_to_group_details"))
                            } else {
                                self.text(tr!("return_to_host_details"))
                            },
                        )
                        .ghost()
                        .track_focus(&fields.theme_back)
                        .on_click(cx.listener(
                            move |hosts, _, window, cx| {
                                hosts.close_theme_picker(draft, window, cx);
                            },
                        )),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("select_terminal_theme"))),
                    ),
            )
            .child(
                ui::vertical_scroll(div().id("host-terminal-themes"), &fields.theme_scroll)
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .child(
                        ui::section_surface()
                            .gap_2()
                            .child(
                                theme_option(
                                    "host-theme-inherited",
                                    self.inherited_terminal_theme(editor, cx),
                                    fields.theme.is_none(),
                                    self.text(tr!("inherit_setting")),
                                )
                                .h(px(THEME_ROW_HEIGHT))
                                .disabled(disabled)
                                .on_click(cx.listener(
                                    move |hosts, _, window, cx| {
                                        hosts.set_terminal_theme(draft, None, window, cx);
                                    },
                                )),
                            )
                            .children(THEMES.map(|theme| {
                                theme_button(theme, fields.theme == Some(theme), &self.messages)
                                    .h(px(THEME_ROW_HEIGHT))
                                    .disabled(disabled)
                                    .on_click(cx.listener(move |hosts, _, window, cx| {
                                        hosts.set_terminal_theme(draft, Some(theme), window, cx);
                                    }))
                            })),
                    ),
            )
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
        if fields.theme != theme {
            fields.theme = theme;
            self.schedule_editor_save(cx);
        }
        self.close_theme_picker(draft, window, cx);
    }

    fn close_theme_picker(&mut self, draft: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = self.terminal_fields_mut(draft) else {
            return;
        };
        fields.show_theme_picker = false;
        fields.theme_trigger.focus(window, cx);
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
