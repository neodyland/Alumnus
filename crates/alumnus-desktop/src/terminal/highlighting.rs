use std::{net::IpAddr, ops::Range, sync::LazyLock};

use alumnus_client_core::store::KeywordHighlighting;
use regex::Regex;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HighlightKind {
    Error,
    Warning,
    Ok,
    Info,
    Debug,
    Address,
}

impl HighlightKind {
    pub(crate) const ALL: [Self; 6] = [
        Self::Error,
        Self::Warning,
        Self::Ok,
        Self::Info,
        Self::Debug,
        Self::Address,
    ];

    pub(crate) fn color(self, mut settings: KeywordHighlighting) -> u32 {
        *self.color_field(&mut settings)
    }

    pub(crate) fn color_field(self, settings: &mut KeywordHighlighting) -> &mut u32 {
        match self {
            Self::Error => &mut settings.error,
            Self::Warning => &mut settings.warning,
            Self::Ok => &mut settings.ok,
            Self::Info => &mut settings.info,
            Self::Debug => &mut settings.debug,
            Self::Address => &mut settings.address,
        }
    }
}

static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?xi)
        (?P<address>
              (?:[0-9a-f]{0,4}:){2,}(?:[0-9a-f]+(?:\.[0-9]+){0,3})?
            | (?:[0-9a-f]{2}-){5}[0-9a-f]{2}
            | (?:[0-9a-f]{4}\.){2}[0-9a-f]{4}
            | (?:[0-9]{1,3}\.){3}[0-9]{1,3}
        )
        | \b(?:
              (?P<error> errors? | err | fatal | critical | crit | panic | fail(?:ed|ure)? )
            | (?P<warning> warn(?:ing)?s? | caution )
            | (?P<ok> ok | pass(?:ed)? | success(?:ful)? )
            | (?P<info> info | notice )
            | (?P<debug> debug | trace )
        )\b",
    )
    .expect("valid terminal highlight patterns")
});

pub(super) fn matches(text: &str) -> impl Iterator<Item = (Range<usize>, HighlightKind)> {
    PATTERN
        .captures_iter(text.trim_end_matches(' '))
        .filter_map(move |captures| {
            let matched = captures.get(0)?;
            if captures.name("address").is_some() {
                return address_range(text, matched.range())
                    .map(|range| (range, HighlightKind::Address));
            }
            let kind = if captures.name("error").is_some() {
                HighlightKind::Error
            } else if captures.name("warning").is_some() {
                HighlightKind::Warning
            } else if captures.name("ok").is_some() {
                HighlightKind::Ok
            } else if captures.name("info").is_some() {
                HighlightKind::Info
            } else {
                HighlightKind::Debug
            };
            Some((matched.range(), kind))
        })
}

fn address_range(text: &str, mut range: Range<usize>) -> Option<Range<usize>> {
    let word_character = |ch: char| ch.is_alphanumeric() || ch == '_';
    let before = text[..range.start].chars().next_back();
    let after = &text[range.end..];
    if after.chars().next().is_some_and(word_character)
        || after
            .strip_prefix('.')
            .is_some_and(|rest| rest.as_bytes().first().is_some_and(u8::is_ascii_digit))
    {
        return None;
    }
    if before.is_some_and(word_character) && text[range.clone()].starts_with(':') {
        // Logs often place a colon directly between a label and the address.
        range.start += 1;
    } else if before.is_some_and(|ch| word_character(ch) || ch == '.') {
        return None;
    }
    is_address(&text[range.clone()]).then_some(range)
}

fn is_address(candidate: &str) -> bool {
    if candidate.parse::<IpAddr>().is_ok() {
        return true;
    }
    [(':', 6, 2), ('-', 6, 2), ('.', 3, 4)]
        .into_iter()
        .any(|(separator, count, width)| {
            candidate.len() == count * (width + 1) - 1
                && candidate.split(separator).count() == count
                && candidate.split(separator).all(|part| {
                    part.len() == width && part.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_whole_keywords_case_insensitively() {
        let text = "接続 [eRrOr] WARNING: OK. INFO Debug TRACE [FAILURE] error_count debugged";
        let actual: Vec<_> = matches(text)
            .map(|(range, kind)| (&text[range], kind))
            .collect();
        assert_eq!(
            actual,
            [
                ("eRrOr", HighlightKind::Error),
                ("WARNING", HighlightKind::Warning),
                ("OK", HighlightKind::Ok),
                ("INFO", HighlightKind::Info),
                ("Debug", HighlightKind::Debug),
                ("TRACE", HighlightKind::Debug),
                ("FAILURE", HighlightKind::Error),
            ],
        );
    }

    #[test]
    fn distinguishes_addresses_from_timestamps_and_malformed_tokens() {
        let text = "ip:192.0.2.15:22 [fe80::1%eth0]:22 ::ffff:192.0.2.2 \
                    aa:bb:cc:dd:ee:ff AA-BB-CC-DD-EE-FF aabb.ccdd.eeff addr:::1 \
                    12:34:56 192.0.2.256 1.2.3.4.5 prefix192.0.2.1";
        let actual: Vec<_> = matches(text)
            .filter(|(_, kind)| *kind == HighlightKind::Address)
            .map(|(range, _)| &text[range])
            .collect();
        assert_eq!(
            actual,
            [
                "192.0.2.15",
                "fe80::1",
                "::ffff:192.0.2.2",
                "aa:bb:cc:dd:ee:ff",
                "AA-BB-CC-DD-EE-FF",
                "aabb.ccdd.eeff",
                "::1",
            ],
        );
    }
}
