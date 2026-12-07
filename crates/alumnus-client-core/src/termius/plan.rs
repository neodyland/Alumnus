use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Error, Export, Key, Skipped};
use crate::host_import::{Host, Preview};

/// What a Termius export turns into: hosts, groups, and snippets ready for one library write, the
/// keys to add to the keychain first, and the credentials to attach to the new profiles after.
pub struct Plan {
    pub preview: Preview,
    pub keys: Vec<Key>,
    pub credentials: Vec<Credential>,
    pub skipped: Skipped,
}

pub struct Credential {
    pub profile: Uuid,
    pub password: Option<Zeroizing<String>>,
    /// Index into [`Plan::keys`].
    pub key: Option<usize>,
}

pub fn plan(export: Export) -> Result<Plan, Error> {
    let mut preview = Preview::default();
    let paths: Vec<Vec<&str>> = (0..export.groups.len())
        .map(|index| {
            let mut path = Vec::new();
            let mut next = Some(index);
            while let Some(index) = next {
                path.push(export.groups[index].label.as_str());
                next = export.groups[index].parent;
            }
            path.reverse();
            path
        })
        .collect();
    for path in &paths {
        preview.group(path)?;
    }
    let mut credentials = Vec::new();
    for host in &export.hosts {
        let path = host.group.map_or(&[][..], |group| &paths[group]);
        let Some(profile) = preview.host(
            Host {
                name: &host.label,
                address: &host.address,
                username: &host.username,
                port: Some(host.port),
                tags: Vec::new(),
            },
            path,
        )?
        else {
            continue;
        };
        let password = (!host.password.is_empty()).then(|| host.password.clone());
        if password.is_some() || host.key.is_some() {
            credentials.push(Credential {
                profile,
                password,
                key: host.key,
            });
        }
    }
    for snippet in &export.snippets {
        preview.snippet(&snippet.label, &snippet.script)?;
    }
    Ok(Plan {
        preview,
        keys: export.keys,
        credentials,
        skipped: export.skipped,
    })
}
