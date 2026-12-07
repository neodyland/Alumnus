use super::*;

pub(super) const MAX_IMPORT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, sqlx::FromRow)]
pub struct KnownHost {
    pub host: String,
    pub port: u16,
    #[sqlx(flatten)]
    pub key: HostKey,
}

impl KnownHost {
    pub fn display_address(&self) -> String {
        if self.port == DEFAULT_PORT {
            self.host.clone()
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

impl HostKey {
    pub(crate) fn from_public_key(key: &PublicKey) -> Result<Self, russh::keys::ssh_key::Error> {
        Ok(Self {
            algorithm: key.algorithm().to_string(),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            public_key: key.to_bytes()?,
        })
    }
}

#[derive(Default)]
pub struct ImportPreview {
    pub entries: Vec<KnownHost>,
    pub skipped: usize,
}

#[derive(Default)]
pub struct ImportResult {
    pub added: usize,
    pub existing: usize,
    pub conflicts: usize,
}

pub fn read_import(path: &Path, candidates: &[(String, u16)]) -> io::Result<ImportPreview> {
    use crate::file_import;
    let input = file_import::read(path, MAX_IMPORT_BYTES).map_err(|error| match error {
        file_import::Error::Io(error) => error,
        file_import::Error::NotFile => {
            io::Error::new(io::ErrorKind::InvalidInput, "Expected a regular file")
        }
        file_import::Error::TooLarge => {
            io::Error::new(io::ErrorKind::InvalidData, "known_hosts file is too large")
        }
    })?;
    let input = std::str::from_utf8(&input)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(parse_import(input, candidates))
}

pub(super) fn parse_import(input: &str, candidates: &[(String, u16)]) -> ImportPreview {
    let mut preview = ImportPreview::default();
    let mut revoked = HashSet::new();
    let mut parsed = Vec::new();
    for line in input.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((marker, patterns, key)) = parse_line(line) else {
            preview.skipped += 1;
            continue;
        };
        if let Some(marker) = marker {
            if marker == "@revoked" {
                revoked.insert(key.public_key);
            }
            preview.skipped += 1;
            continue;
        }
        parsed.push((patterns, key));
    }

    let mut by_endpoint = BTreeMap::<(String, u16), Option<HostKey>>::new();
    for (patterns, key) in parsed {
        if revoked.contains(&key.public_key) {
            preview.skipped += 1;
            continue;
        }
        let mut add = |endpoint| {
            let candidate = by_endpoint
                .entry(endpoint)
                .or_insert_with(|| Some(key.clone()));
            if candidate.as_ref() != Some(&key) {
                *candidate = None;
            }
        };
        match patterns {
            HostPatterns::Patterns(patterns)
                if patterns.iter().all(|pattern| !pattern.starts_with('!')) =>
            {
                for pattern in patterns {
                    if let Some(endpoint) = parse_endpoint(&pattern) {
                        add(endpoint);
                    } else {
                        preview.skipped += 1;
                    }
                }
            }
            HostPatterns::HashedName { salt, hash } => {
                let hmac = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
                let mut found = false;
                for (host, port) in candidates {
                    if *port == 0 || !valid_host(host) {
                        continue;
                    }
                    let address = if *port == DEFAULT_PORT {
                        std::borrow::Cow::Borrowed(host.as_str())
                    } else {
                        std::borrow::Cow::Owned(format!("[{host}]:{port}"))
                    };
                    if hmac::verify(&hmac, address.as_bytes(), &hash).is_ok() {
                        add((canonical_host(host), *port));
                        found = true;
                    }
                }
                if !found {
                    preview.skipped += 1;
                }
            }
            _ => preview.skipped += 1,
        }
    }
    for ((host, port), key) in by_endpoint {
        if let Some(key) = key {
            preview.entries.push(KnownHost { host, port, key });
        } else {
            preview.skipped += 1;
        }
    }
    preview
}

pub(super) fn parse_line(line: &str) -> Option<(Option<&str>, HostPatterns, HostKey)> {
    let mut fields = line.split_ascii_whitespace();
    let first = fields.next()?;
    let (marker, hosts) = if first.starts_with('@') {
        (Some(first), fields.next()?)
    } else {
        (None, first)
    };
    let algorithm = fields.next()?;
    let data = fields.next()?;
    let key = PublicKey::from_openssh(&format!("{algorithm} {data}")).ok()?;
    Some((
        marker,
        hosts.parse().ok()?,
        HostKey::from_public_key(&key).ok()?,
    ))
}

pub(super) fn parse_endpoint(pattern: &str) -> Option<(String, u16)> {
    let (host, port) = if let Some(bracketed) = pattern.strip_prefix('[') {
        let (host, port) = bracketed.rsplit_once("]:")?;
        (host, port.parse::<u16>().ok()?)
    } else {
        (pattern, DEFAULT_PORT)
    };
    (port != 0 && valid_host(host)).then(|| (canonical_host(host), port))
}

pub(super) fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && (host.parse::<IpAddr>().is_ok()
            || host.chars().all(|character| {
                character.is_alphanumeric() || matches!(character, '.' | '-' | '_')
            }))
}

impl Store {
    pub async fn known_hosts(&self) -> Result<Vec<KnownHost>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT host, port, algorithm, fingerprint, public_key
             FROM known_hosts ORDER BY host COLLATE NOCASE, port",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn import_known_hosts(
        &self,
        entries: &[KnownHost],
    ) -> Result<ImportResult, StoreError> {
        let mut tx = self.begin_write().await?;
        let mut result = ImportResult::default();
        for entry in entries {
            let host = canonical_host(&entry.host);
            match pin_host_key(&mut tx, &host, entry.port, &entry.key).await? {
                (true, _) => result.added += 1,
                (false, HostTrust::Trusted) => result.existing += 1,
                (false, _) => result.conflicts += 1,
            }
        }
        tx.commit().await?;
        Ok(result)
    }

    pub async fn forget_known_host(&self, entry: &KnownHost) -> Result<bool, StoreError> {
        let changed = sqlx::query(
            "DELETE FROM known_hosts
             WHERE host = ? AND port = ? AND algorithm = ? AND public_key = ?",
        )
        .bind(canonical_host(&entry.host))
        .bind(entry.port)
        .bind(&entry.key.algorithm)
        .bind(&entry.key.public_key)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(changed != 0)
    }
}
