use std::time::{Duration, Instant};

use alumnus_sync_protocol::EntityKind;
use gpui::{
    App, Div, Entity, FontWeight, Pixels, Point, SharedString, Task, Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;

use super::{Document, EntityKey, Hosts, Library, Uuid, Workspace, snippets::snippet_name};
use crate::{
    tr,
    ui::{self, BORDER, SURFACE},
};

const UNDO_DURATION: Duration = Duration::from_secs(5);

struct MembershipDrag {
    library: Library,
    key: EntityKey,
    current: Option<Uuid>,
    label: SharedString,
    icon: IconName,
}

impl MembershipDrag {
    fn can_drop_on(&self, library: Library, target: EntityKey) -> bool {
        self.library == library
            && container_kind(self.key.kind) == Some(target.kind)
            && self.current != Some(target.id)
    }

    fn preview(&self, offset: Point<Pixels>, cx: &mut App) -> Entity<MembershipDragPreview> {
        cx.new(|_| MembershipDragPreview {
            label: self.label.clone(),
            icon: self.icon,
            offset,
        })
    }
}

struct MembershipDragPreview {
    label: SharedString,
    icon: IconName,
    offset: Point<Pixels>,
}

impl Render for MembershipDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.offset.x + px(12.))
            .pt(self.offset.y + px(14.))
            .child(
                ui::record_card(div(), true)
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(ui::FIELD_HEIGHT))
                    .px_3()
                    .shadow_md()
                    .max_w(px(ui::RECORD_WIDTH))
                    .text_size(px(ui::TEXT_BASE))
                    .text_color(ui::TEXT.rgb())
                    .child(ui::icon(self.icon, 14.))
                    .child(div().min_w_0().truncate().child(self.label.clone())),
            )
    }
}

fn container_kind(kind: EntityKind) -> Option<EntityKind> {
    match kind {
        EntityKind::Profile => Some(EntityKind::Group),
        EntityKind::Snippet => Some(EntityKind::SnippetPackage),
        _ => None,
    }
}

fn membership_workspace(kind: EntityKind) -> Option<Workspace> {
    match kind {
        EntityKind::Profile | EntityKind::Group => Some(Workspace::Hosts),
        EntityKind::Snippet | EntityKind::SnippetPackage => Some(Workspace::Snippets),
        _ => None,
    }
}

fn membership(document: &Document) -> Option<Uuid> {
    match document {
        Document::Profile { group_id, .. } => *group_id,
        Document::Snippet { package_id, .. } => *package_id,
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(super) struct MembershipMove {
    library: Library,
    key: EntityKey,
    from: Option<Uuid>,
    to: Option<Uuid>,
    restore_group_credentials: bool,
}

impl MembershipMove {
    pub(super) fn between(library: Library, original: &Document, saved: &Document) -> Option<Self> {
        let key = saved.key();
        container_kind(key.kind)?;
        let from = membership(original);
        let to = membership(saved);
        (key == original.key() && from != to).then_some(Self {
            library,
            key,
            from,
            to,
            restore_group_credentials: original.prefers_group_credentials(),
        })
    }
}

pub(super) struct MembershipMoveNotice {
    movement: MembershipMove,
    deadline: Instant,
    _timer: Task<()>,
}

impl Hosts {
    fn membership_record(&self, library: Library, key: EntityKey) -> Option<&Document> {
        self.library_documents(library)
            .iter()
            .find(|document| document.key() == key)
    }

    fn membership_move_available(&self, library: Library, kind: EntityKind) -> bool {
        self.library_store.database.is_some()
            && self.cloud.can_write(library)
            && !self.storage_busy()
            && self.shell.active_tab.is_none()
            && membership_workspace(kind) == Some(self.shell.workspace)
    }

    fn membership_source_available(&self, library: Library, record: &Document, cx: &App) -> bool {
        match record {
            Document::Profile { .. } => self.editor.as_ref().is_none_or(|editor| {
                editor.library != library
                    || editor.key != record.key()
                    || (editor.document(cx).as_ref().ok() == Some(record)
                        && !self.credentials_dirty(cx))
            }),
            Document::Snippet { .. } => {
                self.snippet_membership_source_available(library, record, cx)
            }
            _ => false,
        }
    }

    pub(in crate::hosts) fn membership_card(
        &self,
        card: gpui::Stateful<Div>,
        library: Library,
        record: &Document,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let key = record.key();
        if self.selection.is_some()
            || !self.membership_move_available(library, key.kind)
            // The snippet list borrows saved records directly, except for its single new draft.
            || match key.kind {
                EntityKind::Snippet | EntityKind::SnippetPackage => self.is_new_snippet_draft(library, key),
                _ => self.membership_record(library, key) != Some(record),
            }
        {
            return card;
        }
        let (label, icon) = match record {
            Document::Profile { name, .. } => (name.as_str(), IconName::Server),
            Document::Snippet { .. } => (snippet_name(record), IconName::Braces),
            Document::Group { .. } | Document::SnippetPackage { .. } => {
                return card
                    .can_drop(move |value, _, _| {
                        value
                            .downcast_ref::<MembershipDrag>()
                            .is_some_and(|drag| drag.can_drop_on(library, key))
                    })
                    .drag_over::<MembershipDrag>(move |style, drag, _, _| {
                        if drag.can_drop_on(library, key) {
                            style.bg(ui::SELECTED.rgb()).border_color(ui::ACCENT.rgb())
                        } else {
                            style
                        }
                    })
                    .on_drop(cx.listener(move |hosts, drag: &MembershipDrag, _, cx| {
                        if hosts.selection.is_none() && drag.can_drop_on(library, key) {
                            hosts.apply_membership_move(
                                MembershipMove {
                                    library,
                                    key: drag.key,
                                    from: drag.current,
                                    restore_group_credentials: false,
                                    to: Some(key.id),
                                },
                                false,
                                cx,
                            );
                        }
                    }));
            }
            _ => return card,
        };
        if !self.membership_source_available(library, record, cx) {
            return card;
        }
        card.on_drag(
            MembershipDrag {
                library,
                key,
                current: membership(record),
                label: ui::visible_text(label, false).into(),
                icon,
            },
            |drag, offset, _, cx| drag.preview(offset, cx),
        )
    }

    pub(super) fn move_to_package(
        &mut self,
        library: Library,
        record: &Document,
        package: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if let Document::Snippet { package_id, .. } = record {
            self.apply_membership_move(
                MembershipMove {
                    library,
                    key: record.key(),
                    from: *package_id,
                    to: package,
                    restore_group_credentials: false,
                },
                false,
                cx,
            );
        }
    }

    fn can_apply_membership_move(&self, movement: MembershipMove, cx: &App) -> bool {
        if !self.membership_move_available(movement.library, movement.key.kind)
            || movement.from == movement.to
        {
            return false;
        }
        let Some(kind) = container_kind(movement.key.kind) else {
            return false;
        };
        if movement.to.is_some_and(|id| {
            self.membership_record(movement.library, EntityKey { kind, id })
                .is_none()
        }) {
            return false;
        }
        self.membership_record(movement.library, movement.key)
            .is_some_and(|record| {
                membership(record) == movement.from
                    && self.membership_source_available(movement.library, record, cx)
            })
    }

    fn apply_membership_move(
        &mut self,
        movement: MembershipMove,
        undo: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_apply_membership_move(movement, cx) {
            return false;
        }
        let Some(original) = self
            .membership_record(movement.library, movement.key)
            .cloned()
        else {
            return false;
        };
        let mut updated = original.clone();
        match &mut updated {
            Document::Profile {
                group_id,
                prefer_group_credentials,
                ..
            } => {
                *group_id = movement.to;
                let can_inherit = self
                    .group_defaults(movement.library, movement.to)
                    .identity
                    .is_some();
                *prefer_group_credentials = can_inherit
                    && if undo {
                        movement.restore_group_credentials
                    } else {
                        *prefer_group_credentials
                    };
                if self.editor.as_ref().is_some_and(|editor| {
                    editor.library == movement.library && editor.key == movement.key
                }) {
                    self.close_editor(cx);
                }
            }
            Document::Snippet { package_id, .. } => {
                *package_id = movement.to;
                self.close_snippet_membership_editor(movement.library, movement.key.id, cx);
            }
            _ => return false,
        }
        self.queue_membership_save(movement.library, original, updated, undo, cx);
        true
    }

    pub(super) fn show_membership_move(
        &mut self,
        movement: MembershipMove,
        cx: &mut Context<Self>,
    ) {
        if self
            .membership_record(movement.library, movement.key)
            .is_none_or(|record| membership(record) != movement.to)
        {
            return;
        }
        let deadline = Instant::now() + UNDO_DURATION;
        let clock = cx.background_executor().clone();
        self.membership_move_notice = Some(MembershipMoveNotice {
            movement,
            deadline,
            _timer: cx.spawn(async move |this, cx| {
                loop {
                    clock
                        .timer(
                            Duration::from_secs(1)
                                .min(deadline.saturating_duration_since(Instant::now())),
                        )
                        .await;
                    let expired = Instant::now() >= deadline;
                    let _ = this.update(cx, |this, cx| {
                        if expired {
                            this.membership_move_notice = None;
                        }
                        cx.notify();
                    });
                    if expired {
                        break;
                    }
                }
            }),
        });
    }

    pub(in crate::hosts) fn membership_move_notice(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let notice = self.membership_move_notice.as_ref()?;
        if membership_workspace(notice.movement.key.kind) != Some(self.shell.workspace)
            || self.shell.active_tab.is_some()
        {
            return None;
        }
        let remaining = notice.deadline.checked_duration_since(Instant::now())?;
        let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
        let color = match seconds {
            0..=1 => ui::FAILURE_COLOR,
            2..=3 => ui::WARNING,
            _ => ui::SUCCESS,
        };
        let fraction = if cx.reduce_motion() {
            seconds as f32 / UNDO_DURATION.as_secs_f32()
        } else {
            window.request_animation_frame();
            remaining.as_secs_f32() / UNDO_DURATION.as_secs_f32()
        };
        let target = self.membership_record(
            notice.movement.library,
            EntityKey {
                kind: container_kind(notice.movement.key.kind)?,
                id: notice.movement.to?,
            },
        )?;
        let title = match target {
            Document::Group { name, .. } => self.text(tr!(
                "host_moved_to_group",
                group = ui::visible_text(name, false)
            )),
            Document::SnippetPackage { name, .. } => self.text(tr!(
                "snippet_moved_to_package",
                package = ui::visible_text(name, false)
            )),
            _ => return None,
        };

        let reverse = MembershipMove {
            from: notice.movement.to,
            to: notice.movement.from,
            ..notice.movement
        };
        let deadline = notice.deadline;
        Some(
            div().absolute().left_4().bottom_4().child(
                div()
                    .id("membership-move")
                    .occlude()
                    .relative()
                    .flex()
                    .items_start()
                    .gap_2()
                    .w(px(302.))
                    .rounded(px(ui::SECTION_RADIUS))
                    .border_1()
                    .border_color(BORDER.rgb())
                    .bg(SURFACE.rgb())
                    .shadow_md()
                    .p_2()
                    .child(ui::countdown_badge(seconds, fraction, color))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .pr_5()
                            .child(
                                div()
                                    .text_size(px(ui::TEXT_SM))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                Button::new("undo-membership-move")
                                    .secondary()
                                    .self_start()
                                    .h(px(24.))
                                    .px_3()
                                    .text_size(px(ui::TEXT_SM))
                                    .label(self.text(tr!("undo")))
                                    .disabled(!self.can_apply_membership_move(reverse, cx))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if Instant::now() < deadline
                                            && this.apply_membership_move(reverse, true, cx)
                                        {
                                            this.membership_move_notice = None;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div().absolute().right_1().top_1().child(
                            ui::icon_button(
                                "dismiss-membership-move",
                                IconName::X,
                                self.text(tr!("dismiss_move_notice")),
                            )
                            .ghost()
                            .size(px(24.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.membership_move_notice = None;
                                cx.notify();
                            })),
                        ),
                    ),
            ),
        )
    }
}
