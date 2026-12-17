use std::collections::HashSet;

use alumnus_client_core::store::{HostStar, Store};
use alumnus_sync_protocol::Document;
use uuid::Uuid;

use crate::hosts::{Library, Scope};

#[derive(Default)]
pub(in crate::hosts) struct LibraryStore {
    pub(in crate::hosts) database: Option<Store>,
    pub(in crate::hosts) local: Vec<Document>,
    pub(in crate::hosts) stars: HashSet<HostStar>,
    pub(in crate::hosts) saving_stars: bool,
}

impl Library {
    fn team_id(self) -> Option<Uuid> {
        match self {
            Self::Team(_, team) => Some(team),
            _ => None,
        }
    }

    pub(crate) fn usage_item(
        self,
        key: alumnus_sync_protocol::EntityKey,
    ) -> alumnus_client_core::store::library_usage::Item {
        alumnus_client_core::store::library_usage::Item::Record {
            connection: self.connection(),
            team: self.team_id(),
            key,
        }
    }

    pub(in crate::hosts) fn host_star(self, host: Uuid) -> HostStar {
        HostStar {
            connection: self.connection(),
            team: self.team_id(),
            host,
        }
    }
}

impl LibraryStore {
    pub(in crate::hosts) fn is_starred(&self, library: Library, id: Uuid) -> bool {
        self.stars.contains(&library.host_star(id))
    }

    pub(super) fn starred_profiles<'a>(
        &self,
        scope: Scope,
        profiles: &[(Library, &'a Document)],
    ) -> Vec<(Library, &'a Document)> {
        if scope != Scope::All || self.stars.is_empty() {
            return Vec::new();
        }
        profiles
            .iter()
            .copied()
            .filter(|(library, record)| self.is_starred(*library, record.key().id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starred_section_uses_only_visible_hosts_in_the_matching_vault_on_the_home_screen() {
        let id = Uuid::new_v4();
        let group = Uuid::new_v4();
        let profile: Document = serde_json::from_value(serde_json::json!({
            "kind": "profile", "id": id, "group_id": group,
            "name": "Build", "host": "build.example.test", "username": "alice"
        }))
        .unwrap();
        let connection = Uuid::new_v4();
        let team = Library::Team(connection, Uuid::new_v4());
        let profiles = [
            (Library::Local, &profile),
            (Library::Cloud(connection), &profile),
            (team, &profile),
        ];
        let mut store = LibraryStore::default();
        assert!(store.starred_profiles(Scope::All, &profiles).is_empty());
        store.stars.insert(team.host_star(id));
        assert_eq!(
            store.starred_profiles(Scope::All, &profiles),
            [(team, &profile)]
        );
        assert!(
            store
                .starred_profiles(Scope::All, &profiles[..2])
                .is_empty()
        );
        assert!(
            store
                .starred_profiles(Scope::Group(team, group), &profiles)
                .is_empty()
        );
    }
}
