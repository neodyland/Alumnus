use std::{
    cell::{Ref, RefCell},
    cmp::Reverse,
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

use alumnus_sync_protocol::{Document, EntityKey, EntityKind};
use gpui::{App, Entity, Global};
use uuid::Uuid;

use crate::appearance::Appearance;
use crate::hosts::Library;
pub(crate) use alumnus_client_core::store::library_usage::{Item, Order, Page};

#[derive(Default)]
struct Usage(RefCell<HashMap<Item, i64>>);
impl Global for Usage {}

pub(crate) fn initialize(items: HashMap<Item, i64>, cx: &mut App) {
    cx.set_global(Usage(RefCell::new(items)));
}

pub(crate) fn forget_connection(id: Uuid, cx: &App) {
    if let Some(usage) = cx.try_global::<Usage>() {
        usage
            .0
            .borrow_mut()
            .retain(|item, _| item.connection() != Some(id));
    }
}

pub(crate) fn record(items: Vec<Item>, cx: &mut App) {
    let Some(usage) = cx.try_global::<Usage>() else {
        return;
    };
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as i64;
    {
        let mut history = usage.0.borrow_mut();
        for item in &items {
            let last = history.entry(item.clone()).or_default();
            *last = time.max(*last);
        }
    }
    crate::session_logs::save_usage(items, time, cx);
    cx.refresh_windows();
}

#[derive(Default)]
pub(crate) struct Sort<'a> {
    order: Order,
    history: Option<Ref<'a, HashMap<Item, i64>>>,
    containers: HashMap<Item, i64>,
}

impl<'a> Sort<'a> {
    pub(crate) fn new(appearance: &Entity<Appearance>, page: Page, cx: &'a App) -> Self {
        let order = appearance.read(cx).library_order(page);
        Self {
            order,
            history: cx.try_global::<Usage>().map(|usage| usage.0.borrow()),
            containers: HashMap::new(),
        }
    }

    // Derive recency from current membership, even when a search hides some children.
    pub(crate) fn with_members<'b>(
        mut self,
        records: impl Iterator<Item = (Library, &'b Document)>,
    ) -> Self {
        if !matches!(self.order, Order::Newest | Order::Oldest) {
            return self;
        }
        let Some(history) = &self.history else {
            return self;
        };
        let mut parents = HashMap::new();
        for (library, document) in records {
            let (id, kind) = match document {
                Document::Group {
                    parent_id: Some(parent),
                    ..
                } => {
                    parents.insert(
                        library.usage_item(document.key()),
                        library.usage_item(EntityKey {
                            kind: EntityKind::Group,
                            id: *parent,
                        }),
                    );
                    continue;
                }
                Document::Profile {
                    group_id: Some(id), ..
                } => (*id, EntityKind::Group),
                Document::Snippet {
                    package_id: Some(id),
                    ..
                } => (*id, EntityKind::SnippetPackage),
                _ => continue,
            };
            if let Some(&time) = history.get(&library.usage_item(document.key())) {
                let last = self
                    .containers
                    .entry(library.usage_item(EntityKey { id, kind }))
                    .or_default();
                *last = time.max(*last);
            }
        }
        if !parents.is_empty() {
            let mut children: Vec<_> = self
                .containers
                .iter()
                .map(|(key, &time)| (key.clone(), time))
                .collect();
            children.sort_unstable_by_key(|(_, time)| Reverse(*time));
            for (child, time) in children {
                let mut current = &child;
                while let Some(parent) = parents.get(current) {
                    let last = self.containers.entry(parent.clone()).or_default();
                    if *last >= time {
                        break;
                    }
                    *last = time;
                    current = parent;
                }
            }
        }
        self
    }

    pub(crate) fn by<T, N: Ord>(
        &self,
        rows: &mut [T],
        name: impl Fn(&T) -> N,
        item: impl Fn(&T) -> Item,
    ) {
        self.by_time(rows, name, |row| {
            let key = item(row);
            self.containers
                .get(&key)
                .or_else(|| self.history.as_ref()?.get(&key))
                .copied()
        });
    }

    fn by_time<T, N: Ord>(
        &self,
        rows: &mut [T],
        name: impl Fn(&T) -> N,
        time: impl Fn(&T) -> Option<i64>,
    ) {
        match self.order {
            Order::Ascending => rows.sort_by_cached_key(name),
            Order::Descending => rows.sort_by_cached_key(|row| Reverse(name(row))),
            Order::Newest => rows.sort_by_cached_key(|row| (Reverse(time(row)), name(row))),
            Order::Oldest => rows.sort_by_cached_key(|row| (time(row), name(row))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unused_items_are_older_than_any_usage_and_ties_are_alphabetical() {
        for (order, expected) in [
            (Order::Ascending, ["a", "b", "c", "d"]),
            (Order::Descending, ["d", "c", "b", "a"]),
            (Order::Oldest, ["c", "a", "d", "b"]),
            (Order::Newest, ["b", "a", "d", "c"]),
        ] {
            let mut rows = [("d", Some(1)), ("b", Some(2)), ("a", Some(1)), ("c", None)];
            Sort {
                order,
                ..Default::default()
            }
            .by_time(&mut rows, |row| row.0, |row| row.1);
            assert_eq!(rows.map(|row| row.0), expected);
        }
    }

    #[test]
    fn package_uses_its_most_recent_snippet_even_when_sorting_oldest_first() {
        let package = EntityKey {
            kind: EntityKind::SnippetPackage,
            id: Uuid::new_v4(),
        };
        let snippets = [35, 11, 24].map(|time| {
            (
                Document::Snippet {
                    id: Uuid::new_v4(),
                    name: "Test".into(),
                    script: "pwd".into(),
                    inputs: vec![],
                    package_id: Some(package.id),
                    targets: vec![],
                },
                time,
            )
        });
        let usage = Usage::default();
        let local = Library::Local;
        for (snippet, time) in &snippets {
            usage
                .0
                .borrow_mut()
                .insert(local.usage_item(snippet.key()), *time);
        }
        let sort = Sort {
            order: Order::Oldest,
            history: Some(usage.0.borrow()),
            ..Default::default()
        }
        .with_members(snippets.iter().map(|(doc, _)| (local, doc)));
        assert_eq!(sort.containers[&local.usage_item(package)], 35);
    }

    #[test]
    fn group_order_includes_descendants_and_never_crosses_vaults() {
        let local = Library::Local;
        let other = Library::Cloud(Uuid::new_v4());
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let nested = Document::Group {
            id: child,
            parent_id: Some(parent),
            name: "Child".into(),
            settings: Default::default(),
        };
        let profile: Document = serde_json::from_value(serde_json::json!({
            "kind": "profile", "id":Uuid::new_v4(), "host":"example.test", "name":"Test",
            "username":"guest", "group_id":child
        }))
        .unwrap();
        let usage = Usage::default();
        usage
            .0
            .borrow_mut()
            .insert(local.usage_item(profile.key()), 42);
        let sort = Sort {
            order: Order::Newest,
            history: Some(usage.0.borrow()),
            ..Default::default()
        }
        .with_members(
            [
                (local, &profile),
                (local, &nested),
                (other, &nested),
                (other, &profile),
            ]
            .into_iter(),
        );
        let key = EntityKey {
            kind: EntityKind::Group,
            id: parent,
        };
        assert_eq!(sort.containers[&local.usage_item(key)], 42);
        assert!(!sort.containers.contains_key(&other.usage_item(key)));
    }
}
