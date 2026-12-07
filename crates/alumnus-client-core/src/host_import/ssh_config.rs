use std::collections::HashSet;

use super::{Error, Host, MAX_DOCUMENTS, Preview, port};

#[derive(Default)]
struct Section {
    patterns: Vec<String>,
    address: Option<String>,
    username: Option<String>,
    port: Option<String>,
}

pub(super) fn parse(text: &str, preview: &mut Preview) -> Result<(), Error> {
    let mut sections = vec![Section::default()];
    let mut recognized = false;
    let mut in_match = false;
    let mut pattern_count = 0;
    for line in text.lines() {
        let (key, remainder) = directive(line);
        if key.eq_ignore_ascii_case("match") {
            recognized = true;
            in_match = true;
            continue;
        }
        if key.eq_ignore_ascii_case("include") {
            recognized = true;
            continue;
        }
        if key.eq_ignore_ascii_case("host") {
            recognized = true;
            in_match = false;
            let patterns = arguments(remainder).ok_or(Error::Format)?;
            if patterns.is_empty() || patterns.iter().any(|pattern| pattern.len() > 256) {
                return Err(Error::Format);
            }
            pattern_count += patterns.len();
            if pattern_count > MAX_DOCUMENTS * 4 {
                return Err(Error::TooManyRecords);
            }
            sections.push(Section {
                patterns,
                ..Default::default()
            });
            continue;
        }
        if in_match {
            continue;
        }
        let section = sections.last_mut().expect("global SSH config section");
        let target = match key.to_ascii_lowercase().as_str() {
            "hostname" => &mut section.address,
            "user" => &mut section.username,
            "port" => &mut section.port,
            _ => continue,
        };
        recognized = true;
        if target.is_none() {
            *target = arguments(remainder)
                .ok_or(Error::Format)?
                .into_iter()
                .next();
        }
    }
    if !recognized {
        return Err(Error::Format);
    }
    let mut imported = HashSet::new();
    for alias in sections.iter().flat_map(|section| &section.patterns) {
        if alias.starts_with('!')
            || alias.contains(['*', '?'])
            || !imported.insert(alias.to_ascii_lowercase())
        {
            continue;
        }
        let mut address = None;
        let mut username = None;
        let mut port_value = None;
        for section in &sections {
            if section.patterns.is_empty()
                || (section
                    .patterns
                    .iter()
                    .any(|pattern| !pattern.starts_with('!') && glob(pattern, alias))
                    && !section.patterns.iter().any(|pattern| {
                        pattern
                            .strip_prefix('!')
                            .is_some_and(|pattern| glob(pattern, alias))
                    }))
            {
                address = address.or(section.address.as_deref());
                username = username.or(section.username.as_deref());
                port_value = port_value.or(section.port.as_deref());
                if address.is_some() && username.is_some() && port_value.is_some() {
                    break;
                }
            }
        }
        preview.host(
            Host {
                name: alias,
                address: address
                    .filter(|host| *host != "%h" && *host != "%n")
                    .unwrap_or(alias),
                username: username.unwrap_or_default(),
                port: port(port_value.unwrap_or_default()),
                ..Default::default()
            },
            &[],
        )?;
    }
    Ok(())
}

fn directive(line: &str) -> (&str, &str) {
    let line = line.trim_start();
    if line.is_empty() || line.starts_with('#') {
        return ("", "");
    }
    let end = line
        .find(|char: char| char.is_ascii_whitespace() || char == '=')
        .unwrap_or(line.len());
    (
        &line[..end],
        line[end..]
            .trim_start()
            .trim_start_matches('=')
            .trim_start(),
    )
}

fn arguments(line: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut token = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(char) = chars.next() {
        match (char, quote) {
            ('\\', _) => token.push(chars.next()?),
            ('\'' | '"', None) => quote = Some(char),
            (_, Some(open)) if char == open => quote = None,
            ('#', None) if token.is_empty() => break,
            (_, None) if char.is_ascii_whitespace() => {
                if !token.is_empty() {
                    tokens.push(std::mem::take(&mut token));
                }
            }
            _ => token.push(char),
        }
    }
    if !token.is_empty() {
        tokens.push(token);
    }
    quote.is_none().then_some(tokens)
}

fn glob(pattern: &str, value: &str) -> bool {
    let (mut pattern_index, mut value_index) = (0, 0);
    let mut star = None;
    let pattern = pattern.as_bytes();
    let value = value.as_bytes();
    while let Some(byte) = value.get(value_index) {
        match pattern.get(pattern_index) {
            Some(b'*') => {
                pattern_index += 1;
                star = Some((pattern_index, value_index));
            }
            Some(expected) if *expected == b'?' || expected.eq_ignore_ascii_case(byte) => {
                pattern_index += 1;
                value_index += 1;
            }
            _ => match &mut star {
                Some((retry_pattern, retry_value)) => {
                    *retry_value += 1;
                    pattern_index = *retry_pattern;
                    value_index = *retry_value;
                }
                None => return false,
            },
        }
    }
    pattern[pattern_index..].iter().all(|byte| *byte == b'*')
}
