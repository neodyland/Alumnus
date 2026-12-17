use super::*;
use crate::hosts::Workspace;
use crate::{
    appearance::Appearance,
    library_usage::{Item, Page, Sort},
};

pub(in crate::hosts) struct KnownHosts {
    appearance: gpui::Entity<crate::appearance::Appearance>,
    pub(super) owner: gpui::WeakEntity<Hosts>,
    pub(super) runtime: tokio::runtime::Handle,
    pub(super) messages: Rc<NativeI18n>,
    pub(super) focus: gpui::FocusHandle,
    pub(super) store: Option<alumnus_client_core::store::Store>,
    pub(super) scroll: gpui::ScrollHandle,
    pub(super) preview_scroll: gpui::UniformListScrollHandle,
    pub(super) entries: Vec<(KnownHost, Item)>,
    pub(super) selected: Option<(String, u16)>,
    pub(super) preview: Option<Arc<ImportPreview>>,
    pub(super) removing: Option<KnownHost>,
    pub(super) notice: Option<Notice>,
    pub(super) busy: bool,
    pub(super) writing: bool,
}

pub(super) struct Notice {
    pub(super) text: String,
    pub(super) error: bool,
}

impl KnownHosts {
    pub(in crate::hosts) fn new(
        owner: gpui::WeakEntity<Hosts>,
        appearance: gpui::Entity<crate::appearance::Appearance>,
        runtime: tokio::runtime::Handle,
        messages: Rc<NativeI18n>,
        focus: gpui::FocusHandle,
    ) -> Self {
        Self {
            appearance,
            owner,
            runtime,
            messages,
            focus,
            store: None,
            scroll: gpui::ScrollHandle::new(),
            preview_scroll: gpui::UniformListScrollHandle::new(),
            entries: Vec::new(),
            selected: None,
            preview: None,
            removing: None,
            notice: None,
            busy: false,
            writing: false,
        }
    }

    pub(super) fn text(&self, message: impl mf2::Message) -> String {
        self.messages.format(&message)
    }

    pub(in crate::hosts) fn set_store(
        &mut self,
        store: alumnus_client_core::store::Store,
        cx: &mut Context<Self>,
    ) {
        self.store = Some(store);
        cx.notify();
    }

    pub(super) fn is_visible(&self, cx: &gpui::App) -> bool {
        self.owner.upgrade().is_some_and(|owner| {
            let owner = owner.read(cx);
            owner.shell.workspace == Workspace::KnownHosts && owner.shell.active_tab.is_none()
        })
    }

    pub(in crate::hosts) fn writing(&self) -> bool {
        self.writing
    }

    pub(super) fn action_pending(&self) -> bool {
        self.busy || self.removing.is_some() || self.preview.is_some()
    }
}

impl Render for KnownHosts {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &*self;
        let mut entries: Vec<_> = self.entries.iter().collect();
        Sort::new(&self.appearance, Page::KnownHosts, cx).by(
            &mut entries,
            |(entry, _)| (entry.host.to_lowercase(), entry.port),
            |(_, item)| item.clone(),
        );
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .flex_1()
            .child(
                ui::library_toolbar()
                    .child(
                        ui::library_toolbar_action(
                            "import-known-hosts",
                            IconName::FolderInput,
                            self.text(tr!("known_hosts_import")),
                        )
                        .disabled(self.store.is_none() || state.action_pending())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_known_hosts_file(window, cx);
                        })),
                    )
                    .child(div().flex_1())
                    .child(Appearance::sort_button(
                        &self.appearance,
                        Page::KnownHosts,
                        cx,
                    )),
            )
            .child(
                ui::vertical_scroll(div().id("known-hosts-list"), &state.scroll)
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .flex_1()
                    .px_6()
                    .py_5()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.text(tr!("known_hosts"))),
                    )
                    .children(state.notice.as_ref().map(|notice| {
                        div()
                            .text_size(px(crate::ui::TEXT_SM))
                            .text_color((if notice.error { ERROR } else { MUTED }).rgb())
                            .child(notice.text.clone())
                    }))
                    .children(
                        state
                            .preview
                            .as_ref()
                            .map(|preview| self.known_hosts_import_preview(preview, cx)),
                    )
                    .when(
                        state.entries.is_empty() && state.preview.is_none(),
                        |page| {
                            if state.busy {
                                page.child(ui::loading(self.text(tr!("known_hosts_loading")), cx))
                            } else {
                                page.child(
                                    div()
                                        .text_color(MUTED.rgb())
                                        .child(self.text(tr!("known_hosts_empty"))),
                                )
                            }
                        },
                    )
                    .child(
                        ui::record_rows(false).children(
                            entries
                                .into_iter()
                                .map(|(entry, _)| self.known_host_card(entry, cx)),
                        ),
                    ),
            )
    }
}

impl KnownHosts {
    fn known_host_card(&self, entry: &KnownHost, cx: &Context<Self>) -> impl IntoElement {
        let endpoint = (entry.host.clone(), entry.port);
        let selected = self.selected.as_ref() == Some(&endpoint);
        let label = entry.display_address();
        let session = cx.entity().downgrade();
        let menu_target = entry.clone();
        ui::record_card(
            div()
                .id(SharedString::from(format!(
                    "known-host-frame-{}-{}",
                    entry.host, entry.port
                )))
                .w(px(ui::RECORD_WIDTH)),
            selected,
        )
        .when(!selected, |card| {
            card.hover(|style| style.bg(SELECTED.rgb()))
        })
        .child(
            Button::new(SharedString::from(format!(
                "known-host-{}-{}",
                entry.host, entry.port
            )))
            .ghost()
            .w_full()
            .h_full()
            .px_2()
            .accessibility_label(label.clone())
            .tooltip(entry.key.fingerprint.clone())
            .selected(selected)
            .disabled(self.action_pending())
            .child(ui::record_card_content(
                IconName::FingerprintPattern,
                label,
                None,
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = Some(endpoint.clone());
                this.focus.focus(window, cx);
                cx.notify();
            })),
        )
        .context_menu(move |menu, _, cx| Self::known_host_menu(&session, &menu_target, menu, cx))
    }

    pub(super) fn known_hosts_import_preview(
        &self,
        preview: &Arc<ImportPreview>,
        cx: &Context<Self>,
    ) -> Div {
        let entries = preview.clone();
        ui::section(self.text(tr!("known_hosts_review")))
            .child(
                div()
                    .text_size(px(crate::ui::TEXT_SM))
                    .child(if preview.entries.is_empty() {
                        self.text(tr!("known_hosts_no_importable"))
                    } else {
                        self.text(tr!(
                            "known_hosts_import_count",
                            count = preview.entries.len() as u64
                        ))
                    }),
            )
            .children((preview.skipped != 0).then(|| {
                div()
                    .text_size(px(crate::ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("known_hosts_skipped", count = preview.skipped as u64)))
            }))
            .when(!preview.entries.is_empty(), |panel| {
                let scroll = &self.preview_scroll;
                panel.child(
                    div()
                        .id("known-hosts-import-preview-scroll")
                        .relative()
                        .child(
                            uniform_list(
                                "known-hosts-import-entries",
                                entries.entries.len(),
                                move |range, _, _| {
                                    entries.entries[range]
                                        .iter()
                                        .map(|entry| {
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_3()
                                                .h(px(crate::ui::FIELD_HEIGHT))
                                                .px_2()
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .truncate()
                                                        .child(entry.display_address()),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .truncate()
                                                        .text_color(MUTED.rgb())
                                                        .child(entry.key.fingerprint.clone()),
                                                )
                                        })
                                        .collect()
                                },
                            )
                            .h(px(ui::FIELD_HEIGHT * preview.entries.len().min(6) as f32))
                            .track_scroll(scroll),
                        )
                        .vertical_scrollbar(scroll),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("cancel-known-hosts-import")
                            .label(self.text(tr!("cancel")))
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.preview = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("confirm-known-hosts-import")
                            .label(self.text(tr!("known_hosts_import")))
                            .primary()
                            .disabled(self.busy || preview.entries.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.import_known_hosts(cx))),
                    ),
            )
    }
}
