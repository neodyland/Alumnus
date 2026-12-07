use std::{
    ffi::{OsStr, OsString},
    rc::Rc,
};

use alumnus_client_core::ssh::sftp::{Location, Permissions};
use gpui::{App, Div, Entity, FontWeight, Subscription, WeakEntity, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
    switch::Switch,
};
use mf2::{Message, native::NativeI18n};
use tokio::runtime::Handle;
use uuid::Uuid;

use super::{FilePane, operations::message};
use crate::{
    tr,
    ui::{
        self,
        confirmation_dialog::{dialog_frame, dialog_heading},
    },
};

pub(super) enum Request {
    NewFolder(Location),
    Rename {
        directory: Location,
        name: OsString,
    },
    UploadAs {
        directory: Location,
        id: Uuid,
    },
    Permissions {
        path: Location,
        details: Permissions,
    },
}

struct Editor {
    request: Request,
    input: Option<Entity<InputState>>,
    mode: u32,
    saving: bool,
    error: Option<String>,
    pane: WeakEntity<FilePane>,
    runtime: Handle,
    messages: Rc<NativeI18n>,
    _input_events: Option<Subscription>,
}

impl FilePane {
    pub(super) fn open_editor(
        &self,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = cx.weak_entity();
        let (runtime, messages) = (self.runtime.clone(), self.messages.clone());
        window.defer(cx, move |window, cx| {
            if window.has_active_dialog(cx) || pane.upgrade().is_none() {
                return;
            }
            let editor = cx.new(|cx| Editor::new(request, pane, runtime, messages, window, cx));
            let input = editor.read(cx).input.clone();
            window.open_dialog(cx, move |dialog, _, _| {
                let (cancel, body) = (editor.clone(), editor.clone());
                let submit = editor.clone();
                dialog_frame(dialog)
                    .on_ok(move |_, window, cx| {
                        submit.update(cx, |editor, cx| {
                            if editor.input.is_none() {
                                editor.submit(window, cx);
                            }
                        });
                        false
                    })
                    .on_cancel(move |_, _, cx| !cancel.read(cx).saving)
                    .content(move |content, _, _| content.gap_0().child(body.clone()))
            });
            if let Some(input) = input {
                window.defer(cx, move |window, cx| {
                    input.update(cx, |input, cx| input.focus(window, cx));
                });
            }
        });
    }
}

impl Editor {
    fn new(
        request: Request,
        pane: WeakEntity<FilePane>,
        runtime: Handle,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial = match &request {
            Request::NewFolder(_) | Request::UploadAs { .. } => Some(String::new()),
            Request::Rename { name, .. } => Some(name.to_string_lossy().into_owned()),
            Request::Permissions { .. } => None,
        };
        let input = initial.map(|initial| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_value(initial, window, cx);
                input
            })
        });
        let input_events = input.as_ref().map(|input| {
            cx.subscribe_in(
                input,
                window,
                |editor: &mut Self, _, event, window, cx| match event {
                    InputEvent::Change => {
                        editor.error = None;
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => editor.submit(window, cx),
                    _ => {}
                },
            )
        });
        let mode = match &request {
            Request::Permissions { details, .. } => details.mode,
            _ => 0,
        };
        Self {
            request,
            input,
            mode,
            saving: false,
            error: None,
            pane,
            runtime,
            messages,
            _input_events: input_events,
        }
    }

    fn text(&self, msg: impl Message) -> String {
        self.messages.format(&msg)
    }

    fn missing_name(&self, cx: &App) -> bool {
        self.input
            .as_ref()
            .is_some_and(|input| input.read(cx).value().trim().is_empty())
    }

    fn submit(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.saving || self.missing_name(cx) {
            return;
        }
        let name = self.input.as_ref().map(|input| input.read(cx).value());
        let target = match &self.request {
            Request::NewFolder(directory) => directory
                .child(OsStr::new(name.as_deref().unwrap_or_default().trim()))
                .map(Change::Create),
            Request::Rename {
                directory,
                name: original,
            } => directory.child(original).and_then(|from| {
                directory
                    .child(OsStr::new(name.as_deref().unwrap_or_default().trim()))
                    .map(|to| Change::Rename(from, to))
            }),
            Request::Permissions { path, .. } => Ok(Change::Permissions(path.clone(), self.mode)),
            Request::UploadAs { directory, id } => directory
                .child(OsStr::new(name.as_deref().unwrap_or_default().trim()))
                .map(|path| Change::UploadAs(*id, path)),
        };
        let change = match target {
            Ok(Change::UploadAs(id, path)) => {
                let _ = self
                    .pane
                    .update(cx, |pane, cx| pane.upload_as(id, path, window, cx));
                let window_handle = window.window_handle();
                cx.defer(move |cx| {
                    let _ = window_handle.update(cx, |_, window, cx| window.close_dialog(cx));
                });
                return;
            }
            Ok(change) => change,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.saving = true;
        self.error = None;
        let task = self.runtime.spawn(async move {
            match change {
                Change::Create(path) => path.mkdir().await,
                Change::Rename(from, to) => from.rename(&to).await,
                Change::Permissions(path, mode) => path.chmod(mode).await,
                Change::UploadAs(..) => unreachable!(),
            }
            .map_err(message)
        });
        cx.spawn_in(window, async move |editor, cx| {
            let result = task.await.unwrap_or_else(|error| Err(error.to_string()));
            let _ = editor.update_in(cx, |editor, window, cx| match result {
                Ok(()) => {
                    let _ = editor.pane.update(cx, |pane, cx| pane.refresh(window, cx));
                    window.close_dialog(cx);
                }
                Err(error) => {
                    editor.saving = false;
                    editor.error = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn permission_switch(&self, label: String, flag: u32, cx: &Context<Self>) -> Switch {
        Switch::new(("sftp-permission", flag as usize))
            .accessibility_label(label)
            .checked(self.mode & flag != 0)
            .disabled(self.saving)
            .on_change(cx.listener(move |editor, &checked: &bool, _, cx| {
                if checked {
                    editor.mode |= flag;
                } else {
                    editor.mode &= !flag;
                }
                editor.error = None;
                cx.notify();
            }))
    }

    fn permissions(&self, path: &Location, details: &Permissions, cx: &mut Context<Self>) -> Div {
        let columns = [
            (4, self.text(tr!("sftp_read"))),
            (2, self.text(tr!("sftp_write"))),
            (1, self.text(tr!("sftp_execute"))),
        ];
        let rows = [
            (6, self.text(tr!("sftp_owner"))),
            (3, self.text(tr!("group"))),
            (0, self.text(tr!("sftp_others"))),
        ];
        let line = || {
            div()
                .flex()
                .items_center()
                .min_h(px(40.))
                .border_t_1()
                .border_color(ui::BORDER.rgb())
        };
        let heading = |label| div().font_weight(FontWeight::SEMIBOLD).child(label);
        let in_column = || {
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(84.))
                .flex_shrink_0()
        };
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .mb_3()
                    .child(ui::visible_text(&path.display(), false)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_h(px(36.))
                    .child(heading(self.text(tr!("sftp_file_access"))).flex_1())
                    .children(
                        columns
                            .iter()
                            .map(|(_, title)| in_column().child(heading(title.clone()))),
                    ),
            )
            .children(rows.into_iter().map(|(shift, label)| {
                line()
                    .child(
                        div()
                            .flex_1()
                            .text_color(ui::MUTED.rgb())
                            .child(label.clone()),
                    )
                    .children(columns.iter().map(|(bit, title)| {
                        in_column().child(self.permission_switch(
                            format!("{label} {title}"),
                            *bit << shift,
                            cx,
                        ))
                    }))
            }))
            .child(heading(self.text(tr!("sftp_ownership"))).mt_5().mb_2())
            .child(
                div().border_b_1().border_color(ui::BORDER.rgb()).children(
                    [
                        (self.text(tr!("sftp_user")), details.user.as_deref()),
                        (self.text(tr!("group")), details.group.as_deref()),
                    ]
                    .into_iter()
                    .map(|(label, value)| {
                        line()
                            .gap_2()
                            .text_color(ui::MUTED.rgb())
                            .child(div().flex_1().child(label))
                            .child(
                                div()
                                    .truncate()
                                    .child(ui::visible_text(value.unwrap_or("—"), false)),
                            )
                    }),
                ),
            )
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, label) = match self.request {
            Request::NewFolder(_) => (
                self.text(tr!("sftp_new_folder")),
                self.text(tr!("sftp_folder_name")),
            ),
            Request::Rename { .. } => (
                self.text(tr!("sftp_rename")),
                self.text(tr!("sftp_new_name")),
            ),
            Request::Permissions { .. } => (self.text(tr!("sftp_permissions")), String::new()),
            Request::UploadAs { .. } => (
                self.text(tr!("sftp_upload_as")),
                self.text(tr!("sftp_new_name")),
            ),
        };
        let missing = self.missing_name(cx);
        let body = match (&self.request, &self.input) {
            (Request::Permissions { path, details }, _) => {
                self.permissions(path, details, cx).into_any_element()
            }
            (_, Some(input)) => ui::FloatingField::input(input, format!("{label} *"))
                .aria_label(label)
                .always_raised()
                .background(ui::CANVAS)
                .invalid(self.error.is_some())
                .disabled(self.saving)
                .into_any_element(),
            _ => unreachable!(),
        };
        let feedback = self
            .error
            .clone()
            .or_else(|| missing.then(|| self.text(tr!("sftp_required"))));
        let action = match self.request {
            Request::Permissions { .. } => self.text(tr!("save")),
            Request::UploadAs { .. } => self.text(tr!("sftp_upload")),
            _ => self.text(tr!("sftp_confirm")),
        };
        div()
            .flex()
            .flex_col()
            .child(dialog_heading(
                title,
                self.text(tr!("close")),
                None,
                self.saving,
                window,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(30.))
                    .pt(px(30.))
                    .pb(px(30.))
                    .child(body)
                    .children(feedback.map(|message| {
                        div()
                            .mt_1()
                            .px_2()
                            .text_size(px(ui::TEXT_SM))
                            .text_color((if missing { ui::MUTED } else { ui::ERROR }).rgb())
                            .child(message)
                    }))
                    .child(
                        div().flex().justify_end().mt_5().child(
                            Button::new("sftp-confirm-edit")
                                .primary()
                                .h(px(ui::FIELD_HEIGHT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .label(action)
                                .loading(self.saving)
                                .disabled(self.saving || missing)
                                .on_click(
                                    cx.listener(|editor, _, window, cx| editor.submit(window, cx)),
                                ),
                        ),
                    ),
            )
    }
}

enum Change {
    Create(Location),
    Rename(Location, Location),
    Permissions(Location, u32),
    UploadAs(Uuid, Location),
}
