use crate::ssh::{DEFAULT_PORT, Target};

pub fn parse(input: &str) -> Option<Target> {
    let mut parts = input.split_whitespace();
    let first = parts.next()?;
    let (endpoint, port) = match (
        first,
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) {
        ("ssh", Some(endpoint), None, None, None) => (endpoint, DEFAULT_PORT),
        ("ssh", Some("-p"), Some(port), Some(endpoint), None)
        | ("ssh", Some(endpoint), Some("-p"), Some(port), None) => (endpoint, port.parse().ok()?),
        (endpoint, None, None, None, None) if endpoint.contains('@') => (endpoint, DEFAULT_PORT),
        _ => return None,
    };
    let (username, host) = match endpoint.split_once('@') {
        Some(("", _)) => return None,
        Some(parts) => parts,
        None => ("", endpoint),
    };
    let host = if let Some(address) = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        address.parse::<std::net::Ipv6Addr>().ok()?;
        address
    } else {
        host
    };
    if host.is_empty()
        || host.len() > 255
        || username.len() > 255
        || port == 0
        || host.starts_with('-')
        || host.contains(['@', '/', '[', ']'])
        || endpoint.chars().any(char::is_control)
    {
        return None;
    }
    Some(Target {
        host: host.to_owned(),
        username: username.to_owned(),
        port,
    })
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn recognizes_explicit_ssh_destinations_without_running_commands() {
        for (input, host, username, port) in [
            ("ssh [::1]", "::1", "", 22),
            ("ssh -p 2200 ops@host.test", "host.test", "ops", 2200),
            ("ssh ops@host.test -p 2200", "host.test", "ops", 2200),
            ("ops@host.test", "host.test", "ops", 22),
        ] {
            let target = parse(input).unwrap();
            assert_eq!(
                (target.host.as_str(), target.username.as_str(), target.port),
                (host, username, port)
            );
        }
        for input in [
            "host.test",
            "ssh -- host.test",
            "ssh host.test -p 0",
            "ssh ops@@host.test",
            "ssh host.test uptime",
        ] {
            assert!(parse(input).is_none(), "accepted {input}");
        }
    }
}
