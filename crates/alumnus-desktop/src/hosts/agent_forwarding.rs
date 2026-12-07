use alumnus_client_core::ssh::agent_forwarding;
use gpui::{Div, Entity, FocusHandle, SharedString, Window, div, prelude::*};
use gpui_component::menu::PopupMenu;
use gpui_kit_assets::IconName;

use super::{Hosts, Uuid};
use crate::{
    tr,
    ui::{self, value_menu},
};

pub(super) struct AgentForwardingField {
    focus: FocusHandle,
    menu: Option<Entity<PopupMenu>>,
    association: Option<String>,
    enabled: bool,
    loading: bool,
    pub(super) saving: bool,
    load_failed: bool,
}

impl AgentForwardingField {
    pub(super) fn new(cx: &mut Context<Hosts>) -> Self {
        Self {
            focus: cx.focus_handle(),
            menu: None,
            association: None,
            enabled: false,
            loading: false,
            saving: false,
            load_failed: false,
        }
    }

    pub(super) fn show_collapsed(&self) -> bool {
        self.enabled || self.saving || self.load_failed
    }
}

impl Hosts {
    pub(super) fn refresh_agent_forwarding(&mut self, cx: &mut Context<Self>) {
        let association = self
            .editor_profile_target(cx)
            .and_then(|(library, id, target)| {
                let scope = self.credential_scope(library)?;
                Some(agent_forwarding::preference_id(&scope, id, &target))
            });
        let Some(editor) = &mut self.editor else {
            return;
        };
        let Some(profile) = &mut editor.profile else {
            return;
        };
        let field = &mut profile.agent_forwarding;
        if field.association == association {
            return;
        }
        field.association = association.clone();
        field.enabled = false;
        field.loading = association.is_some();
        field.saving = false;
        field.load_failed = false;
        field.menu = None;
        let Some(association) = association else {
            return;
        };
        let draft = editor.draft;
        let lookup = association.clone();
        let work = self
            .runtime
            .spawn_blocking(move || agent_forwarding::is_enabled(&lookup));
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(field) = this.agent_forwarding_mut(draft)
                    && field.association.as_ref() == Some(&association)
                    && field.loading
                {
                    field.loading = false;
                    match result {
                        Ok(Ok(enabled)) => field.enabled = enabled,
                        _ => field.load_failed = true,
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn agent_forwarding_field(
        &self,
        draft: Uuid,
        field: &AgentForwardingField,
        writable: bool,
        cx: &Context<Self>,
    ) -> Div {
        let enabled = writable && field.association.is_some() && !field.loading && !field.saving;
        let label: SharedString = self.text(tr!("agent_forwarding")).into();
        let value = self.agent_forwarding_label(field.enabled);
        let accessible_name = self.text(tr!(
            "field_value",
            label = label.as_str(),
            value = value.as_str()
        ));
        value_menu::Field {
            id: "agent-forwarding",
            popup_id: "agent-forwarding-menu-open",
            glyph: IconName::LockKeyhole,
            label,
            value,
            accessible_name,
            focus: &field.focus,
            menu: field.menu.clone(),
            chevron: false,
            enabled,
            loading: field.saving,
        }
        .render(cx.listener(move |this, _, window, cx| {
            this.open_agent_forwarding_menu(draft, window, cx);
        }))
        .when(field.load_failed, |field| {
            field.child(
                div()
                    .pt_1()
                    .text_size(gpui::px(crate::ui::TEXT_XS))
                    .text_color(ui::ERROR.rgb())
                    .child(self.text(tr!("agent_forwarding_load_failed"))),
            )
        })
    }

    fn agent_forwarding_label(&self, enabled: bool) -> SharedString {
        self.text(if enabled {
            tr!("option_enabled")
        } else {
            tr!("option_disabled")
        })
        .into()
    }

    fn open_agent_forwarding_menu(
        &mut self,
        draft: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.editable_agent_forwarding(draft) else {
            return;
        };
        if field.menu.is_some() {
            return;
        }
        let label: SharedString = self.text(tr!("agent_forwarding")).into();
        let entity = cx.weak_entity();
        let menu = value_menu::open(
            window,
            cx,
            label.clone(),
            field.focus.clone(),
            |menu| {
                [true, false].into_iter().fold(menu, |menu, enabled| {
                    let entity = entity.clone();
                    menu.item(
                        value_menu::option(label.clone(), self.agent_forwarding_label(enabled))
                            .checked(!field.load_failed && field.enabled == enabled)
                            .on_click(move |_, _, cx| {
                                let _ = entity.update(cx, |this, cx| {
                                    this.save_agent_forwarding(draft, enabled, cx);
                                });
                            }),
                    )
                })
            },
            move |hosts| {
                hosts
                    .agent_forwarding_mut(draft)
                    .map(|field| &mut field.menu)
            },
        );
        if let Some(field) = self.agent_forwarding_mut(draft) {
            field.menu = Some(menu);
            cx.notify();
        }
    }

    fn save_agent_forwarding(&mut self, draft: Uuid, enabled: bool, cx: &mut Context<Self>) {
        let Some(field) = self.editable_agent_forwarding(draft) else {
            return;
        };
        if field.enabled == enabled && !field.load_failed {
            return;
        }
        let Some(association) = field.association.clone() else {
            return;
        };
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        let connection = self
            .editor
            .as_ref()
            .and_then(|editor| editor.library.connection());
        if let Some(field) = self.agent_forwarding_mut(draft) {
            field.saving = true;
            cx.notify();
        }
        let write = association.clone();
        let work = self.runtime.spawn(async move {
            agent_forwarding::save_for_connection(&store, connection, write, enabled).await
        });
        cx.spawn(async move |this, cx| {
            let saved = matches!(work.await, Ok(Ok(())));
            let _ = this.update(cx, |this, cx| {
                if let Some(field) = this.agent_forwarding_mut(draft)
                    && field.association.as_ref() == Some(&association)
                {
                    field.saving = false;
                    if saved {
                        field.enabled = enabled;
                        field.load_failed = false;
                    }
                }
                if !saved {
                    this.error = Some(this.text(tr!("agent_forwarding_save_failed")));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn editable_agent_forwarding(&self, draft: Uuid) -> Option<&AgentForwardingField> {
        let editor = self
            .editor
            .as_ref()
            .filter(|editor| editor.draft == draft)?;
        let field = &editor.profile.as_ref()?.agent_forwarding;
        (self.can_edit_draft()
            && self.cloud.can_write(editor.library)
            && field.association.is_some()
            && !field.loading
            && !field.saving)
            .then_some(field)
    }

    fn agent_forwarding_mut(&mut self, draft: Uuid) -> Option<&mut AgentForwardingField> {
        let editor = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)?;
        Some(&mut editor.profile.as_mut()?.agent_forwarding)
    }
}
