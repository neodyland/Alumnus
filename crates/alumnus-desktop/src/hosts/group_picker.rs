use alumnus_sync_protocol::TerminalEncoding;
use gpui::{
    AnyElement, Div, Entity, FontWeight, SharedString, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use uuid::Uuid;

use super::{Hosts, Library};
use crate::{
    terminal::encoding::{ENCODINGS, label as encoding_label},
    tr,
    ui::{
        self, FIELD_ICON_GAP, MUTED, SURFACE,
        search_select::{Confirm, SearchSelect, SearchSelectField, SearchSelectMenu, choice_row},
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    Group,
    Key,
    Identity,
    Encoding,
    StartupSnippet,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Record(Uuid),
    Encoding(Option<TerminalEncoding>),
}

pub(super) struct Picker {
    kind: Pick,
    select: Entity<SearchSelect>,
    _subscriptions: [Subscription; 2],
}

impl Picker {
    pub(super) fn new(
        kind: Pick,
        draft: Uuid,
        messages: &NativeI18n,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) -> Self {
        let placeholder = match kind {
            Pick::Group => messages.format(&tr!("parent_group")),
            Pick::Key => messages.format(&tr!("key_field")),
            Pick::Identity => messages.format(&tr!("identity_field")),
            Pick::Encoding => String::new(),
            Pick::StartupSnippet => messages.format(&tr!("startup_snippet")),
        };
        let select = cx.new(|cx| SearchSelect::new(placeholder, window, cx));
        let subscriptions = [
            cx.observe(&select, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &select,
                window,
                move |hosts, select, _: &Confirm, window, cx| {
                    if !hosts
                        .editor
                        .as_ref()
                        .is_some_and(|editor| editor.draft == draft)
                    {
                        return;
                    }
                    let select = select.read(cx);
                    let choices = hosts.choices(kind, select.query(cx).as_str(), cx);
                    let index =
                        select.selected_index(hosts.initial_choice(kind, &choices), choices.len());
                    if let Some(&(choice, _)) = choices.get(index) {
                        hosts.select_choice(kind, choice, window, cx);
                    }
                },
            ),
        ];
        Self {
            kind,
            select,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn set_display(&self, text: String, window: &mut Window, cx: &mut Context<Hosts>) {
        self.select
            .update(cx, |select, cx| select.set_display(text, window, cx));
    }

    pub(super) fn set_encoding_placeholder(
        &self,
        encoding: TerminalEncoding,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) {
        self.set_placeholder(encoding_label(encoding), window, cx);
    }

    pub(super) fn set_placeholder(
        &self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Hosts>,
    ) {
        self.select
            .update(cx, |select, cx| select.set_placeholder(text, window, cx));
    }

    pub(super) fn clear_query(&self, window: &mut Window, cx: &mut Context<Hosts>) {
        self.select
            .update(cx, |select, cx| select.reset_input("", window, cx));
    }
}

impl Hosts {
    fn choices(&self, kind: Pick, query: &str, cx: &Context<Self>) -> Vec<(Choice, String)> {
        let query = query.trim().to_lowercase();
        match kind {
            Pick::Group => self
                .editor
                .as_ref()
                .into_iter()
                .flat_map(|editor| {
                    self.groups(editor.library).filter(|(id, _)| {
                        editor.group.is_none()
                            || !alumnus_sync_protocol::group_ancestors(
                                self.library_documents(editor.library),
                                Some(*id),
                            )
                            .any(|ancestor| ancestor.key() == editor.key)
                    })
                })
                .filter(|(_, name)| name.to_lowercase().contains(&query))
                .map(|(id, name)| (Choice::Record(id), name.to_owned()))
                .collect(),
            Pick::Key => self
                .keychain
                .read(cx)
                .entries()
                .iter()
                .filter(|entry| entry.label.to_lowercase().contains(&query))
                .map(|entry| (Choice::Record(entry.id), entry.label.clone()))
                .collect(),
            Pick::Identity => self
                .editor
                .as_ref()
                .into_iter()
                .flat_map(|editor| self.group_identity_options(editor.library, cx))
                .filter(|(_, name)| name.to_lowercase().contains(&query))
                .map(|(id, name)| (Choice::Record(id), name))
                .collect(),
            Pick::Encoding => self
                .editor
                .as_ref()
                .filter(|editor| editor.shows_inherit_option())
                .map(|_| (Choice::Encoding(None), self.text(tr!("inherit_setting"))))
                .into_iter()
                .chain(ENCODINGS.into_iter().map(|encoding| {
                    (
                        Choice::Encoding(Some(encoding)),
                        encoding_label(encoding).to_owned(),
                    )
                }))
                .filter(|(_, label)| label.to_lowercase().contains(&query))
                .collect(),
            Pick::StartupSnippet => self
                .editor
                .as_ref()
                .into_iter()
                .flat_map(|editor| self.startup_snippet_choices(editor.library, &query))
                .map(|(id, label)| (Choice::Record(id), label))
                .collect(),
        }
    }

    fn initial_choice(&self, kind: Pick, choices: &[(Choice, String)]) -> usize {
        let selected = self.editor.as_ref().and_then(|editor| match kind {
            Pick::Encoding => Some(Choice::Encoding(if editor.shows_inherit_option() {
                editor.terminal.encoding
            } else {
                Some(editor.terminal.encoding.unwrap_or_default())
            })),
            Pick::Identity => editor.group.as_ref().and_then(|group| {
                group
                    .settings
                    .identity
                    .or_else(|| self.group_defaults(editor.library, group.parent).identity)
                    .map(Choice::Record)
            }),
            Pick::StartupSnippet => editor
                .connection
                .startup_snippet
                .or_else(|| {
                    self.group_defaults(editor.library, editor.inheritance_parent())
                        .startup_snippet
                })
                .map(Choice::Record),
            _ => None,
        });
        choices
            .iter()
            .position(|(choice, _)| Some(*choice) == selected)
            .unwrap_or_default()
    }

    pub(super) fn pick(
        &mut self,
        kind: Pick,
        id: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if matches!(kind, Pick::Identity | Pick::StartupSnippet)
            && (self.pending
                || self.delete.is_some()
                || self.moving_storage
                || !self.cloud.can_write(editor.library))
        {
            return;
        }
        match (kind, &mut editor.profile, &mut editor.group) {
            (Pick::Group, Some(profile), _) => {
                profile.group_id = id;
                if id.is_none() {
                    profile.resume_host_username(window, cx);
                }
            }
            (Pick::Group, _, Some(group)) => group.parent = id,
            (Pick::Identity, _, Some(group)) => group.settings.identity = id,
            (Pick::Key, Some(profile), _) if profile.credentials.ready => {
                profile.credentials.key = id
            }
            (Pick::StartupSnippet, _, _) => editor.connection.startup_snippet = id,
            _ => return,
        }
        self.focus.focus(window, cx);
        if kind == Pick::Group {
            self.refresh_profile_credentials(window, cx);
        }
        self.update_key_display(window, cx);
        if kind == Pick::Key {
            self.flush_profile_credentials(cx);
        }
        self.schedule_editor_save(cx);
    }

    fn select_choice(
        &mut self,
        kind: Pick,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match choice {
            Choice::Record(id) => self.pick(kind, Some(id), window, cx),
            Choice::Encoding(encoding) => self.set_terminal_encoding(encoding, window, cx),
        }
    }

    pub(super) fn parent_group_picker(
        &self,
        library: Library,
        parent: Option<Uuid>,
        picker: &Picker,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        if let Some((id, name)) = self.groups(library).find(|(id, _)| Some(*id) == parent) {
            return self
                .assigned_group(library, id, name, cx)
                .into_any_element();
        }
        self.search_picker(picker, true, None, window, cx)
    }

    pub(super) fn search_picker(
        &self,
        picker: &Picker,
        enabled: bool,
        clear_label: Option<String>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let kind = picker.kind;
        let (id, icon, label) = match kind {
            Pick::Group => (
                "parent-group-picker",
                IconName::LayoutGrid,
                self.text(tr!("choose_group")),
            ),
            Pick::Key => (
                "profile-key-picker",
                IconName::Key,
                self.text(tr!("key_field")),
            ),
            Pick::Identity => (
                "group-identity",
                IconName::Contact,
                self.text(tr!("identity_field")),
            ),
            Pick::Encoding => (
                "host-terminal-encoding",
                IconName::CodeXml,
                self.text(tr!("terminal_encoding")),
            ),
            Pick::StartupSnippet => (
                "startup-snippet-picker",
                IconName::Braces,
                self.text(tr!("startup_snippet")),
            ),
        };
        let select = picker.select.read(cx);
        let prefix = if kind == Pick::Encoding {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(14.))
                .rounded_full()
                .bg(MUTED.rgb())
                .child(ui::icon(icon, 10.).text_color(SURFACE.rgb()))
                .into_any_element()
        } else {
            ui::icon(icon, 14.)
                .text_color(MUTED.rgb())
                .into_any_element()
        };
        let menu = (enabled && select.is_open(window, cx)).then(|| {
            let choices = self.choices(kind, select.query(cx).as_str(), cx);
            let selected =
                select.selected_index(self.initial_choice(kind, &choices), choices.len());
            let empty = match kind {
                Pick::Group => self.text(tr!("no_matching_groups")),
                Pick::Key => self.text(tr!("no_matching_keys")),
                Pick::Identity => self.text(tr!("no_matching_identities")),
                Pick::Encoding => self.text(tr!("no_matching_encodings")),
                Pick::StartupSnippet => self.text(tr!("no_matching_snippets")),
            };
            let draft = self.editor.as_ref().map(|editor| editor.draft);
            let rows = choices
                .into_iter()
                .enumerate()
                .map(|(index, (choice, label))| {
                    let id = match choice {
                        Choice::Record(id) => SharedString::from(format!("picker-choice-{id}")),
                        Choice::Encoding(_) => SharedString::from(label.clone()),
                    };
                    choice_row(id, label, index == selected).on_click(cx.listener(
                        move |hosts, _, window, cx| {
                            if hosts.editor.as_ref().map(|editor| editor.draft) == draft {
                                hosts.select_choice(kind, choice, window, cx);
                            }
                        },
                    ))
                })
                .collect();
            SearchSelectMenu {
                rows,
                selected,
                empty,
            }
        });
        let clear = clear_label.map(|label| {
            ui::icon_button("clear-picker", IconName::X, label)
                .ghost()
                .on_click(cx.listener(move |this, _, window, cx| this.pick(kind, None, window, cx)))
        });
        SearchSelectField {
            id,
            label,
            prefix,
            chevron: false,
            enabled,
            clear,
            menu,
        }
        .render(&picker.select, &self.focus, cx)
    }

    fn assigned_group(&self, library: Library, id: Uuid, name: &str, cx: &Context<Self>) -> Div {
        ui::field_frame(div(), false)
            .flex()
            .items_center()
            .gap(px(FIELD_ICON_GAP))
            .child(ui::icon(IconName::LayoutGrid, 14.).text_color(MUTED.rgb()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.to_owned()),
            )
            .child(
                ui::icon_button(
                    "open-parent-group",
                    IconName::SquareArrowOutUpRight,
                    self.text(tr!("open_parent_group")),
                )
                .icon(ui::icon(IconName::SquareArrowOutUpRight, 13.))
                .ghost()
                .size(px(24.))
                .text_color(MUTED.rgb())
                .on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.open_group(library, id, window, cx)
                    }),
                ),
            )
            .child(
                ui::icon_button(
                    "clear-parent-group",
                    IconName::X,
                    self.text(tr!("clear_parent_group")),
                )
                .icon(ui::icon(IconName::X, 13.))
                .ghost()
                .size(px(24.))
                .text_color(MUTED.rgb())
                .on_click(
                    cx.listener(|this, _, window, cx| this.pick(Pick::Group, None, window, cx)),
                ),
            )
    }
}
