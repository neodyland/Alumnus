use super::*;

pub(super) const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_DOCUMENTS: usize = alumnus_sync_protocol::MAX_VAULT_RECORDS;
pub(super) const MAX_GROUP_DEPTH: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Putty,
    MobaXterm,
    Csv,
    SecureCrt,
    SshConfig,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Could not read the selected file")]
    Read(#[from] std::io::Error),
    #[error("The file exceeds 8 MiB")]
    FileTooLarge,
    #[error("The file contains more than 1,024 hosts and groups")]
    TooManyRecords,
    #[error("The file could not be read in the selected format")]
    Format,
}

#[derive(Clone, Default)]
pub struct Preview {
    pub(super) documents: Vec<Document>,
    pub(super) groups: HashMap<(Option<Uuid>, String), Uuid>,
    pub skipped: usize,
    pub hosts: usize,
    pub snippets: usize,
}

impl Preview {
    pub fn groups(&self) -> usize {
        self.documents
            .iter()
            .filter(|document| matches!(document, Document::Group { .. }))
            .count()
    }

    pub fn documents(&self) -> &[Document] {
        &self.documents
    }
}

pub fn read(path: &Path, format: Format) -> Result<Preview, Error> {
    let bytes = crate::file_import::read(path, MAX_FILE_BYTES).map_err(|error| match error {
        crate::file_import::Error::Io(error) => Error::from(error),
        crate::file_import::Error::NotFile => Error::Format,
        crate::file_import::Error::TooLarge => Error::FileTooLarge,
    })?;
    let fallback = if matches!(
        format,
        Format::Putty | Format::MobaXterm | Format::SecureCrt
    ) {
        encoding_rs::WINDOWS_1252
    } else {
        encoding_rs::UTF_8
    };
    let encoding = if encoding_rs::Encoding::for_bom(&bytes).is_some()
        || std::str::from_utf8(&bytes).is_err()
    {
        fallback
    } else {
        encoding_rs::UTF_8
    };
    let (content, _, errors) = encoding.decode(&bytes);
    if errors || content.contains('\0') {
        return Err(Error::Format);
    }
    parse(&content, format)
}

pub(super) fn parse(text: &str, format: Format) -> Result<Preview, Error> {
    let mut preview = Preview::default();
    match format {
        Format::Putty => formats::putty(text, &mut preview)?,
        Format::MobaXterm => formats::moba(text, &mut preview)?,
        Format::Csv => formats::csv(text, &mut preview)?,
        Format::SecureCrt => formats::secure_crt(text, &mut preview)?,
        Format::SshConfig => ssh_config::parse(text, &mut preview)?,
    }
    Ok(preview)
}

/// Checks an import against the library's `existing` documents: only importable kinds, no key
/// written twice, updates that keep their key, and every parent group and snippet package either
/// in the library or added before the records inside it.
pub(crate) fn validate_import(
    changes: &Changes,
    existing: &[Document],
) -> Result<(), InvalidField> {
    let mut containers: HashSet<EntityKey> = existing
        .iter()
        .map(Document::key)
        .filter(|key| matches!(key.kind, EntityKind::Group | EntityKind::SnippetPackage))
        .collect();
    let mut keys = HashSet::new();
    let updates = changes.updated.iter().map(|update| {
        let importable = update.document.key() == update.expected.key()
            && matches!(
                update.document,
                Document::Profile { .. } | Document::Snippet { .. }
            );
        (&update.document, importable)
    });
    let added = changes.added.iter().map(|document| {
        let importable = !matches!(
            document,
            Document::Credential { .. } | Document::Encrypted { .. }
        );
        (document, importable)
    });
    for (document, importable) in added.chain(updates) {
        let key = document.key();
        let group = document.parent_group().map(|id| EntityKey {
            kind: EntityKind::Group,
            id,
        });
        let package = match document {
            Document::Snippet {
                package_id: Some(id),
                ..
            } => Some(EntityKey {
                kind: EntityKind::SnippetPackage,
                id: *id,
            }),
            _ => None,
        };
        if !importable
            || !keys.insert(key)
            || group
                .into_iter()
                .chain(package)
                .any(|container| !containers.contains(&container))
        {
            return Err(InvalidField::ParentGroup);
        }
        document.validate()?;
        if matches!(key.kind, EntityKind::Group | EntityKind::SnippetPackage) {
            containers.insert(key);
        }
    }
    Ok(())
}

/// Points every reference `document` holds to another record through `map`, dropping the
/// references `map` returns `None` for.
pub(crate) fn map_references(document: &mut Document, map: impl Fn(Uuid) -> Option<Uuid>) {
    let map_all = |ids: &mut Vec<Uuid>| *ids = ids.iter().filter_map(|&id| map(id)).collect();
    let parent = document.parent_group().and_then(&map);
    document.set_parent_group(parent);
    match document {
        Document::Profile {
            jump_hosts,
            terminal,
            ..
        } => {
            if let Some(jump_hosts) = jump_hosts {
                map_all(jump_hosts);
            }
            terminal.startup_snippet = terminal.startup_snippet.and_then(&map);
        }
        Document::Group { settings, .. } => {
            if let Some(jump_hosts) = &mut settings.jump_hosts {
                map_all(jump_hosts);
            }
            settings.identity = settings.identity.and_then(&map);
        }
        Document::Snippet {
            package_id,
            targets,
            ..
        } => {
            *package_id = package_id.and_then(&map);
            map_all(targets);
        }
        Document::ForwardingRule { ssh_host, .. } => *ssh_host = ssh_host.and_then(&map),
        _ => {}
    }
}

impl Preview {
    /// A preview of whole records, such as a backup's, ordered so that every group comes after its
    /// parent and every snippet package before the snippets in it. A group whose ancestry is
    /// cyclic moves to the top level.
    pub(crate) fn from_records(mut documents: Vec<Document>) -> Result<Self, Error> {
        if documents.len() > MAX_DOCUMENTS {
            return Err(Error::TooManyRecords);
        }
        let parents: HashMap<Uuid, Option<Uuid>> = documents
            .iter()
            .filter(|document| matches!(document, Document::Group { .. }))
            .map(|document| (document.key().id, document.parent_group()))
            .collect();
        let depth = |id: Uuid| {
            let mut depth = 0;
            let mut next = parents.get(&id).copied().flatten();
            while let Some(parent) = next {
                depth += 1;
                if depth > parents.len() {
                    return None;
                }
                next = parents.get(&parent).copied().flatten();
            }
            Some(depth)
        };
        let mut ranked: Vec<_> = documents
            .drain(..)
            .map(|mut document| {
                let rank = match document {
                    Document::Group { id, .. } => match depth(id) {
                        Some(depth) => depth,
                        None => {
                            document.set_parent_group(None);
                            0
                        }
                    },
                    Document::SnippetPackage { .. } => parents.len() + 1,
                    _ => parents.len() + 2,
                };
                (rank, document)
            })
            .collect();
        ranked.sort_by_key(|(rank, _)| *rank);
        let mut preview = Preview::default();
        for (_, document) in ranked {
            match document {
                Document::Profile { .. } => preview.hosts += 1,
                Document::Snippet { .. } => preview.snippets += 1,
                _ => {}
            }
            preview.documents.push(document);
        }
        Ok(preview)
    }
}

#[derive(Default)]
pub(crate) struct Host<'a> {
    pub(crate) name: &'a str,
    pub(crate) address: &'a str,
    pub(crate) username: &'a str,
    pub(crate) port: Option<u16>,
    pub(crate) tags: Vec<String>,
}

impl Preview {
    pub(super) fn push(&mut self, document: Document) -> Result<(), Error> {
        if self.documents.len() == MAX_DOCUMENTS {
            return Err(Error::TooManyRecords);
        }
        self.documents.push(document);
        Ok(())
    }

    pub(crate) fn group(&mut self, path: &[&str]) -> Result<Option<Uuid>, Error> {
        let path: Vec<_> = path
            .iter()
            .map(|part| part.trim())
            .filter(|part| !part.is_empty())
            .collect();
        if path.len() > MAX_GROUP_DEPTH
            || path
                .iter()
                .any(|name| name.len() > 200 || name.chars().any(char::is_control))
        {
            self.skipped += 1;
            return Ok(None);
        }
        let mut parent = None;
        for name in path {
            let key = (parent, name.to_owned());
            let id = if let Some(&id) = self.groups.get(&key) {
                id
            } else {
                let id = Uuid::new_v4();
                self.push(Document::Group {
                    id,
                    name: name.to_owned(),
                    parent_id: parent,
                    settings: Default::default(),
                })?;
                self.groups.insert(key, id);
                id
            };
            parent = Some(id);
        }
        Ok(parent)
    }

    /// Adds a profile and its groups, returning the new profile's id unless the host was skipped.
    pub(crate) fn host(&mut self, source: Host<'_>, group: &[&str]) -> Result<Option<Uuid>, Error> {
        let Some(port) = source.port else {
            self.skipped += 1;
            return Ok(None);
        };
        let address = source.address.trim();
        let address = address
            .strip_prefix('[')
            .and_then(|address| address.strip_suffix(']'))
            .unwrap_or(address);
        let name = source.name.trim();
        let mut tags = Vec::new();
        let mut seen_tags = std::collections::HashSet::new();
        for tag in source.tags {
            if valid_tag(&tag) && seen_tags.insert(tag.to_lowercase()) {
                tags.push(tag);
                if tags.len() == alumnus_sync_protocol::MAX_HOST_TAGS {
                    break;
                }
            }
        }
        let mut document = Document::Profile {
            id: Uuid::new_v4(),
            name: if name.is_empty() { address } else { name }.to_owned(),
            host: address.to_owned(),
            port: Some(port),
            username: source.username.trim().to_owned(),
            group_id: None,
            backspace: None,
            terminal: Default::default(),
            proxy: None,
            tags,
            jump_hosts: None,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        };
        if document.validate().is_err() {
            self.skipped += 1;
            return Ok(None);
        }
        let skipped = self.skipped;
        let parent = self.group(group)?;
        if self.skipped != skipped {
            return Ok(None);
        }
        document.set_parent_group(parent);
        let id = document.key().id;
        self.push(document)?;
        self.hosts += 1;
        Ok(Some(id))
    }

    pub(crate) fn snippet(&mut self, name: &str, script: &str) -> Result<(), Error> {
        let document = Document::Snippet {
            id: Uuid::new_v4(),
            name: name.trim().to_owned(),
            script: script.to_owned(),
            package_id: None,
            targets: Vec::new(),
        };
        if document.validate().is_err() {
            self.skipped += 1;
            return Ok(());
        }
        self.push(document)?;
        self.snippets += 1;
        Ok(())
    }
}

pub(super) fn port(value: &str) -> Option<u16> {
    match value.trim() {
        "" => Some(DEFAULT_PORT),
        value => value.parse().ok().filter(|&value| value != 0),
    }
}

pub(super) fn is_ssh(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "" | "ssh" | "ssh1" | "ssh2"
    )
}
