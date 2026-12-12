use super::{Error, Export, Skipped};
use crate::host_import::{Credential, Host, Plan, Preview};

/// Turns a Termius export into an import, with the records it left out.
pub fn plan(export: Export) -> Result<(Plan, Skipped), Error> {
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
                host_fingerprint: None,
                password,
                key: host.key,
            });
        }
    }
    for snippet in &export.snippets {
        preview.snippet(&snippet.label, &snippet.script)?;
    }
    Ok((
        Plan {
            preview,
            keys: export.keys,
            credentials,
        },
        export.skipped,
    ))
}
