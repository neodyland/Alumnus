use std::{ops::Range, sync::Arc};

use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line, Point},
    term::cell::{Flags, LineLength},
};
use regex::RegexBuilder;

#[derive(Clone, Copy, Default)]
pub(super) struct Options {
    pub case_sensitive: bool,
    pub regex: bool,
}

pub(super) struct Snapshot {
    text: String,
    rows: Arc<[Range<usize>]>,
    top: i32,
}

#[derive(Default)]
pub(in crate::terminal) struct Matches {
    rows: Arc<[Range<usize>]>,
    top: i32,
    hits: Vec<Range<usize>>,
    pub(super) current: usize,
}

impl Snapshot {
    pub(super) fn capture<T>(term: &Term<T>) -> Self {
        let top = term.topmost_line().0;
        let mut rows = Vec::with_capacity(term.total_lines());
        let mut text = String::new();
        for line in top..=term.bottommost_line().0 {
            let row = &term.grid()[Line(line)];
            let start = text.len();
            for idx in 0..row.line_length().0 {
                let cell = &row[Column(idx)];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                if cell.flags.contains(Flags::HIDDEN) || cell.c == ' ' {
                    text.push(' ');
                } else {
                    text.push(cell.c);
                    text.extend(cell.zerowidth().into_iter().flatten());
                }
            }
            rows.push(start..text.len());
            if !row[term.last_column()].flags.contains(Flags::WRAPLINE) {
                text.push('\n');
            }
        }
        Self {
            text,
            rows: rows.into(),
            top,
        }
    }

    pub(super) fn find(&self, query: &str, options: Options) -> Result<Matches, regex::Error> {
        let pattern = if options.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!options.case_sensitive)
            .build()?;
        let mut hits = Vec::new();
        let mut offset = 0;
        for line in self.text.split('\n') {
            hits.extend(
                regex
                    .find_iter(line)
                    .filter(|hit| !hit.is_empty())
                    .map(|hit| offset + hit.start()..offset + hit.end()),
            );
            offset += line.len() + 1;
        }
        Ok(Matches {
            rows: self.rows.clone(),
            top: self.top,
            hits,
            current: 0,
        })
    }
}

impl Matches {
    pub(super) fn len(&self) -> usize {
        self.hits.len()
    }

    pub(super) fn position(&self) -> Option<usize> {
        self.hits.get(self.current).map(|hit| hit.start)
    }

    pub(super) fn current_line(&self) -> Option<i32> {
        let start = self.position()?;
        let row = self.rows.partition_point(|row| row.end <= start);
        Some(self.top + row as i32)
    }

    pub(super) fn overlaps_bar(&self, first: i32, height: i32, left: usize) -> bool {
        let Some(hit) = self.hits.get(self.current) else {
            return false;
        };
        (first..first + height).any(|line| {
            self.rows
                .get((line - self.top) as usize)
                .is_some_and(|row| {
                    // A UTF-8 byte count is a conservative upper bound on display columns.
                    hit.start < row.end && hit.end.min(row.end) > row.start + left
                })
        })
    }

    pub(super) fn select(&mut self, previous: Option<usize>, bottom: i32) {
        let anchor = previous.unwrap_or_else(|| {
            self.rows
                .get((bottom - self.top) as usize)
                .map_or(usize::MAX, |row| row.end.saturating_sub(1))
        });
        let after = self.hits.partition_point(|hit| hit.start <= anchor);
        self.current = after
            .checked_sub(1)
            .unwrap_or_else(|| self.len().saturating_sub(1));
    }

    pub(super) fn step(&mut self, backwards: bool) {
        let count = self.len();
        if count > 0 {
            self.current = (self.current + if backwards { count - 1 } else { 1 }) % count;
        }
    }

    pub(in crate::terminal) fn highlights(&self) -> Option<Highlights<'_>> {
        (!self.hits.is_empty()).then_some(Highlights {
            matches: self,
            bytes: 0..0,
            index: 0,
        })
    }
}

// Keep only row boundaries for the entire scrollback. Resolve UTF-8 offsets to cells
// for the visible rows as they are painted, including wide and combining glyphs.
pub(in crate::terminal) struct Highlights<'a> {
    matches: &'a Matches,
    bytes: Range<usize>,
    index: usize,
}

impl Highlights<'_> {
    pub(in crate::terminal) fn cell(&mut self, point: Point, len: usize) -> Option<bool> {
        if point.column.0 == 0 {
            self.bytes = self
                .matches
                .rows
                .get((point.line.0 - self.matches.top) as usize)
                .cloned()
                .unwrap_or_default();
            self.index = self
                .matches
                .hits
                .partition_point(|hit| hit.end <= self.bytes.start);
        }
        if self.bytes.is_empty() || len == 0 {
            return None;
        }
        let start = self.bytes.start;
        self.bytes.start += len;
        while self
            .matches
            .hits
            .get(self.index)
            .is_some_and(|hit| hit.end <= start)
        {
            self.index += 1;
        }
        let hit = self.matches.hits.get(self.index)?;
        (hit.start < self.bytes.start).then_some(self.index == self.matches.current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::emulator::{GridSize, Replies};
    use alacritty_terminal::{term::Config, vte::ansi::Processor};

    fn screen(text: &str, columns: usize, rows: usize) -> Term<Replies> {
        let size = GridSize {
            columns,
            rows,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(Config::default(), &size, Replies::default());
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, text.as_bytes());
        term
    }

    #[test]
    fn navigation_wraps_and_follows_results_into_scrollback() {
        let term = screen("abc12xyz\r\nabc12\r\nxyz\r\nabc12xyz", 5, 2);
        let mut matches = Snapshot::capture(&term)
            .find("12xyz", Options::default())
            .unwrap();
        assert_eq!(matches.len(), 2);
        matches.select(None, 1);
        assert_eq!(matches.current_line(), Some(0));
        matches.step(false);
        assert_eq!(matches.current_line(), Some(-4));
        assert!(matches.overlaps_bar(-4, 2, 4));
        assert!(!matches.overlaps_bar(-4, 2, 5));
        assert!(!matches.overlaps_bar(0, 2, 0));
        let mut hits = matches.highlights().unwrap();
        for col in 0..5 {
            assert_eq!(
                hits.cell(Point::new(Line(-4), Column(col)), 1),
                (col >= 3).then_some(true)
            );
        }
        assert_eq!(hits.cell(Point::new(Line(-3), Column(0)), 1), Some(true));
        matches.step(true);
        assert_eq!(matches.current_line(), Some(0));
    }

    #[test]
    fn literal_case_regex_and_hidden_text_use_displayed_characters() {
        let term = screen("A.b a.b axb\r\n\x1b[8msecret\x1b[0m", 32, 2);
        let find = |query, case_sensitive, regex| {
            Snapshot::capture(&term)
                .find(
                    query,
                    Options {
                        case_sensitive,
                        regex,
                    },
                )
                .map(|hits| hits.len())
        };
        assert_eq!(find("a.b", false, false).unwrap(), 2);
        assert_eq!(find("a.b", true, false).unwrap(), 1);
        assert_eq!(find("a.b", true, true).unwrap(), 2);
        assert_eq!(find("^a.b", false, true).unwrap(), 1);
        assert_eq!(find("^", false, true).unwrap(), 0);
        assert!(find("[", false, true).is_err());
        assert_eq!(find("secret", false, false).unwrap(), 0);
    }

    #[test]
    fn wide_and_combining_characters_preserve_cell_alignment() {
        let term = screen("あe\u{301}日X", 20, 2);
        let matches = Snapshot::capture(&term)
            .find("e\u{301}日", Options::default())
            .unwrap();
        assert_eq!(matches.len(), 1);
        let mut highlights = matches.highlights().unwrap();
        let cells = [3, 0, 3, 3, 0, 1]
            .into_iter()
            .enumerate()
            .map(|(col, len)| highlights.cell(Point::new(Line(0), Column(col)), len))
            .collect::<Vec<_>>();
        assert_eq!(cells, [None, None, Some(true), Some(true), None, None]);
    }

    #[test]
    fn live_output_preserves_the_current_hit_and_alternate_screen_is_isolated() {
        let mut term = screen("match\r\nmatch", 20, 2);
        let find = |term: &Term<Replies>| {
            Snapshot::capture(term)
                .find("match", Options::default())
                .unwrap()
        };
        let mut hits = find(&term);
        hits.select(None, 1);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"\r\nmatch");
        let mut updated = find(&term);
        updated.select(hits.position(), 1);
        assert_eq!(updated.len(), 3);
        assert_eq!(updated.current_line(), Some(0));
        parser.advance(&mut term, b"\x1b[?1049hother");
        assert_eq!(find(&term).len(), 0);
        parser.advance(&mut term, b"\x1b[?1049l");
        assert_eq!(find(&term).len(), 3);
    }
}
