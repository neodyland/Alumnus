use alumnus_client_core::host_import::{Format, Mode, Preview};
use alumnus_sync_protocol::Document;
use gpui::{Anchor, Div, FontWeight, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _, FocusableExt as _,
    button::{Button, ButtonVariants as _},
    menu::DropdownMenu as _,
};
use gpui_kit_assets::IconName;

use super::{ImportPage, Origin, Reading, Source, Stage};
use crate::{
    tr,
    ui::{self, CONTROL, DIVIDER, ERROR, MUTED, SUCCESS, TEXT_LG, TEXT_SM, WARNING},
};

const TILE_WIDTH: f32 = 76.;
const TILE_LINE: f32 = 16.;

const SOURCES: [(Format, &str, IconName); 5] = [
    (Format::Putty, "PuTTY", IconName::SquareTerminal),
    (Format::MobaXterm, "MobaXterm", IconName::Monitor),
    (Format::Csv, "CSV", IconName::Table),
    (Format::SecureCrt, "SecureCRT", IconName::Shield),
    (Format::SshConfig, "ssh_config", IconName::FileCode),
];

impl ImportPage {
    pub(super) fn summary(&self, source: &Source, keys: usize, credentials: usize) -> String {
        let plan = &source.plan;
        match source.origin {
            Origin::File(_) => self.text(tr!(
                "import_hosts_counts",
                hosts = plan.preview.hosts,
                groups = plan.preview.groups()
            )),
            Origin::Termius(_) => self.text(tr!(
                "import_termius_counts",
                hosts = plan.preview.hosts,
                groups = plan.preview.groups(),
                keys = keys,
                credentials = credentials,
                snippets = plan.preview.snippets
            )),
            Origin::Backup(_) => self.text(tr!(
                "import_backup_counts",
                hosts = plan.preview.hosts,
                groups = plan.preview.groups(),
                snippets = plan.preview.snippets,
                rules = plan
                    .preview
                    .documents()
                    .iter()
                    .filter(|document| matches!(document, Document::ForwardingRule { .. }))
                    .count(),
                keys = keys,
                credentials = credentials
            )),
        }
    }

    fn skipped(&self, source: &Source) -> Vec<String> {
        let mut lines = Vec::new();
        let preview = source.preview();
        if matches!(source.origin, Origin::Backup(_)) {
            let count = alumnus_client_core::backup::excluded_proxy_logins(preview.documents());
            if count != 0 {
                lines.push(self.text(tr!("backup_proxy_logins_excluded", count = count)));
            }
        }
        if preview.skipped != 0 {
            lines.push(self.text(tr!("import_hosts_skipped", count = preview.skipped)));
        }
        if let Origin::Termius(skipped) = source.origin {
            for (count, line) in [
                (
                    skipped.shared,
                    self.text(tr!("import_termius_shared", count = skipped.shared)),
                ),
                (
                    skipped.not_ssh,
                    self.text(tr!("import_termius_not_ssh", count = skipped.not_ssh)),
                ),
                (
                    skipped.undecryptable,
                    self.text(tr!(
                        "import_termius_undecryptable",
                        count = skipped.undecryptable
                    )),
                ),
                (
                    skipped.unreadable,
                    self.text(tr!("import_termius_unreadable", count = skipped.unreadable)),
                ),
                (
                    skipped.unresolved,
                    self.text(tr!("import_termius_unresolved", count = skipped.unresolved)),
                ),
            ] {
                if count != 0 {
                    lines.push(line);
                }
            }
        }
        lines
    }

    pub(super) fn muted(text: String) -> Div {
        div().text_color(MUTED.rgb()).child(text)
    }

    fn preview_records(&self, preview: &Preview) -> Div {
        const VISIBLE_RECORDS: usize = 4;
        let records = preview.documents();
        let remaining = records.len().saturating_sub(VISIBLE_RECORDS);
        let rows = records
            .iter()
            .filter(|record| matches!(record, Document::Profile { .. }))
            .chain(
                records
                    .iter()
                    .filter(|record| !matches!(record, Document::Profile { .. })),
            )
            .filter_map(|record| match record {
                Document::Profile { name, host, .. } => Some((IconName::Server, name, Some(host))),
                Document::Group { name, .. } => Some((IconName::LayoutGrid, name, None)),
                Document::Snippet { name, .. } => Some((IconName::Braces, name, None)),
                Document::SnippetPackage { name, .. } => Some((IconName::Package, name, None)),
                Document::ForwardingRule { name, .. } => {
                    Some((IconName::ArrowLeftRight, name, None))
                }
                _ => None,
            })
            .take(VISIBLE_RECORDS);
        div()
            .w_full()
            .rounded(px(ui::CONTROL_RADIUS))
            .bg(CONTROL.rgb())
            .px_3()
            .py_2()
            .children(rows.map(|(icon, name, host)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(24.))
                    .child(ui::icon(icon, 14.).text_color(MUTED.rgb()))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(name.clone()),
                    )
                    .when_some(host.filter(|host| *host != name), |row, host| {
                        row.child(div().text_color(MUTED.rgb()).truncate().child(host.clone()))
                    })
            }))
            .when(remaining > 0, |body| {
                body.child(
                    div()
                        .text_size(px(TEXT_SM))
                        .text_color(MUTED.rgb())
                        .child(self.text(tr!("import_hosts_more", count = remaining))),
                )
            })
    }

    fn tile(&self, id: &'static str, name: String, icon: IconName, window: &Window) -> Button {
        Button::new(id)
            .ghost()
            .w(px(TILE_WIDTH))
            .h(px(112.))
            .p_0()
            .accessibility_label(name.clone())
            .focus_ring(window.last_input_was_keyboard())
            .disabled(self.reading.is_some() || self.saving)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(68.))
                            .rounded(px(ui::SECTION_RADIUS))
                            .border_1()
                            .border_color(DIVIDER.rgb())
                            .bg(CONTROL.rgb())
                            .child(ui::icon(icon, 22.)),
                    )
                    .child(
                        div()
                            .w(px(TILE_WIDTH))
                            .h(px(2. * TILE_LINE))
                            .line_height(px(TILE_LINE))
                            .text_center()
                            .whitespace_normal()
                            .text_size(px(TEXT_SM))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    ),
            )
    }

    fn sources(&self, window: &Window, cx: &Context<Self>) -> Div {
        let page = cx.weak_entity();
        let termius = self.text(tr!("import_termius_title"));
        div()
            .flex()
            .flex_wrap()
            .gap_4()
            .children(SOURCES.into_iter().map(|(format, name, icon)| {
                self.tile(name, name.to_owned(), icon, window).on_click(
                    cx.listener(move |page, _, window, cx| page.choose_file(format, window, cx)),
                )
            }))
            .child(
                self.tile(
                    "import-other-terminals",
                    self.text(tr!("import_other_terminals")),
                    IconName::Ellipsis,
                    window,
                )
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                    let page = page.clone();
                    menu.item(
                        ui::popup_menu_item(termius.clone(), IconName::SquareTerminal).on_click(
                            move |_, window, cx| {
                                let page = page.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = page.update(cx, |page, cx| {
                                        page.termius_open = true;
                                        page.read_termius(window, cx);
                                    });
                                });
                            },
                        ),
                    )
                }),
            )
    }

    fn choose(&self, window: &Window, cx: &Context<Self>) -> Div {
        let termius = ui::section(self.text(tr!("import_termius_title")))
            .child(Self::muted(self.text(tr!("import_termius_description"))))
            .child(
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("import_termius_trademark"))),
            )
            .when(self.key_needed, |section| {
                section
                    .child(Self::muted(self.text(tr!("import_termius_key_help"))))
                    .child(ui::field(
                        self.text(tr!("import_termius_key")),
                        &self.key_input,
                    ))
            })
            .child(
                div().child(
                    Button::new("import-termius")
                        .primary()
                        .label(self.text(if self.key_needed {
                            tr!("import_termius_unlock")
                        } else {
                            tr!("import_termius_action")
                        }))
                        .loading(self.reading == Some(Reading::Termius))
                        .disabled(self.reading.is_some() || self.saving)
                        .on_click(cx.listener(|page, _, window, cx| page.read_termius(window, cx))),
                ),
            );
        let files = ui::section(self.text(tr!("import_files_title")))
            .child(Self::muted(self.text(tr!("import_hosts_description"))))
            .child(self.sources(window, cx))
            .child(
                div()
                    .text_size(px(TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(self.text(tr!("import_hosts_help"))),
            )
            .when(self.reading == Some(Reading::File), |section| {
                section.child(ui::loading(self.text(tr!("import_hosts_reading")), cx))
            });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(files)
            .when(self.termius_open, |page| page.child(termius))
            .child(self.backup_section(cx))
            .child(self.export.clone())
    }

    fn mode_choice(&self, cx: &Context<Self>) -> Div {
        let buttons = [
            (Mode::Add, tr!("import_mode_add")),
            (Mode::Replace, tr!("import_mode_replace")),
        ]
        .into_iter()
        .map(|(mode, label)| {
            Button::new(match mode {
                Mode::Add => "import-mode-add",
                Mode::Replace => "import-mode-replace",
            })
            .label(self.text(label))
            .disabled(self.saving)
            .on_click(cx.listener(move |page, _, _, cx| {
                page.mode = mode;
                cx.notify();
            }))
        })
        .collect();
        let selected = match self.mode {
            Mode::Add => 0,
            Mode::Replace => 1,
        };
        ui::labeled_field(
            self.text(tr!("import_mode")),
            ui::segments("import-mode", buttons, selected, cx),
        )
        .max_w(px(320.))
    }

    fn review(&self, source: &Source, cx: &Context<Self>) -> Div {
        let preview = source.preview();
        let empty = source.plan.is_empty();
        let has_documents = !preview.documents().is_empty();
        let locked = self.locked_key(source);
        let busy = self.saving || self.reading.is_some();
        let name = match &source.origin {
            Origin::File(name) => name.clone(),
            Origin::Termius(_) => self.text(tr!("import_termius_title")),
            Origin::Backup(name) => name.clone(),
        };
        ui::section(self.text(tr!("import_hosts_preview")))
            .child(Self::muted(name))
            .child(div().child(self.summary(
                source,
                source.plan.keys.len(),
                source.plan.credentials.len(),
            )))
            .when(has_documents, |section| {
                section.child(self.preview_records(preview))
            })
            .children(self.skipped(source).into_iter().map(Self::muted))
            .when_some(locked, |section, (index, key)| {
                section.child(self.key_prompt(index, key, cx))
            })
            .when(empty, |section| {
                section.child(Self::muted(self.text(tr!("import_hosts_empty"))))
            })
            .when(!empty, |section| {
                section
                    .when(has_documents, |section| {
                        section.child(
                            ui::labeled_field(
                                self.text(tr!("host_storage")),
                                self.storage.render(
                                    "host-import-storage",
                                    self.text(tr!("host_storage")),
                                    self.saving,
                                ),
                            )
                            .max_w(px(320.)),
                        )
                    })
                    .when(has_documents && self.destination_required, |section| {
                        section.child(
                            div()
                                .text_color(ERROR.rgb())
                                .child(self.text(tr!("import_hosts_destination_unavailable"))),
                        )
                    })
                    .child(self.mode_choice(cx))
                    .when_some(self.duplicates(source, cx), |section, notice| {
                        section.child(div().text_color(WARNING.rgb()).child(notice))
                    })
            })
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        Button::new("host-import-back")
                            .ghost()
                            .label(self.text(tr!("import_hosts_another")))
                            .disabled(busy)
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.clear_key_input(window, cx);
                                page.key_cursor = 0;
                                page.stage = Stage::Choose;
                                page.error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("confirm-host-import")
                            .primary()
                            .label(self.text(tr!("import_hosts_action")))
                            .loading(self.saving)
                            .disabled(
                                busy || empty
                                    || locked.is_some()
                                    || (has_documents && self.destination_required)
                                    || self.logins.blocks_import(self.mode),
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.submit(cx))),
                    ),
            )
    }
}

impl Render for ImportPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_logins(cx);
        let body = match &self.stage {
            Stage::Choose => self.choose(window, cx),
            Stage::Review(source) => self.review(source, cx),
            Stage::Done {
                summary,
                counts,
                failures,
                destination,
            } => ui::section(self.text(tr!("import_hosts_done")))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(ui::icon(IconName::Check, 16.).text_color(SUCCESS.rgb()))
                        .child(summary.clone()),
                )
                .child(div().child(counts.clone()))
                .children(
                    failures
                        .iter()
                        .map(|failure| div().text_color(ERROR.rgb()).child(failure.clone())),
                )
                .child(Self::muted(self.text(tr!(
                    "import_hosts_destination",
                    destination = destination.as_str()
                ))))
                .child(
                    div().child(
                        Button::new("import-more")
                            .ghost()
                            .label(self.text(tr!("import_more")))
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.stage = Stage::Choose;
                                cx.notify();
                            })),
                    ),
                ),
        };
        ui::vertical_scroll(div().id("import-page"), &self.scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .px_6()
            .py_5()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(TEXT_LG))
                            .font_weight(FontWeight::BOLD)
                            .child(self.text(tr!("import_export"))),
                    )
                    .child(Self::muted(self.text(tr!("import_page_description")))),
            )
            .child(body.w_full().max_w(px(720.)))
            .when_some(self.error.clone(), |page, error| {
                page.child(div().text_color(ERROR.rgb()).child(error))
            })
    }
}
