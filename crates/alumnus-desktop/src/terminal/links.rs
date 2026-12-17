use std::sync::LazyLock;

use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::cell::Flags,
};
use regex::Regex;
use url::Url;

const MAX_URL_BYTES: usize = 4096;

static WEB_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bhttps?://[^\s<>"\x60\\「」『』。、]+"#).expect("valid web URL pattern")
});

fn web_link(uri: &str) -> Option<Url> {
    if uri.len() > MAX_URL_BYTES || uri.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(uri).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub(super) fn at<T>(term: &Term<T>, mut point: Point) -> Option<Url> {
    let grid = term.grid();
    if grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) {
        point.column.0 = point.column.0.checked_sub(1)?;
    }
    let cell = &grid[point];
    if cell
        .flags
        .intersects(Flags::HIDDEN | Flags::LEADING_WIDE_CHAR_SPACER)
    {
        return None;
    }
    // An explicit link owns its label even when its destination is blocked.
    if let Some(link) = cell.hyperlink() {
        return web_link(link.uri());
    }
    if cell.c.is_whitespace() {
        return None;
    }

    // Bound work even when a process prints a single line filling the scrollback.
    let wraps = |line| {
        grid[Line(line)][term.last_column()]
            .flags
            .contains(Flags::WRAPLINE)
    };
    let radius = (MAX_URL_BYTES / term.columns() + 1) as i32;
    let mut start = point.line.0;
    while start > term.topmost_line().0.max(point.line.0 - radius) && wraps(start - 1) {
        start -= 1;
    }
    let mut text = String::new();
    let mut clicked = 0;
    for line in start..=term.bottommost_line().0.min(point.line.0 + radius) {
        for col in 0..term.columns() {
            let current = Point::new(Line(line), Column(col));
            let cell = &grid[current];
            if current == point {
                clicked = text.len();
            }
            if cell.hyperlink().is_some() {
                text.push(' ');
            } else {
                super::emulator::append_cell_text(&mut text, cell);
            }
        }
        if !wraps(line) {
            break;
        }
    }
    let hit = WEB_URL
        .find_iter(&text)
        .find(|hit| hit.range().contains(&clicked))?;
    let uri = trim_punctuation(hit.as_str());
    if clicked >= hit.start() + uri.len() {
        return None;
    }
    web_link(uri)
}

fn trim_punctuation(uri: &str) -> &str {
    // Keep balanced parentheses in paths and brackets around IPv6 hosts.
    let mut round = 0;
    let mut square = 0;
    for (offset, ch) in uri.char_indices() {
        match ch {
            '(' => round += 1,
            '[' => square += 1,
            ')' if round == 0 => return &uri[..offset],
            ']' if square == 0 => return &uri[..offset],
            ')' => round -= 1,
            ']' => square -= 1,
            _ => {}
        }
    }
    uri.trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '}'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::emulator::screen;

    #[test]
    fn github_run_url_can_be_clicked_across_wraps_and_scrollback() {
        let uri = "https://github.com/neodyland/Alumnus/actions/runs/50099709969";
        let term = screen(&format!("{uri}\r\nTo see the run"), 16, 2);
        for index in 0..uri.len() {
            let point = Point::new(Line(index as i32 / 16 - 3), Column(index % 16));
            assert_eq!(at(&term, point).unwrap().as_str(), uri);
        }
        assert!(at(&term, Point::new(Line(1), Column(0))).is_none());
    }

    #[test]
    fn only_the_clicked_url_is_used_and_wrapping_punctuation_is_excluded() {
        let first = "https://example.org/a(b)?q=2#foo";
        let second = "http://[::1]:8080/test";
        let term = screen(&format!("結果 ({first}), <{second}>."), 100, 2);
        let click = |col| at(&term, Point::new(Line(0), Column(col)));
        assert!(click(5).is_none());
        assert_eq!(click(6).unwrap().as_str(), first);
        assert!(click(6 + first.len()).is_none());
        assert_eq!(click(10 + first.len()).unwrap().as_str(), second);
        assert!(click(10 + first.len() + second.len()).is_none());
    }

    #[test]
    fn wide_glyphs_and_hidden_cells_are_hit_tested_as_displayed() {
        let term = screen("https://example.org/猫 \x1b[8mhttps://hidden.test", 80, 2);
        let click = |col| at(&term, Point::new(Line(0), Column(col)));
        assert_eq!(click(20).unwrap().as_str(), "https://example.org/%E7%8C%AB");
        assert_eq!(click(21), click(20));
        assert!(click(23).is_none());
    }

    #[test]
    fn osc8_links_take_precedence_and_end_at_the_terminator() {
        let term = screen(
            "\x1b]8;id=a;https://example.org/#ok\x1b\\https://label.test\x1b]8;;\x1b\\Y\r\n\
             \x1b]8;;file:///test\x1b\\https://label.test\x1b]8;;\x1b\\",
            80,
            2,
        );
        assert_eq!(
            at(&term, Point::new(Line(0), Column(0))).unwrap().as_str(),
            "https://example.org/#ok"
        );
        assert!(at(&term, Point::new(Line(0), Column(18))).is_none());
        assert!(at(&term, Point::new(Line(1), Column(0))).is_none());
    }

    #[test]
    fn only_web_destinations_without_credentials_can_open() {
        for uri in [
            "file:///test",
            "javascript:void(0)",
            "https://user@example.org",
            "https://user:pass@example.org",
        ] {
            assert!(web_link(uri).is_none());
            assert!(at(&screen(uri, 80, 2), Point::new(Line(0), Column(0))).is_none());
        }
        assert!(web_link("https://example.org/\n").is_none());
        let long = format!("https://example.org/{}", "x".repeat(MAX_URL_BYTES));
        assert!(at(&screen(&long, 80, 60), Point::new(Line(0), Column(0))).is_none());
    }
}
