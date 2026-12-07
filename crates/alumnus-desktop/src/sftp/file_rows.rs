use std::sync::Arc;

use alumnus_client_core::ssh::sftp::{Entry, Kind, Location};
use gpui::{
    Div, FontWeight, MouseButton, Pixels, Point, StatefulInteractiveElement as _, Window, div,
    prelude::*, px, uniform_list,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    menu::ContextMenuExt as _,
    scroll::ScrollableElement as _,
};
use gpui_kit_assets::IconName;

use super::{
    FilePane,
    operations::Navigation,
    view::{ROW_HEIGHT, Sort, modified_date, size},
};
use crate::{tr, ui};

pub(super) struct Transfer {
    pub(super) owner: uuid::Uuid,
    pub(super) from: Location,
    pub(super) entries: Vec<Entry>,
}

struct DragPreview {
    text: String,
    offset: Point<Pixels>,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.offset.x + px(10.))
            .pt(self.offset.y + px(10.))
            .child(
                div()
                    .rounded(px(ui::SECTION_RADIUS))
                    .bg(ui::SURFACE.rgb())
                    .px_3()
                    .py_2()
                    .shadow_md()
                    .text_color(ui::TEXT.rgb())
                    .child(self.text.clone()),
            )
    }
}

impl FilePane {
    pub(super) fn column_headers(&self, narrow: bool, cx: &Context<Self>) -> Div {
        let columns = [
            (Sort::Name, self.text(tr!("sftp_name")), 0.),
            (Sort::Modified, self.text(tr!("sftp_modified")), 124.),
            (Sort::Size, self.text(tr!("sftp_size")), 78.),
            (Sort::Kind, self.text(tr!("sftp_kind")), 72.),
        ];
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .px(px(10.))
            .h(px(44.))
            .bg(ui::CANVAS.rgb())
            .border_b_1()
            .border_color(ui::DIVIDER.rgb())
            .text_color(ui::MUTED.rgb())
            .children(
                columns
                    .into_iter()
                    .enumerate()
                    .filter(|(index, _)| !narrow || *index == 0 || *index == 2)
                    .map(|(index, (sort, label, width))| {
                        Button::new(("sftp-sort", index))
                            .accessibility_label(label.clone())
                            .ghost()
                            .h(px(28.))
                            .px_2()
                            .when_else(
                                sort == Sort::Name,
                                |button| button.flex_1().min_w_0(),
                                |button| button.w(px(width)).flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .w_full()
                                    .child(label)
                                    .when(self.sort.0 == sort, |row| {
                                        row.child(ui::icon(
                                            if self.sort.1 {
                                                IconName::ChevronUp
                                            } else {
                                                IconName::ChevronDown
                                            },
                                            12.,
                                        ))
                                    }),
                            )
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                pane.sort = (sort, pane.sort.0 != sort || !pane.sort.1);
                                pane.sort_entries();
                                cx.notify();
                            }))
                    }),
            )
    }

    fn file_row(
        &self,
        index: usize,
        entry: &Entry,
        narrow: bool,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let clicked = entry.clone();
        let menu_entry = entry.clone();
        let selected = self.selection.contains(&entry.name);
        let kind = entry.metadata.kind;
        let (label, icon) = match kind {
            Kind::Directory => (self.text(tr!("sftp_folder")), IconName::Folder),
            Kind::File => (self.text(tr!("sftp_file")), IconName::File),
            Kind::Link => (self.text(tr!("sftp_link")), IconName::Link),
            Kind::Other => (self.text(tr!("sftp_other")), IconName::File),
        };
        let owner = cx.weak_entity();
        div()
            .id(("sftp-entry", index))
            .role(gpui::Role::ListItem)
            .aria_label(ui::visible_text(&entry.name.to_string_lossy(), false))
            .w_full()
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .px_2()
            .border_2()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .text_color((if selected { ui::PRIMARY_TEXT } else { ui::TEXT }).rgb())
            .when(selected, |row| row.bg(ui::PRIMARY.rgb()))
            .hover(|row| {
                row.bg((if selected {
                    ui::PRIMARY_HOVER
                } else {
                    ui::CONTROL
                })
                .rgb())
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        ui::icon(icon, 18.).text_color(
                            (if selected {
                                ui::PRIMARY_TEXT
                            } else if kind == Kind::Directory {
                                ui::INFO
                            } else {
                                ui::MUTED
                            })
                            .rgb(),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(ui::visible_text(&entry.name.to_string_lossy(), false)),
                            )
                            .children(entry.metadata.mode.filter(|_| self.remote).map(|mode| {
                                div()
                                    .text_size(px(ui::TEXT_XS))
                                    .line_height(px(12.))
                                    .text_color(
                                        (if selected {
                                            ui::PRIMARY_TEXT
                                        } else {
                                            ui::MUTED
                                        })
                                        .rgb(),
                                    )
                                    .child(permission_bits(kind, mode))
                            })),
                    ),
            )
            .when(!narrow, |row| {
                row.child(cell(124., modified_date(entry.metadata.modified), selected))
            })
            .child(cell(
                78.,
                entry.metadata.size.map_or_else(String::new, size),
                selected,
            ))
            .when(!narrow, |row| row.child(cell(72., label, selected)))
            .on_click(
                cx.listener(move |pane, event: &gpui::ClickEvent, window, cx| {
                    pane.focus.focus(window, cx);
                    if event.click_count() == 2 {
                        pane.open_entry(clicked.clone(), false, window, cx);
                    } else {
                        pane.select(&clicked.name, event.modifiers(), cx);
                    }
                }),
            )
            .when(kind == Kind::Directory && self.busy.is_none(), |row| {
                let owner = self.id;
                let folder = entry.name.clone();
                row.drag_over::<Transfer>(move |style, drag, _, _| {
                    if drag.owner != owner && selected {
                        style.border_color(ui::DROP_TARGET.rgb())
                    } else if drag.owner != owner {
                        style.bg(ui::DROP_TARGET.rgb())
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |pane, drag: &Transfer, window, cx| {
                    if drag.owner != pane.id
                        && let Some(folder) = pane
                            .directory
                            .as_ref()
                            .and_then(|dir| dir.child(&folder).ok())
                    {
                        pane.copy(drag.from.clone(), drag.entries.clone(), folder, window, cx);
                        cx.stop_propagation();
                    }
                }))
            })
            .when_some(
                self.directory.clone().filter(|_| {
                    self.busy.is_none() && matches!(kind, Kind::File | Kind::Directory)
                }),
                |row, from| {
                    let entries = if selected {
                        self.selected(cx)
                    } else {
                        vec![entry.clone()]
                    };
                    let label = if entries.len() == 1 {
                        ui::visible_text(&entry.name.to_string_lossy(), false)
                    } else {
                        self.text(tr!("sftp_selected", count = entries.len() as u64))
                    };
                    row.on_drag(
                        Transfer {
                            owner: self.id,
                            from,
                            entries,
                        },
                        move |_, offset, _, cx| {
                            cx.new(|_| DragPreview {
                                text: label.clone(),
                                offset,
                            })
                        },
                    )
                },
            )
            .context_menu(move |menu, _, cx| {
                if let Some(pane) = owner.upgrade() {
                    pane.read(cx)
                        .actions(Some(menu_entry.clone()), menu, cx, owner.clone())
                } else {
                    menu
                }
            })
            .into_any_element()
    }

    pub(super) fn file_list(&self, entries: Arc<[Entry]>, narrow: bool, cx: &Context<Self>) -> Div {
        let first = self.directory.as_ref().and_then(Location::parent);
        let has_parent = usize::from(first.is_some());
        let empty = entries.is_empty();
        let count = entries.len() + has_parent;
        let pane = cx.weak_entity();
        let background_owner = pane.clone();
        let list = (count != 0).then(|| {
            uniform_list("sftp-entries", count, move |range, _, app| {
                let Some(pane) = pane.upgrade() else {
                    return Vec::new();
                };
                pane.update(app, |pane, cx| {
                    range
                        .filter_map(|i| {
                            if i == 0
                                && let Some(parent) = &first
                            {
                                return Some(
                                    pane.parent_row(parent.clone(), cx).into_any_element(),
                                );
                            }
                            Some(pane.file_row(i, entries.get(i - has_parent)?, narrow, cx))
                        })
                        .collect()
                })
            })
            .h(px(ROW_HEIGHT * count as f32))
            .min_h_0()
            .w_full()
            .track_scroll(&self.scroll)
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                div()
                    .id("sftp-list")
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .children(list)
                    .vertical_scrollbar(&self.scroll),
            )
            .child(
                div()
                    .id("sftp-directory-background")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|pane, _, window, cx| {
                            pane.focus.focus(window, cx);
                            pane.clear_selection(cx);
                        }),
                    )
                    .when(empty, |area| {
                        area.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(ui::MUTED.rgb())
                                .when_else(
                                    self.busy.is_some(),
                                    |body| {
                                        body.child(ui::loading(self.text(tr!("sftp_loading")), cx))
                                    },
                                    |body| body.child(self.text(tr!("sftp_empty"))),
                                ),
                        )
                    })
                    .context_menu(move |menu, _, cx| {
                        if let Some(owner) = background_owner.upgrade() {
                            owner.update(cx, |pane, cx| pane.clear_selection(cx));
                            owner.read(cx).actions(None, menu, cx, owner.downgrade())
                        } else {
                            menu
                        }
                    }),
            )
    }

    fn parent_row(&self, parent: Location, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("sftp-parent")
            .role(gpui::Role::ListItem)
            .aria_label(self.text(tr!("sftp_up")))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(18.))
            .flex()
            .items_center()
            .gap_2()
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(|row| row.bg(ui::CONTROL.rgb()))
            .child(ui::icon(IconName::Folder, 18.).text_color(ui::INFO.rgb()))
            .child("..")
            .on_click(
                cx.listener(move |pane, event: &gpui::ClickEvent, window, cx| {
                    pane.focus.focus(window, cx);
                    if event.click_count() == 2 {
                        pane.navigate(parent.clone(), Navigation::Visit, window, cx);
                    } else {
                        pane.clear_selection(cx);
                    }
                }),
            )
    }
}

fn permission_bits(kind: Kind, mode: u32) -> String {
    let mut value = String::with_capacity(10);
    value.push(match kind {
        Kind::Directory => 'd',
        Kind::Link => 'l',
        Kind::File => '-',
        Kind::Other => '?',
    });
    for (shift, special, set, unset) in [
        (6, 0o4000, 's', 'S'),
        (3, 0o2000, 's', 'S'),
        (0, 0o1000, 't', 'T'),
    ] {
        let flags = mode >> shift;
        value.push(if flags & 4 != 0 { 'r' } else { '-' });
        value.push(if flags & 2 != 0 { 'w' } else { '-' });
        value.push(match (mode & special != 0, flags & 1 != 0) {
            (true, true) => set,
            (true, false) => unset,
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    value
}

fn cell(width: f32, text: String, selected: bool) -> Div {
    div()
        .w(px(width))
        .px_2()
        .flex_shrink_0()
        .truncate()
        .text_color(
            (if selected {
                ui::PRIMARY_TEXT
            } else {
                ui::MUTED
            })
            .rgb(),
        )
        .child(text)
}
