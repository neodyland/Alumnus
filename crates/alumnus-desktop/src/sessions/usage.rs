use alumnus_sync_protocol::{EntityKey, EntityKind};
use gpui::App;
use uuid::Uuid;

use super::{Session, mode::SessionMode};
use crate::library_usage::{self, Item};

#[derive(Default)]
pub(super) struct AuthUsage {
    pending: Vec<Item>,
    accepted: Vec<Item>,
}

impl AuthUsage {
    pub(super) fn trying(&mut self, identity: Option<Item>, key: Option<Item>) {
        self.pending = identity.into_iter().chain(key).collect();
    }

    pub(super) fn finish_factor(&mut self, accepted: bool) {
        if accepted {
            self.accepted.append(&mut self.pending);
        }
        self.pending.clear();
    }
}

impl Session {
    pub(super) fn record_connection(&mut self, cx: &mut App) {
        let mut usage = std::mem::take(&mut self.usage);
        if matches!(self.mode, SessionMode::Probe { .. }) {
            return;
        }
        usage.finish_factor(true);
        let mut items = usage.accepted;
        let target = self.active_target();
        items.push(Item::known_host(&target.host, target.port));
        if let Some(library) = self.library {
            let hop = self.jumps.get(self.active_hop);
            let profile = hop.map_or(self.profile.as_ref(), |hop| hop.profile.as_ref());
            if let Some((_, id)) = profile {
                items.push(library.usage_item(EntityKey {
                    kind: EntityKind::Profile,
                    id: *id,
                }));
            }
            if hop.is_none()
                && let SessionMode::Forwarding(id, _) = self.mode
            {
                items.push(library.usage_item(EntityKey {
                    kind: EntityKind::ForwardingRule,
                    id,
                }));
            }
        }
        library_usage::record(items, cx);
    }

    pub(super) fn record_startup(&self, id: Uuid, cx: &mut App) {
        if let Some(library) = self.library {
            library_usage::record(
                vec![library.usage_item(EntityKey {
                    kind: EntityKind::Snippet,
                    id,
                })],
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_keys_do_not_replace_successful_factors() {
        let mut usage = AuthUsage::default();
        let accepted = Item::Key(None, Uuid::new_v4());
        let identity = Item::Identity(None, Uuid::new_v4());
        usage.trying(Some(identity.clone()), Some(accepted.clone()));
        usage.finish_factor(true);
        usage.trying(None, Some(Item::Key(None, Uuid::new_v4())));
        usage.finish_factor(false);
        assert_eq!(usage.accepted, [identity, accepted]);
        assert!(usage.pending.is_empty());
    }
}
