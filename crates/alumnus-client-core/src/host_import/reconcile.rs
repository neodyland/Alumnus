use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::Document;
use uuid::Uuid;

use crate::{ssh::DEFAULT_PORT, store::canonical_host};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Every imported record is created new.
    #[default]
    Add,
    /// A record that duplicates an existing one updates it in place.
    Replace,
}

/// Imported records that duplicate a record already in the library, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Duplicates {
    pub hosts: usize,
    pub groups: usize,
    pub snippets: usize,
    pub packages: usize,
}

/// One library write: documents to create, and existing documents to overwrite in place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<Document>,
    pub updated: Vec<Update>,
}

/// An overwrite of `expected`, rejected if the stored document no longer equals it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub expected: Document,
    pub document: Document,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reconciled {
    pub changes: Changes,
    /// Imported id to the id of the existing record it replaces or merges into.
    pub remap: HashMap<Uuid, Uuid>,
    pub duplicates: Duplicates,
}

/// What makes two records the same record.
#[derive(Hash, PartialEq, Eq)]
enum Identity {
    Host {
        address: String,
        port: u16,
        username: String,
    },
    Group(Vec<String>),
    Snippet(String),
    Package(String),
}

fn identities(documents: &[Document]) -> impl Iterator<Item = (Identity, &Document)> {
    let names: HashMap<Uuid, (&str, Option<Uuid>)> = documents
        .iter()
        .filter_map(|document| match document {
            Document::Group {
                id,
                name,
                parent_id,
                ..
            } => Some((*id, (name.as_str(), *parent_id))),
            _ => None,
        })
        .collect();
    documents.iter().filter_map(move |document| {
        let identity = match document {
            Document::Profile {
                host,
                port,
                username,
                ..
            } => {
                let address = host.trim();
                let address = address
                    .strip_prefix('[')
                    .and_then(|address| address.strip_suffix(']'))
                    .unwrap_or(address);
                Identity::Host {
                    address: canonical_host(address),
                    port: port.unwrap_or(DEFAULT_PORT),
                    username: username.trim().to_owned(),
                }
            }
            Document::Group { id, .. } => Identity::Group(group_path(&names, *id)?),
            Document::Snippet { name, .. } => Identity::Snippet(name.trim().to_owned()),
            Document::SnippetPackage { name, .. } => Identity::Package(name.trim().to_owned()),
            _ => return None,
        };
        Some((identity, document))
    })
}

/// Names from the root to `id`, or `None` for a group whose ancestry is broken or cyclic.
fn group_path(names: &HashMap<Uuid, (&str, Option<Uuid>)>, id: Uuid) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut next = Some(id);
    while let Some(id) = next {
        if path.len() == names.len() {
            return None;
        }
        let (name, parent) = names.get(&id)?;
        path.push(name.trim().to_owned());
        next = *parent;
    }
    path.reverse();
    Some(path)
}

fn sort_name(document: &Document) -> &str {
    match document {
        Document::Profile { name, .. }
        | Document::Group { name, .. }
        | Document::Snippet { name, .. }
        | Document::SnippetPackage { name, .. } => name,
        _ => "",
    }
}

/// Matches `imported` against the library's `existing` documents. `imported` must list groups
/// before their children and snippet packages before their snippets, as a [`super::Preview`]
/// does. Forwarding rules have no identity, so they are always added.
pub fn reconcile(imported: &[Document], existing: &[Document], mode: Mode) -> Reconciled {
    let mut candidates: Vec<_> = identities(existing).collect();
    candidates.sort_by_key(|(_, document)| (sort_name(document), document.key().id));
    let mut index = HashMap::new();
    for (identity, document) in candidates {
        index.entry(identity).or_insert(document);
    }
    let mut reconciled = Reconciled::default();
    let mut replaced: HashMap<Uuid, &Document> = HashMap::new();
    let mut claimed = HashSet::new();
    for (identity, document) in identities(imported) {
        let Some(&found) = index.get(&identity) else {
            continue;
        };
        let duplicates = &mut reconciled.duplicates;
        match document {
            Document::Profile { .. } => duplicates.hosts += 1,
            Document::Group { .. } => duplicates.groups += 1,
            Document::SnippetPackage { .. } => duplicates.packages += 1,
            _ => duplicates.snippets += 1,
        }
        if mode == Mode::Replace && claimed.insert(found.key()) {
            replaced.insert(document.key().id, found);
            reconciled.remap.insert(document.key().id, found.key().id);
        }
    }
    let remap = |id: Uuid| Some(*reconciled.remap.get(&id).unwrap_or(&id));
    for document in imported {
        let Some(&existing) = replaced.get(&document.key().id) else {
            let mut document = document.clone();
            super::map_references(&mut document, remap);
            reconciled.changes.added.push(document);
            continue;
        };
        let mut updated = existing.clone();
        match (document, &mut updated) {
            (
                Document::Profile {
                    name,
                    host,
                    port,
                    username,
                    tags,
                    group_id,
                    ..
                },
                Document::Profile {
                    name: existing_name,
                    host: existing_host,
                    port: existing_port,
                    username: existing_username,
                    tags: existing_tags,
                    ..
                },
            ) => {
                existing_name.clone_from(name);
                existing_host.clone_from(host);
                *existing_port = *port;
                existing_username.clone_from(username);
                existing_tags.clone_from(tags);
                if let Some(group) = group_id {
                    updated.set_parent_group(remap(*group));
                }
            }
            (
                Document::Snippet { script, .. },
                Document::Snippet {
                    script: existing_script,
                    ..
                },
            ) => existing_script.clone_from(script),
            _ => continue,
        }
        reconciled.changes.updated.push(Update {
            expected: existing.clone(),
            document: updated,
        });
    }
    reconciled
}
