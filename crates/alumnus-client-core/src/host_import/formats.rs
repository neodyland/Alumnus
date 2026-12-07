use super::{Error, Host, MAX_GROUP_DEPTH, Preview, is_ssh, port};
use crate::ssh::DEFAULT_PORT;

pub(super) fn csv(text: &str, preview: &mut Preview) -> Result<(), Error> {
    let first_line = text.lines().next().unwrap_or_default();
    let delimiter = b",;\t"
        .iter()
        .copied()
        .max_by_key(|delimiter| first_line.bytes().filter(|byte| byte == delimiter).count())
        .filter(|delimiter| first_line.as_bytes().contains(delimiter))
        .unwrap_or(b',');
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let headers: Vec<_> = reader
        .headers()
        .map_err(|_| Error::Format)?
        .iter()
        .map(|name| name.to_ascii_lowercase().replace([' ', '-', '_', '/'], ""))
        .collect();
    let column = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| headers.iter().position(|header| header == name))
    };
    let address = column(&[
        "host",
        "hostname",
        "address",
        "ipaddress",
        "hostnameip",
        "hostnameoripaddress",
        "ip",
    ])
    .ok_or(Error::Format)?;
    let name = column(&["label", "name", "displayname"]);
    let username = column(&["sshusername", "username", "sshuser", "user", "login"]);
    let port_column = column(&["sshport", "port"]);
    let protocol = column(&["protocol", "protocolname", "type"]);
    let ssh_enabled = column(&["ssh"]);
    let group = column(&["group", "groups", "folder"]);
    let subgroup = column(&["subgroup", "subfolder"]);
    let tags = column(&["tags"]);
    for row in reader.records() {
        let Ok(row) = row else {
            preview.skipped += 1;
            continue;
        };
        let value =
            |column: Option<usize>| column.and_then(|index| row.get(index)).unwrap_or_default();
        if !is_ssh(value(protocol))
            || matches!(
                value(ssh_enabled).to_ascii_lowercase().as_str(),
                "false" | "no" | "0"
            )
        {
            preview.skipped += 1;
            continue;
        }
        let group: Vec<_> = [value(group), value(subgroup)]
            .into_iter()
            .flat_map(groups)
            .collect();
        preview.host(
            Host {
                name: value(name),
                address: value(Some(address)),
                username: value(username),
                port: port(value(port_column)),
                tags: value(tags)
                    .split([',', ';'])
                    .map(|tag| tag.trim().to_owned())
                    .collect(),
            },
            &group,
        )?;
    }
    Ok(())
}

pub(super) fn moba(text: &str, preview: &mut Preview) -> Result<(), Error> {
    let mut recognized = false;
    let mut in_bookmarks = false;
    let mut found_section = false;
    let mut folder = "";
    for line in text.lines().map(str::trim) {
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            found_section = true;
            in_bookmarks = section.eq_ignore_ascii_case("Bookmarks")
                || section.to_ascii_lowercase().starts_with("bookmarks_");
            recognized |= in_bookmarks;
            folder = "";
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if in_bookmarks && name.eq_ignore_ascii_case("SubRep") {
            folder = value;
            preview.group(&groups(folder))?;
        } else if (in_bookmarks || !found_section)
            && let Some(session) = value.split('#').nth(2)
        {
            recognized = true;
            let mut fields = session.split('%');
            if fields.next() != Some("0") {
                preview.skipped += 1;
                continue;
            }
            let address = fields.next().unwrap_or_default();
            let port = port(fields.next().unwrap_or_default());
            let username = fields
                .next()
                .filter(|value| *value != "<default>")
                .unwrap_or_default();
            preview.host(
                Host {
                    name,
                    address,
                    port,
                    username,
                    ..Default::default()
                },
                &groups(folder),
            )?;
        }
    }
    if !recognized {
        return Err(Error::Format);
    }
    Ok(())
}

fn groups(path: &str) -> Vec<&str> {
    path.split(['/', '\\']).collect()
}

pub(super) fn putty(text: &str, preview: &mut Preview) -> Result<(), Error> {
    let mut recognized = false;
    let mut section = None;
    let mut fields = RegistrySession::default();
    for line in text.lines().map(str::trim) {
        if let Some(key) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            if let Some(name) = section.take() {
                fields.add(name, preview)?;
            }
            fields = RegistrySession::default();
            section = key
                .rsplit_once("\\SimonTatham\\PuTTY\\Sessions\\")
                .map(|(_, name)| name);
            recognized |= section.is_some();
        } else if section.is_some()
            && let Some((key, value)) = line.split_once('=')
        {
            fields.set(key.trim_matches('"'), value.trim());
        }
    }
    if let Some(name) = section {
        fields.add(name, preview)?;
    }
    if !recognized {
        return Err(Error::Format);
    }
    Ok(())
}

#[derive(Default)]
struct RegistrySession {
    address: String,
    username: String,
    protocol: String,
    port: Option<Option<u16>>,
}

impl RegistrySession {
    fn set(&mut self, key: &str, value: &str) {
        match key {
            "HostName" => self.address = registry_string(value),
            "UserName" => self.username = registry_string(value),
            "Protocol" => self.protocol = registry_string(value),
            "PortNumber" => self.port = Some(value.strip_prefix("dword:").and_then(hex_port)),
            _ => {}
        }
    }

    fn add(self, name: &str, preview: &mut Preview) -> Result<(), Error> {
        let name = unescape_putty_name(name);
        if !is_ssh(&self.protocol) || (name == "Default Settings" && self.address.is_empty()) {
            preview.skipped += 1;
            return Ok(());
        }
        preview.host(
            Host {
                name: &name,
                address: &self.address,
                username: &self.username,
                port: self.port.unwrap_or(Some(DEFAULT_PORT)),
                ..Default::default()
            },
            &[],
        )?;
        Ok(())
    }
}

fn registry_string(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
        .replace(r"\\", "\\")
        .replace(r#"\""#, "\"")
}

fn unescape_putty_name(name: &str) -> String {
    let mut bytes = Vec::new();
    let mut remaining = name.as_bytes();
    while let [byte, tail @ ..] = remaining {
        if let [b'%', high, low, rest @ ..] = remaining
            && let (Some(high), Some(low)) =
                ((*high as char).to_digit(16), (*low as char).to_digit(16))
        {
            bytes.push((high * 16 + low) as u8);
            remaining = rest;
        } else {
            bytes.push(*byte);
            remaining = tail;
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|error| {
        encoding_rs::WINDOWS_1252
            .decode(error.as_bytes())
            .0
            .into_owned()
    })
}

fn hex_port(value: &str) -> Option<u16> {
    u16::from_str_radix(value.trim().trim_start_matches("0x"), 16)
        .ok()
        .filter(|&value| value != 0)
}

pub(super) fn secure_crt(text: &str, preview: &mut Preview) -> Result<(), Error> {
    let config = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: 250_000,
            ..Default::default()
        },
    )
    .map_err(|_| Error::Format)?;
    let sessions = config
        .descendants()
        .find(|node| {
            node.has_tag_name("key")
                && node
                    .attribute("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case("Sessions"))
        })
        .ok_or(Error::Format)?;
    for entry in sessions
        .descendants()
        .filter(|node| *node != sessions && node.has_tag_name("key"))
    {
        let Some(name) = entry.attribute("name") else {
            continue;
        };
        let field = |key: &str| {
            entry.children().find(|child| {
                child
                    .attribute("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case(key))
            })
        };
        let value = |key| {
            field(key)
                .and_then(|node| node.attribute("value").or_else(|| node.text()))
                .unwrap_or_default()
                .trim()
        };
        let mut group: Vec<_> = entry
            .ancestors()
            .skip(1)
            .take_while(|node| *node != sessions)
            .filter_map(|node| node.attribute("name"))
            .take(MAX_GROUP_DEPTH + 1)
            .collect();
        group.reverse();
        if field("Hostname").is_none() {
            if entry.children().any(|child| child.has_tag_name("key"))
                || !entry.children().any(|child| child.is_element())
            {
                group.push(name);
                preview.group(&group)?;
            }
            continue;
        }
        let protocol = value("Protocol Name");
        if !is_ssh(protocol) {
            preview.skipped += 1;
            continue;
        }
        let port_value = if protocol.eq_ignore_ascii_case("ssh1") {
            value("[SSH1] Port")
        } else {
            value("[SSH2] Port")
        };
        let port = if port_value.is_empty() {
            port(value("Port"))
        } else if port_value.starts_with("0x") || port_value.len() == 8 {
            hex_port(port_value)
        } else {
            port(port_value)
        };
        preview.host(
            Host {
                name,
                address: value("Hostname"),
                username: value("Username"),
                port,
                ..Default::default()
            },
            &group,
        )?;
    }
    Ok(())
}
