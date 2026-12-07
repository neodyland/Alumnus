use alacritty_terminal::{
    Term,
    index::{Column, Line, Point},
    term::{TermMode, cell::Flags},
};
use alumnus_client_core::store::Store;
use gpui::{App, Context, Entity, Global};
use tokio::{runtime::Handle, sync::mpsc};

pub(crate) struct HistoryAccess(pub Entity<ShellHistory>);
impl Global for HistoryAccess {}

#[derive(Default)]
pub(crate) struct ShellHistory {
    pub entries: Vec<String>,
    writer: Option<mpsc::Sender<String>>,
}

impl ShellHistory {
    pub fn load(
        &mut self,
        store: Store,
        entries: Vec<String>,
        runtime: &Handle,
        cx: &mut Context<Self>,
    ) {
        self.entries = entries;
        let (send, mut commands) = mpsc::channel::<String>(64);
        self.writer = Some(send);
        runtime.spawn(async move {
            while let Some(command) = commands.recv().await {
                if let Err(error) = store.record_shell_command(&command).await {
                    tracing::warn!(%error, "Could not write shell history");
                }
            }
        });
        cx.notify();
    }
}

pub(super) fn record(command: &str, cx: &mut App) {
    let command = command.trim();
    if command.is_empty()
        || command.len() > alumnus_sync_protocol::MAX_SNIPPET_BYTES
        || command
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return;
    }
    let Some(entity) = cx
        .try_global::<HistoryAccess>()
        .map(|history| history.0.clone())
    else {
        return;
    };
    entity.update(cx, |history, cx| {
        if history
            .entries
            .first()
            .is_some_and(|previous| previous == command)
        {
            return;
        }
        let command = command.to_owned();
        if let Some(writer) = &history.writer {
            let _ = writer.try_send(command.clone());
        }
        history.entries.insert(0, command);
        history.entries.truncate(500);
        cx.notify();
    });
}

pub(super) struct Prompt {
    row: Line,
    end: usize,
    prefix: String,
}

impl Prompt {
    pub(super) fn is_empty_at_cursor<T>(&self, term: &Term<T>) -> bool {
        use alacritty_terminal::grid::Dimensions as _;

        let cursor = term.grid().cursor.point;
        cursor.line == self.row
            && cursor.column.0 == self.end
            && cells(term, self.row, 0..self.end) == self.prefix
            && cells(term, self.row, self.end..term.grid().columns())
                .trim()
                .is_empty()
    }

    pub(super) fn at_cursor<T>(term: &Term<T>) -> Option<Self> {
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let cursor = term.grid().cursor.point;
        let prefix = cells(term, cursor.line, 0..cursor.column.0);
        // Only capture commands that are visibly echoed after a recognizable shell prompt.
        if !["$ ", "# ", "% ", "> ", "❯ "]
            .iter()
            .any(|suffix| prefix.ends_with(suffix))
        {
            return None;
        }
        Some(Self {
            row: cursor.line,
            end: cursor.column.0,
            prefix,
        })
    }

    pub(super) fn command<T>(&self, term: &Term<T>) -> Option<String> {
        let cursor = term.grid().cursor.point;
        if term.mode().contains(TermMode::ALT_SCREEN)
            || cursor.line != self.row
            || cursor.column.0 < self.end
            || cells(term, self.row, 0..self.end) != self.prefix
        {
            return None;
        }
        use alacritty_terminal::grid::Dimensions as _;
        let command = cells(term, self.row, self.end..term.grid().columns());
        (!command.trim().is_empty()).then(|| command.trim_end().to_owned())
    }
}

fn cells<T>(term: &Term<T>, row: Line, columns: std::ops::Range<usize>) -> String {
    columns
        .filter_map(|col| {
            let cell = &term.grid()[Point::new(row, Column(col))];
            (!cell.flags.contains(Flags::WIDE_CHAR_SPACER)).then_some(cell.c)
        })
        .collect()
}
