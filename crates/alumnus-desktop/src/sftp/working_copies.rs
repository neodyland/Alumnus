use gpui::{FontWeight, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;

use super::{
    FilePane,
    view::{modified_date, size},
    working_file::WatchState,
};
use crate::{tr, ui};

impl FilePane {
    pub(super) fn working_copies(
        &self,
        narrow: bool,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.edits.is_empty() {
            return None;
        }
        Some(
            ui::vertical_scroll(div().id("sftp-working-copies"), &self.edits_scroll)
                .max_h(px(120.))
                .flex_shrink_0()
                .bg(ui::CONTROL.rgb())
                .border_t_1()
                .border_color(ui::DIVIDER.rgb())
                .children(self.edits.iter().enumerate().map(|(index, entry)| {
                    let id = entry.id;
                    let revision = entry.changed();
                    let can_replace = entry.can_replace();
                    let watch_state = entry.watch_state();
                    let warning = match watch_state {
                        WatchState::TooLarge => Some(self.text(tr!("sftp_copy_too_large"))),
                        WatchState::Unreadable => Some(self.text(tr!("sftp_copy_unreadable"))),
                        _ => None,
                    };
                    let may_have_changes =
                        revision.is_some() || !matches!(watch_state, WatchState::Readable(_));
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(38.))
                        .px_3()
                        .text_size(px(ui::TEXT_SM))
                        .child(ui::icon(IconName::File, 18.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(ui::visible_text(
                                            &entry.name.to_string_lossy(),
                                            false,
                                        )),
                                )
                                .children(
                                    revision
                                        .and_then(|revision| revision.size)
                                        .map(|bytes| div().flex_shrink_0().child(size(bytes))),
                                )
                                .children(warning.map(|message| {
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(ui::ERROR.rgb())
                                        .child(message)
                                })),
                        )
                        .when_some(revision.filter(|_| !narrow), |row, revision| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(ui::MUTED.rgb())
                                    .child(modified_date(revision.modified)),
                            )
                        })
                        .when(revision.is_some(), |row| {
                            row.child(
                                Button::new(("sftp-upload-copy", index))
                                    .ghost()
                                    .h(px(28.))
                                    .px_2()
                                    .text_color(ui::INFO.rgb())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .label(self.text(if can_replace {
                                        tr!("sftp_upload_action")
                                    } else {
                                        tr!("sftp_upload_as")
                                    }))
                                    .accessibility_label(self.text(if can_replace {
                                        tr!("sftp_upload_changes")
                                    } else {
                                        tr!("sftp_upload_as")
                                    }))
                                    .disabled(
                                        !self.can_disconnect(cx)
                                            || !entry.belongs_to(&self.initial),
                                    )
                                    .on_click(cx.listener(move |pane, _, window, cx| {
                                        if can_replace {
                                            pane.upload(id, window, cx);
                                        } else {
                                            pane.request_upload_as(id, window, cx);
                                        }
                                    })),
                            )
                        })
                        .child(
                            Button::new(("sftp-discard-copy", index))
                                .ghost()
                                .h(px(28.))
                                .px_2()
                                .font_weight(FontWeight::SEMIBOLD)
                                .label(self.text(if may_have_changes {
                                    tr!("sftp_discard")
                                } else {
                                    tr!("close")
                                }))
                                .accessibility_label(self.text(if may_have_changes {
                                    tr!("sftp_discard_copy")
                                } else {
                                    tr!("sftp_close_copy")
                                }))
                                .disabled(self.busy.is_some())
                                .on_click(cx.listener(move |pane, _, window, cx| {
                                    pane.close_edit(id, window, cx)
                                })),
                        )
                })),
        )
    }
}
