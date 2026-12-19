use std::collections::{HashMap, HashSet};

use alumnus_sync_protocol::Document;
use uuid::Uuid;

use crate::{credentials::profile_target_in, ssh::Target, store::canonical_host};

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
    /// Existing groups whose settings were used to plan this import, never written back.
    pub expected_groups: Vec<Document>,
}

impl Changes {
    pub(crate) fn matches_existing(&self, stored: &[Document]) -> bool {
        self.updated
            .iter()
            .map(|update| &update.expected)
            .chain(&self.expected_groups)
            .all(|expected| stored.contains(expected))
    }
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
        ssh_port: Option<u16>,
        telnet_port: Option<u16>,
        username: String,
    },
    Group {
        parent: Option<Uuid>,
        name: String,
    },
    Snippet {
        package: Option<Uuid>,
        name: String,
    },
    Package(String),
}

fn address(host: &str) -> String {
    let host = host.trim();
    canonical_host(
        host.strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host),
    )
}

/// Only profiles at imported endpoints need a credential-store lookup.
pub fn matching_profiles<'a>(
    imported: &[Document],
    existing: &'a [Document],
) -> impl Iterator<Item = (&'a Document, Uuid, Target)> {
    matching_profile_positions(imported, existing)
        .map(move |(index, id, target)| (&existing[index], id, target))
}

pub fn matching_profile_positions<'a>(
    imported: &[Document],
    existing: &'a [Document],
) -> impl Iterator<Item = (usize, Uuid, Target)> + 'a {
    let endpoints: HashSet<_> = imported
        .iter()
        .filter_map(|document| {
            let (_, target) = profile_target_in(document, imported)?;
            Some((address(&target.host), target.port))
        })
        .collect();
    existing
        .iter()
        .enumerate()
        .filter_map(move |(index, document)| {
            let (id, target) = profile_target_in(document, existing)?;
            endpoints
                .contains(&(address(&target.host), target.port))
                .then_some((index, id, target))
        })
}

fn identities<'a>(
    documents: &'a [Document],
    usernames: &'a HashMap<Uuid, String>,
) -> impl Iterator<Item = (Identity, &'a Document)> {
    documents.iter().filter_map(move |document| {
        let identity = match document {
            Document::Profile { id, terminal, .. } => {
                let (_, target) = profile_target_in(document, documents)?;
                Identity::Host {
                    address: address(&target.host),
                    ssh_port: document.ssh_enabled().then_some(target.port),
                    telnet_port: terminal.telnet.map(|settings| settings.port),
                    username: usernames
                        .get(id)
                        .unwrap_or(&target.username)
                        .trim()
                        .to_owned(),
                }
            }
            Document::Group {
                name, parent_id, ..
            } => Identity::Group {
                parent: *parent_id,
                name: name.trim().to_owned(),
            },
            Document::Snippet {
                name, package_id, ..
            } if !name.trim().is_empty() => Identity::Snippet {
                package: *package_id,
                name: name.trim().to_owned(),
            },
            Document::SnippetPackage { name, .. } => Identity::Package(name.trim().to_owned()),
            _ => return None,
        };
        Some((identity, document))
    })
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
    reconcile_with_usernames(imported, existing, mode, &HashMap::new())
}

/// Device-only usernames affect matching, never the expected shared document of an update.
pub fn reconcile_with_usernames(
    imported: &[Document],
    existing: &[Document],
    mode: Mode,
    usernames: &HashMap<Uuid, String>,
) -> Reconciled {
    let (duplicates, mut replaced) = match_records(imported, existing, usernames);
    if mode == Mode::Add {
        replaced.clear();
    }
    let mut reconciled = Reconciled {
        duplicates,
        remap: replaced
            .iter()
            .map(|(&id, doc)| (id, doc.key().id))
            .collect(),
        ..Default::default()
    };
    let remap = |id: Uuid| Some(*reconciled.remap.get(&id).unwrap_or(&id));
    let mut destination_groups: Vec<_> = existing
        .iter()
        .filter(|document| matches!(document, Document::Group { .. }))
        .cloned()
        .collect();
    for document in imported {
        let Some(&existing) = replaced.get(&document.key().id) else {
            let mut added = document.clone();
            super::map_references(&mut added, remap);
            if matches!(added, Document::Group { .. }) {
                destination_groups.push(added.clone());
            }
            preserve_port(document, imported, &mut added, &destination_groups);
            reconciled.changes.added.push(added);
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
                    terminal,
                    tags,
                    group_id,
                    ..
                },
                Document::Profile {
                    name: existing_name,
                    host: existing_host,
                    port: existing_port,
                    username: existing_username,
                    terminal: existing_terminal,
                    tags: existing_tags,
                    ..
                },
            ) => {
                existing_name.clone_from(name);
                existing_host.clone_from(host);
                *existing_port = *port;
                existing_username.clone_from(username);
                existing_terminal.telnet = terminal.telnet;
                existing_tags.clone_from(tags);
                if let Some(group) = group_id {
                    updated.set_parent_group(remap(*group));
                }
            }
            (
                Document::Snippet {
                    script,
                    inputs,
                    targets,
                    ..
                },
                Document::Snippet {
                    script: existing_script,
                    inputs: existing_inputs,
                    targets: existing_targets,
                    ..
                },
            ) => {
                existing_script.clone_from(script);
                existing_inputs.clone_from(inputs);
                // A replacement script must never inherit the old script's execution targets.
                *existing_targets = targets.iter().copied().filter_map(remap).collect();
            }
            _ => continue,
        }
        preserve_port(document, imported, &mut updated, &destination_groups);
        reconciled.changes.updated.push(Update {
            expected: existing.clone(),
            document: updated,
        });
    }
    let changes = &mut reconciled.changes;
    let mut groups: HashMap<_, _> = existing
        .iter()
        .filter_map(|group| match group {
            Document::Group { id, .. } => Some((*id, group)),
            _ => None,
        })
        .collect();
    // An update may also keep its existing parent when the source omits the group.
    let parents = changes
        .added
        .iter()
        .chain(changes.updated.iter().map(|update| &update.document))
        .filter_map(Document::parent_group);
    let reused = imported.iter().filter_map(|document| match document {
        Document::Group { id, .. } => reconciled.remap.get(id).copied(),
        _ => None,
    });
    for id in reused.chain(parents) {
        let mut next = Some(id);
        while let Some(group) = next.and_then(|id| groups.remove(&id)) {
            changes.expected_groups.push(group.clone());
            next = group.parent_group();
        }
    }
    reconciled
}

fn preserve_port(
    source: &Document,
    imported: &[Document],
    destination: &mut Document,
    groups: &[Document],
) {
    // Reusing a group must not redirect an imported host to another endpoint.
    if let Some((_, source)) = profile_target_in(source, imported)
        && let Some((_, target)) = profile_target_in(destination, groups)
        && source.port != target.port
        && let Document::Profile { port, .. } = destination
    {
        *port = Some(source.port);
    }
}

/// Preview counts do not require cloning documents or preparing any writes.
pub fn duplicate_counts(
    imported: &[Document],
    existing: &[Document],
    usernames: &HashMap<Uuid, String>,
) -> (Duplicates, usize) {
    let (duplicates, matched) = match_records(imported, existing, usernames);
    (duplicates, matched.len())
}

fn match_records<'a>(
    imported: &[Document],
    existing: &'a [Document],
    usernames: &'a HashMap<Uuid, String>,
) -> (Duplicates, HashMap<Uuid, &'a Document>) {
    let mut candidates: Vec<_> = identities(existing, usernames).collect();
    candidates.sort_by_key(|(_, document)| (sort_name(document), document.key().id));
    let mut index = HashMap::new();
    for (identity, document) in candidates {
        index.entry(identity).or_insert(document);
    }
    let mut duplicates = Duplicates::default();
    let mut replaced: HashMap<Uuid, &Document> = HashMap::new();
    let mut claimed = HashSet::new();
    let mut containers = HashMap::new();
    for (mut identity, document) in identities(imported, &HashMap::new()) {
        if let Identity::Group {
            parent: Some(id), ..
        }
        | Identity::Snippet {
            package: Some(id), ..
        } = &mut identity
        {
            // A newly added parent cannot have existing children, even under a duplicate name.
            let Some(destination) = containers.get(id) else {
                continue;
            };
            *id = *destination;
        }
        let Some(&found) = index.get(&identity) else {
            continue;
        };
        match document {
            Document::Profile { .. } => duplicates.hosts += 1,
            Document::Group { .. } => duplicates.groups += 1,
            Document::SnippetPackage { .. } => duplicates.packages += 1,
            _ => duplicates.snippets += 1,
        }
        let first = claimed.insert(found.key());
        if first
            && matches!(
                document,
                Document::Group { .. } | Document::SnippetPackage { .. }
            )
        {
            containers.insert(document.key().id, found.key().id);
        }
        if first {
            replaced.insert(document.key().id, found);
        }
    }
    (duplicates, replaced)
}
