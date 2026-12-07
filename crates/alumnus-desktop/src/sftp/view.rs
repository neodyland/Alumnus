use std::{cmp::Ordering, sync::Arc, time::SystemTime};

use alumnus_client_core::ssh::sftp::{Entry, Kind, Location};
use gpui::{Anchor, Div, FontWeight, WeakEntity, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
    menu::{DropdownMenu as _, PopupMenu},
};
use gpui_kit_assets::IconName;
use jiff::ZonedDateTime;

use super::{
    FilePane, PaneEvent,
    file_rows::Transfer,
    operations::{Action, Navigation},
};
use crate::{tr, ui};

pub(super) const ROW_HEIGHT: f32 = 40.;
const HEADER_ICON_SIZE: f32 = 24.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Name,
    Modified,
    Size,
    Kind,
}

impl FilePane {
    pub(super) fn sort_entries(&mut self) {
        let (column, ascending) = self.sort;
        let compare = |a: &Entry, b: &Entry| {
            let order = match column {
                Sort::Name => Ordering::Equal,
                Sort::Modified => a.metadata.modified.cmp(&b.metadata.modified),
                Sort::Size => a.metadata.size.cmp(&b.metadata.size),
                Sort::Kind => a.metadata.kind.cmp(&b.metadata.kind),
            }
            .then_with(|| {
                a.name
                    .to_string_lossy()
                    .to_lowercase()
                    .cmp(&b.name.to_string_lossy().to_lowercase())
            })
            .then_with(|| a.name.cmp(&b.name));
            (a.metadata.kind != Kind::Directory)
                .cmp(&(b.metadata.kind != Kind::Directory))
                .then(if ascending { order } else { order.reverse() })
        };
        self.entries.sort_unstable_by(compare);
    }

    pub(super) fn actions(
        &self,
        right_clicked: Option<Entry>,
        mut menu: PopupMenu,
        cx: &Context<PopupMenu>,
        pane: WeakEntity<Self>,
    ) -> PopupMenu {
        let count = self.selected(cx).len();
        let selected = if right_clicked
            .as_ref()
            .is_some_and(|entry| !self.selection.contains(&entry.name))
        {
            right_clicked.into_iter().collect()
        } else {
            self.selected(cx)
        };
        let idle = self.busy.is_none();
        let ready = idle && self.directory.is_some();
        let single = if let [entry] = &selected[..] {
            Some(entry.metadata)
        } else {
            None
        };
        let opposite = self.opposite.clone();
        let target = opposite.as_ref().and_then(WeakEntity::upgrade);
        let target = target.as_ref().map(|other| other.read(cx));
        let can_copy = !self.transfer.read(cx).is_active()
            && target.is_some_and(|other| other.busy.is_none() && other.directory.is_some())
            && !selected.is_empty()
            && selected
                .iter()
                .all(|entry| matches!(entry.metadata.kind, Kind::File | Kind::Directory));
        let (copy_icon, copy) = match (self.remote, target.map(|other| other.remote)) {
            (true, Some(false)) => (IconName::Download, self.text(tr!("sftp_download"))),
            (false, Some(true)) => (IconName::Upload, self.text(tr!("sftp_upload"))),
            _ => (IconName::Copy, self.text(tr!("sftp_copy_to_pane"))),
        };
        let options = [
            (
                Action::Open,
                IconName::FolderOpen,
                self.text(tr!("sftp_open")),
                single.is_some_and(|item| item.kind != Kind::Other),
            ),
            (
                Action::OpenWith,
                IconName::ExternalLink,
                self.text(tr!("sftp_open_with")),
                single.is_some_and(|item| matches!(item.kind, Kind::File | Kind::Link)),
            ),
            (Action::Copy, copy_icon, copy, can_copy),
            (
                Action::CopyReplace,
                copy_icon,
                self.text(tr!("sftp_copy_replace")),
                can_copy,
            ),
            (
                Action::Rename,
                IconName::Pencil,
                self.text(tr!("sftp_rename")),
                single.is_some(),
            ),
            (
                Action::Permissions,
                IconName::Key,
                self.text(tr!("sftp_permissions")),
                single.is_some_and(|item| {
                    item.mode.is_some() && matches!(item.kind, Kind::File | Kind::Directory)
                }),
            ),
            (
                Action::Delete,
                IconName::Trash,
                self.text(tr!("sftp_delete")),
                !selected.is_empty(),
            ),
            (
                Action::NewFolder,
                IconName::FolderPlus,
                self.text(tr!("sftp_new_folder")),
                true,
            ),
            (
                Action::SelectAll,
                IconName::List,
                self.text(tr!("sftp_select_all")),
                self.visible(cx).next().is_some(),
            ),
            (
                Action::Hidden,
                IconName::Eye,
                self.text(tr!("sftp_show_hidden")),
                true,
            ),
            (
                Action::Refresh,
                IconName::RefreshCw,
                self.text(tr!("sftp_refresh")),
                true,
            ),
        ];
        menu = menu.min_w(px(210.));
        for (index, (action, icon, label, enabled)) in options.into_iter().enumerate() {
            if matches!(index, 4 | 7) {
                menu = menu.separator();
            }
            let pane = pane.clone();
            let opposite = opposite.clone();
            let names = selected
                .iter()
                .map(|entry| entry.name.clone())
                .collect::<Vec<_>>();
            let replace =
                count != names.len() || names.iter().any(|name| !self.selection.contains(name));
            menu = menu.item(
                ui::popup_menu_item(label, icon)
                    .disabled(!(ready || idle && matches!(action, Action::Refresh)) || !enabled)
                    .checked(matches!(action, Action::Hidden) && self.hidden)
                    .on_click(move |_, window, cx| {
                        let _ = pane.update(cx, |pane, cx| {
                            if replace {
                                pane.selection = names.iter().cloned().collect();
                                pane.anchor = names.first().cloned();
                                cx.notify();
                            }
                            pane.act(action, opposite.clone(), window, cx);
                        });
                    }),
            );
        }
        menu
    }

    fn crumbs(&self, cx: &Context<Self>) -> Div {
        let editable = self.directory.is_some() && self.busy.is_none();
        let mut crumbs = Vec::new();
        let mut cursor = self.directory.clone();
        while let Some(location) = cursor {
            let parent = location.parent();
            if crumbs.len() >= 4 {
                break;
            }
            let label = match &location {
                Location::Local(path) => path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                Location::Remote(_, path) => path
                    .rsplit('/')
                    .next()
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
            }
            .unwrap_or_else(|| location.display());
            crumbs.push((location, ui::visible_text(&label, false)));
            cursor = parent;
        }
        let crumb_count = crumbs.len();
        div()
            .flex()
            .items_center()
            .h_full()
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .children(
                crumbs
                    .into_iter()
                    .rev()
                    .enumerate()
                    .map(|(index, (location, label))| {
                        let current = index + 1 == crumb_count;
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .when(index > 0, |row| {
                                row.child(ui::icon(IconName::ChevronRight, 12.))
                            })
                            .child(
                                Button::new(("sftp-crumb", index))
                                    .ghost()
                                    .h(px(28.))
                                    .px_2()
                                    .accessibility_label(if current {
                                        self.text(tr!("sftp_edit_path"))
                                    } else {
                                        label.clone()
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .child(
                                                ui::icon(IconName::Folder, 16.)
                                                    .text_color(ui::INFO.rgb()),
                                            )
                                            .child(div().truncate().child(label)),
                                    )
                                    .disabled(self.busy.is_some())
                                    .on_click(cx.listener(move |pane, _, window, cx| {
                                        if current {
                                            pane.edit_path(window, cx);
                                        } else {
                                            pane.navigate(
                                                location.clone(),
                                                Navigation::Visit,
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                    }),
            )
            .child(
                div()
                    .id("sftp-path-space")
                    .flex_1()
                    .h_full()
                    .min_w(px(12.))
                    .when(editable, |space| {
                        space
                            .cursor_text()
                            .on_click(cx.listener(|pane, _, window, cx| pane.edit_path(window, cx)))
                    }),
            )
    }

    fn pane_title(&self, cx: &Context<Self>) -> Div {
        let icon = self.platform.map_or_else(
            || {
                ui::record_icon(
                    if self.remote {
                        IconName::Server
                    } else {
                        IconName::Monitor
                    },
                    HEADER_ICON_SIZE,
                    ui::ICON_ACCENT_BG,
                )
            },
            |badge| badge.icon_at(HEADER_ICON_SIZE),
        );
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .child(icon)
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.name.clone()),
            );
        div().flex().flex_1().min_w_0().items_center().child(
            Button::new("sftp-change-host")
                .ghost()
                .h(px(36.))
                .px_2()
                .min_w_0()
                .max_w_full()
                .accessibility_label(self.text(tr!("sftp_change_host")))
                .disabled(!self.can_disconnect(cx))
                .child(title)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PaneEvent::ChangeHost))),
        )
    }

    fn header(&self, cx: &Context<Self>) -> Div {
        let entity = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .bg(ui::SURFACE.rgb())
            .child(
                div()
                    .h(px(ui::TOOLBAR_HEIGHT))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.pane_title(cx))
                    .child(
                        ui::library_toolbar_button("sftp-filter")
                            .ghost()
                            .icon(ui::icon(IconName::Search, 15.))
                            .accessibility_label(self.text(tr!("sftp_filter")))
                            .label(self.text(tr!("sftp_filter_label")))
                            .on_click(cx.listener(|pane, _, window, cx| {
                                pane.filtering = !pane.filtering;
                                if pane.filtering {
                                    pane.filter.update(cx, |input, cx| input.focus(window, cx));
                                } else {
                                    pane.filter
                                        .update(cx, |input, cx| input.set_value("", window, cx));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        ui::library_toolbar_button("sftp-actions")
                            .ghost()
                            .accessibility_label(self.text(tr!("sftp_actions")))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(self.text(tr!("sftp_actions")))
                                    .child(ui::icon(IconName::ChevronDown, 13.)),
                            )
                            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                                if let Some(entity) = entity.upgrade() {
                                    entity.read(cx).actions(None, menu, cx, entity.downgrade())
                                } else {
                                    menu
                                }
                            }),
                    )
                    .when(self.remote, |header| {
                        header.child(
                            ui::icon_button(
                                "sftp-close-connection",
                                IconName::X,
                                self.text(tr!("sftp_disconnect")),
                            )
                            .ghost()
                            .disabled(!self.can_disconnect(cx))
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(PaneEvent::CloseConnection)),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(46.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        ui::icon_button(
                            "sftp-back",
                            IconName::ChevronLeft,
                            self.text(tr!("sftp_back")),
                        )
                        .ghost()
                        .disabled(self.current == 0 || self.busy.is_some())
                        .on_click(cx.listener(|pane, _, window, cx| {
                            if let Some(index) = pane.current.checked_sub(1) {
                                pane.go(index, window, cx);
                            }
                        })),
                    )
                    .child(
                        ui::icon_button(
                            "sftp-forward",
                            IconName::ChevronRight,
                            self.text(tr!("sftp_forward")),
                        )
                        .ghost()
                        .disabled(self.current + 1 >= self.history.len() || self.busy.is_some())
                        .on_click(
                            cx.listener(|pane, _, window, cx| {
                                pane.go(pane.current + 1, window, cx)
                            }),
                        ),
                    )
                    .when(!self.remote, |row| {
                        row.child(
                            ui::icon_button(
                                "sftp-browse-local",
                                IconName::FolderOpen,
                                self.text(tr!("sftp_browse_local")),
                            )
                            .ghost()
                            .disabled(self.busy.is_some())
                            .on_click(
                                cx.listener(|pane, _, window, cx| pane.browse_local(window, cx)),
                            ),
                        )
                    })
                    .when_else(
                        self.path_editing,
                        |row| {
                            row.child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.path)
                                        .aria_label(self.text(tr!("sftp_edit_path")))
                                        .h(px(ui::FIELD_HEIGHT)),
                                ),
                            )
                        },
                        |row| row.child(self.crumbs(cx)),
                    ),
            )
            .when(self.filtering, |header| {
                header.child(
                    div().p_2().child(
                        Input::new(&self.filter)
                            .aria_label(self.text(tr!("sftp_filter")))
                            .h(px(ui::FIELD_HEIGHT))
                            .cleanable(true),
                    ),
                )
            })
    }
}

impl Render for FilePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let narrow = window.viewport_size().width < px(960.);
        let entries = Arc::<[Entry]>::from(self.visible(cx).cloned().collect::<Vec<_>>());
        let owner = self.id;
        let ready = self.busy.is_none() && self.directory.is_some();
        div()
            .id("sftp-file-pane")
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(ui::DIVIDER.rgb())
            .drag_over::<Transfer>(move |style, drag, _, _| {
                if ready && drag.owner != owner {
                    style.border_color(ui::ACCENT.rgb())
                } else {
                    style
                }
            })
            .on_drop(cx.listener(|pane, transfer: &Transfer, window, cx| {
                if pane.id != transfer.owner
                    && let Some((_, target)) = pane.destination()
                {
                    pane.copy(
                        transfer.from.clone(),
                        transfer.entries.clone(),
                        target,
                        window,
                        cx,
                    );
                }
            }))
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if pane.path_editing && event.keystroke.key == "escape" {
                    pane.focus.focus(window, cx);
                    cx.stop_propagation();
                }
                if pane.focus.is_focused(window)
                    && event.keystroke.key == "a"
                    && event.keystroke.modifiers.secondary(cx)
                {
                    pane.act(Action::SelectAll, None, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.header(cx))
            .child(self.column_headers(narrow, cx))
            .child(self.file_list(entries, narrow, cx))
            .children(self.working_copies(narrow, cx))
            .children(self.error.as_ref().map(|error| {
                div()
                    .id("sftp-status")
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .bg(ui::SURFACE.rgb())
                    .text_size(px(ui::TEXT_SM))
                    .text_color(ui::ERROR.rgb())
                    .truncate()
                    .tooltip({
                        let error = error.clone();
                        move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(error.clone()).build(window, cx)
                        }
                    })
                    .child(error.clone())
            }))
    }
}

pub(super) fn modified_date(time: Option<SystemTime>) -> String {
    time.and_then(|time| ZonedDateTime::try_from(time).ok())
        .map(|time| time.strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub(super) fn size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB"] {
        if value < 1024. || unit == "PiB" {
            return format!("{value:.1} {unit}");
        }
        value /= 1024.;
    }
    unreachable!()
}
