use std::{cell::RefCell, time::Duration};

use alumnus_client_core::ssh::{
    RemotePlatform,
    key_export::{DEFAULT_DIRECTORY, DEFAULT_FILENAME, DEFAULT_SCRIPT, KeyExport},
};
use gpui::{
    App, Div, Entity, FontWeight, ScrollHandle, Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{InputState, TextareaState},
};
use gpui_kit_assets::IconName;

use super::{
    Document, Hosts, Library, Uuid,
    connection_picker::{Picker, PickerTarget},
    tabs::{RecentHost, ServiceSession},
};
use crate::{
    keychain::{ExportKeyRequested, KeyEntry},
    sessions::{Session, SessionEvent},
    tr,
    ui::{self, MUTED},
};

pub(super) struct ExportPanel {
    key: KeyEntry,
    location: String,
    cloud: Option<Uuid>,
    host: Option<RecentHost>,
    pub(super) picker: Option<Picker>,
    pub(super) picker_open: bool,
    picker_motion: RefCell<ui::PanelMotion>,
    directory: Entity<InputState>,
    filename: Entity<InputState>,
    script: Entity<TextareaState>,
    scroll: ScrollHandle,
    advanced: bool,
    advanced_motion: RefCell<ui::PanelMotion>,
    closed: bool,
    unavailable: bool,
    running: Option<ExportSession>,
    success: Option<Task<()>>,
    _inputs: [Subscription; 3],
}

struct ExportSession {
    connection: Entity<Session>,
    _observe: Subscription,
    _events: Subscription,
}

impl ExportPanel {
    fn windows(&self, hosts: &Hosts) -> bool {
        self.host
            .and_then(|host| hosts.saved_target(host))
            .and_then(|target| {
                hosts
                    .library_store
                    .database
                    .as_ref()?
                    .remote_platform(&target.host, target.port)
            })
            == Some(RemotePlatform::Windows)
    }

    fn export(&self, hosts: &Hosts, cx: &App) -> KeyExport {
        if self.windows(hosts) {
            return KeyExport {
                directory: DEFAULT_DIRECTORY.into(),
                filename: DEFAULT_FILENAME.into(),
                public_key: self.key.public_key.clone(),
                script: DEFAULT_SCRIPT.into(),
            };
        }
        KeyExport {
            directory: self.directory.read(cx).value().to_string(),
            filename: self.filename.read(cx).value().to_string(),
            public_key: self.key.public_key.clone(),
            script: self.script.read(cx).value().replace("\r\n", "\n"),
        }
    }
}

impl Hosts {
    pub(super) fn open_key_export(
        &mut self,
        request: &ExportKeyRequested,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.key_export.as_ref().is_some_and(|panel| !panel.closed) {
            return;
        }
        let directory = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_DIRECTORY));
        let filename = cx.new(|cx| InputState::new(window, cx).default_value(DEFAULT_FILENAME));
        let script = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(8)
                .default_value(DEFAULT_SCRIPT)
        });
        let inputs = [
            cx.observe(&directory, |_, _, cx| cx.notify()),
            cx.observe(&filename, |_, _, cx| cx.notify()),
            cx.observe(&script, |_, _, cx| cx.notify()),
        ];
        self.key_export = Some(ExportPanel {
            key: request.0.clone(),
            location: request.1.clone(),
            cloud: request.2,
            host: None,
            picker: None,
            picker_open: false,
            picker_motion: RefCell::default(),
            directory,
            filename,
            script,
            scroll: ScrollHandle::new(),
            advanced: false,
            advanced_motion: RefCell::default(),
            closed: false,
            unavailable: false,
            running: None,
            success: None,
            _inputs: inputs,
        });
        self.keychain
            .update(cx, |keys, cx| keys.show_export(true, cx));
        cx.notify();
    }

    fn open_key_export_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = self.new_connection_picker(PickerTarget::KeyExport, window, cx);
        if let Some(panel) = &mut self.key_export {
            picker.focus(window, cx);
            panel.picker = Some(picker);
            panel.picker_open = true;
            panel.picker_motion.get_mut().set_open(true);
            cx.notify();
        }
    }

    pub(super) fn choose_key_export_host(
        &mut self,
        library: Library,
        id: Uuid,
        cx: &mut Context<Self>,
    ) {
        if let Some(panel) = &mut self.key_export {
            panel.host = Some(RecentHost { library, id });
            panel.unavailable = false;
            self.close_key_export_picker(cx);
        }
    }

    pub(super) fn close_key_export_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.key_export {
            panel.picker_open = false;
            panel.picker_motion.get_mut().set_open(false);
            cx.notify();
        }
    }

    pub(super) fn close_key_export(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.key_export else {
            return;
        };
        if !panel.closed {
            panel.closed = true;
            if panel.success.is_none()
                && let Some(running) = &panel.running
            {
                running
                    .connection
                    .update(cx, |session, cx| session.disconnect(cx));
            }
            self.key_export_motion.set_open(false);
            if cx.reduce_motion() {
                self.key_export = None;
                self.keychain
                    .update(cx, |keys, cx| keys.show_export(false, cx));
            }
            cx.notify();
        }
    }

    pub(super) fn discard_cloud_key_export(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.key_export.as_ref().is_some_and(|panel| {
            panel.cloud == Some(id)
                || panel
                    .host
                    .is_some_and(|host| host.library.connection() == Some(id))
        }) {
            self.close_key_export(cx);
            self.key_export = None;
            self.keychain
                .update(cx, |keys, cx| keys.show_export(false, cx));
        }
    }

    fn start_key_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self
            .key_export
            .as_ref()
            .filter(|panel| !panel.closed && !panel.picker_open && panel.running.is_none())
        else {
            return;
        };
        let Some(host) = panel.host else { return };
        let export = panel.export(self, cx);
        if export.validate().is_err() {
            return;
        }
        let connection = self.saved_host(host).and_then(|profile| {
            self.create_service_session(
                host.library,
                profile,
                ServiceSession::KeyExport(export),
                window,
                cx,
            )
        });
        let panel = self.key_export.as_mut().expect("the export form is open");
        let Some(connection) = connection else {
            panel.unavailable = true;
            cx.notify();
            return;
        };
        let events = cx.subscribe_in(
            &connection,
            window,
            |hosts, _, event, window, cx| match event {
                SessionEvent::Close => hosts.close_key_export(cx),
                SessionEvent::AddKey => {
                    hosts.close_key_export(cx);
                    hosts.keychain.update(cx, |keys, cx| keys.add(window, cx));
                }
                SessionEvent::KeyExported => hosts.finish_key_export(cx),
                _ => {}
            },
        );
        panel.running = Some(ExportSession {
            _observe: cx.observe(&connection, |_, _, cx| cx.notify()),
            _events: events,
            connection: connection.clone(),
        });
        connection.update(cx, |session, cx| session.activate(true, window, cx));
        cx.notify();
    }

    fn finish_key_export(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.key_export.as_mut().filter(|panel| !panel.closed) {
            crate::library_usage::record(
                vec![crate::library_usage::Item::Key(panel.cloud, panel.key.id)],
                cx,
            );
            let duration = Duration::from_millis(850);
            let clock = cx.background_executor().clone();
            panel.success = Some(cx.spawn(async move |hosts, cx| {
                clock.timer(duration).await;
                let _ = hosts.update(cx, |hosts, cx| hosts.close_key_export(cx));
            }));
            cx.notify();
        }
    }

    pub(super) fn keychain_workspace(
        &mut self,
        narrow: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = self.key_export.as_ref().is_some_and(|panel| !panel.closed);
        let offset = self.key_export_motion.offset(open, window, cx);
        if offset.is_none() && self.key_export.take().is_some() {
            let keychain = self.keychain.clone();
            cx.defer(move |cx| keychain.update(cx, |keys, cx| keys.show_export(false, cx)));
        }
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when(!narrow || !open, |body| body.child(self.keychain.clone()))
            .when_some(
                self.key_export.as_ref().zip(offset),
                |body, (panel, offset)| {
                    let inspector =
                        self.key_export_panel(panel, narrow, window, cx)
                            .when(!open, |panel| {
                                panel
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .when(narrow, |panel| panel.left_0())
                            });
                    body.child(ui::slide_panel(inspector, offset, !open))
                },
            )
    }

    fn key_export_panel(
        &self,
        panel: &ExportPanel,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let picker_offset = panel
            .picker_motion
            .borrow_mut()
            .offset(panel.picker_open, window, cx);
        ui::inspector_panel(narrow)
            .relative()
            .overflow_hidden()
            .child(
                ui::inspector_header()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(ui::inspector_title(self.text(tr!("key_export_title"))))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(ui::TEXT_SM))
                                    .text_color(MUTED.rgb())
                                    .child(panel.location.clone()),
                            ),
                    )
                    .child(
                        ui::inspector_close("close-key-export", self.text(tr!("close")))
                            .on_click(cx.listener(|hosts, _, _, cx| hosts.close_key_export(cx))),
                    ),
            )
            .map(|content| {
                if let Some(running) = &panel.running {
                    content.child(running.connection.clone())
                } else {
                    content
                        .child(self.key_export_form(panel, window, cx))
                        .child(
                            div()
                                .p_4()
                                .bg(ui::SURFACE.rgb())
                                .border_t_1()
                                .border_color(ui::DIVIDER.rgb())
                                .child(
                                    Button::new("start-key-export")
                                        .primary()
                                        .w_full()
                                        .h(px(ui::FIELD_HEIGHT))
                                        .label(self.text(tr!("key_export_action")))
                                        .disabled(
                                            panel.picker_open
                                                || panel.host.is_none()
                                                || panel.export(self, cx).validate().is_err(),
                                        )
                                        .on_click(cx.listener(|hosts, _, window, cx| {
                                            hosts.start_key_export(window, cx);
                                        })),
                                ),
                        )
                }
            })
            .when_some(
                panel.picker.as_ref().zip(picker_offset),
                |inspector, (picker, offset)| {
                    inspector.child(ui::slide_panel(
                        div().absolute().inset_0().bg(ui::CANVAS.rgb()).child(
                            self.connection_picker_view(PickerTarget::KeyExport, picker, cx),
                        ),
                        offset,
                        !panel.picker_open,
                    ))
                },
            )
    }

    fn key_export_form(
        &self,
        panel: &ExportPanel,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let windows = panel.windows(self);
        let host = panel
            .host
            .and_then(|host| self.saved_host(host))
            .and_then(|document| {
                if let Document::Profile { name, .. } = document {
                    Some(name.clone())
                } else {
                    None
                }
            });
        let title = self.text(tr!(
            "key_type_value",
            algorithm = panel.key.algorithm_label()
        ));
        let advanced_offset = panel
            .advanced_motion
            .borrow_mut()
            .offset(panel.advanced, window, cx);
        ui::vertical_scroll(div().id("key-export-options"), &panel.scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p_3()
            .gap_4()
            .child(ui::section_surface().p_2().child(ui::record_card_content(
                if panel.key.is_windows_hello() {
                    IconName::FingerprintPattern
                } else {
                    IconName::Key
                },
                panel.key.label.clone(),
                Some(title),
            )))
            .child(
                ui::section_surface()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                ui::field_frame(
                                    div().flex_1().min_w_0().flex().items_center(),
                                    false,
                                )
                                .child(
                                    div().truncate().min_w_0().text_color(MUTED.rgb()).child(
                                        host.unwrap_or_else(|| {
                                            self.text(tr!("key_export_destination"))
                                        }),
                                    ),
                                ),
                            )
                            .child(
                                Button::new("pick-key-export-host")
                                    .ghost()
                                    .text_color(ui::ACCENT.rgb())
                                    .label(self.text(tr!("sftp_select_host_title")))
                                    .disabled(panel.picker_open)
                                    .on_click(cx.listener(|hosts, _, window, cx| {
                                        hosts.open_key_export_picker(window, cx);
                                    })),
                            ),
                    )
                    .when(!windows, |section| {
                        section
                            .child(
                                ui::FloatingField::input(
                                    &panel.directory,
                                    self.text(tr!("key_export_directory")),
                                )
                                .disabled(panel.picker_open),
                            )
                            .child(
                                ui::FloatingField::input(
                                    &panel.filename,
                                    self.text(tr!("key_export_filename")),
                                )
                                .disabled(panel.picker_open),
                            )
                    })
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .p_3()
                            .rounded(px(ui::SECTION_RADIUS))
                            .bg(ui::CONTROL.rgb())
                            .child(ui::icon(IconName::Info, 14.).text_color(MUTED.rgb()))
                            .child(div().flex_1().min_w_0().whitespace_normal().child(
                                if windows {
                                    self.text(tr!("key_export_windows"))
                                } else {
                                    self.text(tr!("key_export_unix"))
                                },
                            )),
                    )
                    .when(panel.unavailable, |section| {
                        section.child(
                            div()
                                .text_color(ui::ERROR.rgb())
                                .child(self.text(tr!("key_export_host_unavailable"))),
                        )
                    }),
            )
            .when(!windows, |view| {
                view.child(
                    ui::section_surface()
                        .p_2()
                        .gap_0()
                        .child(
                            Button::new("key-export-advanced")
                                .ghost()
                                .w_full()
                                .aria_expanded(panel.advanced)
                                .disabled(panel.picker_open)
                                .accessibility_label(self.text(tr!("key_export_advanced")))
                                .child(
                                    div()
                                        .flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(self.text(tr!("key_export_advanced")))
                                        .child(ui::icon(
                                            if panel.advanced {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            },
                                            16.,
                                        )),
                                )
                                .on_click(cx.listener(|hosts, _, _, cx| {
                                    if let Some(panel) = &mut hosts.key_export {
                                        panel.advanced = !panel.advanced;
                                        panel.advanced_motion.get_mut().set_open(panel.advanced);
                                    }
                                    cx.notify();
                                })),
                        )
                        .when_some(advanced_offset, |section, offset| {
                            section.child(ui::reveal_row(
                                172.,
                                12.,
                                offset,
                                ui::FloatingField::textarea(
                                    &panel.script,
                                    self.text(tr!("key_export_script")),
                                    px(172.),
                                )
                                .disabled(!panel.advanced || panel.picker_open),
                            ))
                        }),
                )
            })
    }
}
