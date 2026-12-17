use alumnus_client_core::store::HostStar;
use gpui::{Context, IntoElement, div, prelude::*};
use gpui_component::{Disableable as _, button::ButtonVariants as _};
use gpui_kit_assets::IconName;
use uuid::Uuid;

use crate::{
    hosts::{Hosts, Library, RecentHost},
    tr, ui,
};

impl Hosts {
    pub(in crate::hosts) fn star_label(&self, starred: bool) -> String {
        if starred {
            self.text(tr!("unstar_host"))
        } else {
            self.text(tr!("star_host"))
        }
    }

    pub(super) fn star_action(
        &self,
        library: Library,
        id: Uuid,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let starred = self.library_store.is_starred(library, id);
        let icon = if starred {
            IconName::StarFill
        } else {
            IconName::Star
        };
        div()
            .flex_shrink_0()
            .when(!starred, |action| {
                action
                    .invisible()
                    .group_hover("editable-card", |style| style.visible())
            })
            .child(
                ui::icon_button("star-host", icon, self.star_label(starred))
                    .ghost()
                    .when(starred, |button| button.text_color(ui::WARNING.rgb()))
                    .disabled(self.pending || self.library_store.saving_stars)
                    .on_click(
                        cx.listener(move |hosts, _, _, cx| hosts.toggle_star(library, id, cx)),
                    ),
            )
    }

    pub(in crate::hosts) fn toggle_star(
        &mut self,
        library: Library,
        id: Uuid,
        cx: &mut Context<Self>,
    ) {
        if self.pending
            || self.library_store.saving_stars
            || self.saved_host(RecentHost { library, id }).is_none()
        {
            return;
        }
        let enabled = !self.library_store.is_starred(library, id);
        self.save_stars(vec![(library.host_star(id), enabled)], cx);
    }

    pub(in crate::hosts) fn save_stars(
        &mut self,
        changes: Vec<(HostStar, bool)>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.library_store.database.clone() else {
            return;
        };
        if changes.is_empty() {
            return;
        }
        self.library_store.saving_stars = true;
        let write = self
            .runtime
            .spawn(async move { store.update_host_stars(&changes).await.map(|()| changes) });
        cx.spawn(async move |this, cx| {
            let result = write.await;
            let _ = this.update(cx, |hosts, cx| {
                hosts.library_store.saving_stars = false;
                if let Ok(Ok(changes)) = result {
                    for (star, enabled) in changes {
                        if enabled {
                            hosts.library_store.stars.insert(star);
                        } else {
                            hosts.library_store.stars.remove(&star);
                        }
                    }
                } else {
                    hosts.error = Some(hosts.text(tr!("save_stars_failed")));
                    hosts.cancel_deferred_close();
                }
                hosts.finish_deferred_close(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
