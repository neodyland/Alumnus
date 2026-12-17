use alumnus_client_core::private_vault::Identity;
use gpui::{App, Div, Window, div, prelude::*, px};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::Input,
};
use gpui_kit_assets::IconName;

use crate::{
    hosts::{Editor, Hosts, Library, ProfileFields, Uuid},
    tr,
    ui::{self, FIELD_HEIGHT, MUTED, SURFACE},
};

impl Hosts {
    pub(in crate::hosts) fn inherited_identity<'a>(
        &self,
        library: Library,
        identity: Option<Uuid>,
        username: &str,
        cx: &'a App,
    ) -> Option<&'a Identity> {
        let cloud = match library {
            Library::Local => None,
            Library::Cloud(id) => Some(id),
            Library::Team(..) => return None,
        };
        self.keychain
            .read(cx)
            .identity_in_scope(cloud, identity?)
            .filter(|identity| username.is_empty() || username == identity.username)
    }

    fn profile_inherited_identity<'a>(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        cx: &'a App,
    ) -> Option<&'a Identity> {
        if profile.use_host_defaults || profile.use_host_credentials {
            return None;
        }
        self.inherited_identity(
            editor.library,
            self.group_defaults(editor.library, profile.group_id)
                .identity,
            profile.username.read(cx).value().trim(),
            cx,
        )
    }

    fn uses_inherited_identity(&self, profile: &ProfileFields, cx: &App) -> bool {
        if profile.dormant_username.is_some() {
            return true;
        }
        let form = &profile.credentials;
        profile.username.read(cx).value().trim().is_empty()
            && (form.ready || form.association.is_none())
            && form.key.is_none()
            && form.password.read(cx).value().is_empty()
            && !self.has_linked_identity(profile, cx)
    }

    pub(in crate::hosts) fn refresh_inherited_username(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lost_inheritance = self.editor.as_ref().is_some_and(|editor| {
            editor.profile.as_ref().is_some_and(|profile| {
                profile.dormant_username.is_some()
                    && self
                        .profile_inherited_identity(editor, profile, cx)
                        .is_none()
            })
        });
        if lost_inheritance
            && let Some(profile) = self
                .editor
                .as_mut()
                .and_then(|editor| editor.profile.as_mut())
        {
            profile.resume_host_username(window, cx);
            self.refresh_profile_credentials(window, cx);
        }
        let Some(editor) = &self.editor else { return };
        let Some(profile) = &editor.profile else {
            return;
        };
        let placeholder = match self.profile_inherited_identity(editor, profile, cx) {
            Some(identity)
                if self.uses_inherited_identity(profile, cx)
                    && identity.label != identity.username =>
            {
                self.text(tr!(
                    "inherited_identity_placeholder",
                    identity = identity.label.as_str(),
                    username = identity.username.as_str()
                ))
            }
            Some(identity) => identity.username.clone(),
            None => self.text(tr!("username")),
        };
        let mut previous = profile.credentials.username_placeholder.borrow_mut();
        if *previous != placeholder {
            previous.clone_from(&placeholder);
            profile.username.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
    }

    pub(in crate::hosts) fn profile_credentials(
        &self,
        editor: &Editor,
        profile: &ProfileFields,
        writable: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let editable = writable && self.can_edit_draft();
        let storage = self.team_credential_storage(
            editor,
            profile,
            editable,
            alumnus_sync_protocol::CredentialProtocol::Ssh,
            cx,
        );
        if self.uses_shared_team_credentials(editor, cx) {
            return div().children(storage);
        }
        let editable = if matches!(editor.library, Library::Team(..)) {
            self.can_edit_draft() && profile.credentials.ready
        } else {
            editable
        };
        let inherited = self.profile_inherited_identity(editor, profile, cx);
        let inherited_identity = inherited.is_some() && self.uses_inherited_identity(profile, cx);
        let preferred = profile.dormant_username.is_some();
        let linked_identity = !preferred && self.has_linked_identity(profile, cx);
        let has_username = !profile.username.read(cx).value().trim().is_empty();
        let overrides_credentials = profile.use_host_credentials
            || has_username
            || linked_identity
            || profile.credentials.key.is_some()
            || !profile.credentials.password.read(cx).value().is_empty();
        let can_restore = !profile.use_host_defaults
            && !preferred
            && overrides_credentials
            && self
                .inherited_identity(
                    editor.library,
                    self.group_defaults(editor.library, profile.group_id)
                        .identity,
                    "",
                    cx,
                )
                .is_some();
        let draft = editor.draft;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .children(storage)
            .children(
                (!preferred)
                    .then(|| self.identity_suggestion(profile, cx))
                    .flatten(),
            )
            .when(!linked_identity, |body| {
                let clear_inherited = preferred || !has_username && inherited.is_some();
                let clear = editable && (has_username || clear_inherited);
                let input = Styled::h(
                    Input::new(&profile.username)
                        .aria_label(self.text(tr!("username")))
                        .prefix(
                            ui::icon(
                                if inherited_identity {
                                    IconName::Contact
                                } else {
                                    IconName::User
                                },
                                14.,
                            )
                            .text_color(MUTED.rgb()),
                        )
                        .disabled(!editable)
                        .bg(SURFACE.rgb())
                        .when(clear, |input| {
                            input.suffix(
                                div()
                                    .id("profile-username-clear")
                                    .opacity(0.)
                                    .group_hover("profile-username", |style| style.opacity(1.))
                                    .child(
                                        ui::icon_button(
                                            "clear-profile-username",
                                            IconName::X,
                                            if clear_inherited {
                                                self.text(tr!("clear_inherited_credentials"))
                                            } else {
                                                self.text(tr!("clear_host_username"))
                                            },
                                        )
                                        .ghost()
                                        .size(px(24.))
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                if clear_inherited {
                                                    this.set_group_credentials(
                                                        draft, false, window, cx,
                                                    );
                                                } else {
                                                    this.clear_host_username(draft, window, cx);
                                                }
                                            }),
                                        ),
                                    ),
                            )
                        }),
                    px(FIELD_HEIGHT),
                );
                let field = div().relative().group("profile-username").child(input);
                body.child(
                    self.username_identity_picker(editor, profile, field, editable, window, cx),
                )
            })
            .when(!preferred && !inherited_identity, |body| {
                body.child(self.credential_fields(profile, window, cx))
            })
            .when(editable && can_restore, |body| {
                body.child(
                    Button::new("restore-group-credentials")
                        .link()
                        .self_start()
                        .label(self.text(tr!("use_inherited_credentials")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_group_credentials(draft, true, window, cx);
                        })),
                )
            })
    }

    fn set_group_credentials(
        &mut self,
        draft: Uuid,
        inherit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.editor.as_ref().filter(|editor| editor.draft == draft) else {
            return;
        };
        if self.pending
            || self.delete.is_some()
            || self.moving_storage
            || !self.cloud.can_write(editor.library)
        {
            return;
        }
        self.flush_profile_credentials(cx);
        if let Some(profile) = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)
            .and_then(|editor| editor.profile.as_mut())
        {
            profile.use_host_credentials = !inherit;
            if inherit && profile.dormant_username.is_none() {
                let username = profile.username.read(cx).value().trim().to_owned();
                profile.dormant_username = Some(username);
                profile
                    .username
                    .update(cx, |input, cx| input.set_value("", window, cx));
            } else if !inherit {
                profile.resume_host_username(window, cx);
            }
            self.refresh_profile_credentials(window, cx);
            self.schedule_editor_save(cx);
        }
    }

    fn clear_host_username(&mut self, draft: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some((library, input)) = self
            .editor
            .as_mut()
            .filter(|editor| editor.draft == draft)
            .and_then(|editor| {
                let profile = editor.profile.as_mut()?;
                profile.credentials.username_picker.reset();
                profile.dormant_username = None;
                Some((editor.library, profile.username.clone()))
            })
        else {
            return;
        };
        self.flush_profile_credentials(cx);
        input.update(cx, |input, cx| input.set_value("", window, cx));
        if matches!(library, Library::Team(..)) {
            self.update_team_username(window, cx);
        }
        self.refresh_profile_credentials(window, cx);
        self.schedule_editor_save(cx);
    }
}
