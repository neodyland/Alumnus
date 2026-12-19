use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Mutex,
    time::{Duration, Instant},
};

use gpui::{
    Anchor, App, ClipboardItem, Div, Entity, FontWeight, Role, ScrollHandle, SharedString,
    Subscription, Task, Window, div, prelude::*, px,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Side,
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use tokio::runtime::Handle;
use tracing::Level;
use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};

use crate::{
    tr,
    ui::{self, DIVIDER, ERROR, MUTED, TEXT},
};

const LOG_FILENAME: &str = "alumnus.log";
const LOG_ROTATION_BYTES: u64 = 2 * 1024 * 1024;
const MAX_BYTES: u64 = 256 * 1024;
const MAX_LINES: usize = 250;
const UPDATE_INTERVAL: Duration = Duration::from_secs(2);
const LOG_LEVELS: [Level; 5] = [
    Level::ERROR,
    Level::WARN,
    Level::INFO,
    Level::DEBUG,
    Level::TRACE,
];

pub(super) fn initialize(data_dir: &Path) {
    let filter = Targets::new()
        .with_default(Level::WARN)
        .with_target("alumnus", Level::INFO)
        .with_target("alumnus_client_core", Level::INFO);
    let filter = if std::env::var("ALUMNUS_TRACE_TERMINAL_REPLIES").as_deref() == Ok("1") {
        filter.with_target("alumnus::terminal::replies", Level::DEBUG)
    } else {
        filter
    };
    let subscriber = tracing_subscriber::registry().with(filter);
    let logger = tracing_subscriber::fmt::layer().compact().with_ansi(false);
    let path = data_dir.join(LOG_FILENAME);
    match RotatingLog::open(path) {
        Ok(log) => subscriber.with(logger.with_writer(Mutex::new(log))).init(),
        Err(error) => {
            subscriber.with(logger.with_writer(io::stderr)).init();
            tracing::warn!(%error, "Could not open the application log");
        }
    }
}

struct RotatingLog {
    path: PathBuf,
    file: Option<File>,
    length: u64,
    next_rotation: Instant,
}

impl RotatingLog {
    fn open(path: PathBuf) -> io::Result<Self> {
        let file = open_log_file(&path)?;
        let length = file.metadata()?.len();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            match std::fs::set_permissions(
                path.with_extension("log.1"),
                std::fs::Permissions::from_mode(0o600),
            ) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        Ok(Self {
            path,
            file: Some(file),
            length,
            next_rotation: Instant::now(),
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }
        std::fs::rename(&self.path, self.path.with_extension("log.1"))
    }

    fn file(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            let file = open_log_file(&self.path)?;
            self.length = file.metadata()?.len();
            self.file = Some(file);
        }
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("Log file is unavailable"))
    }
}

impl Write for RotatingLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let bytes_to_write = if bytes.len() as u64 > LOG_ROTATION_BYTES {
            b"[Oversized log entry omitted]\n".as_slice()
        } else {
            bytes
        };
        if self.length + bytes_to_write.len() as u64 > LOG_ROTATION_BYTES
            && Instant::now() >= self.next_rotation
            && self.rotate().is_err()
        {
            // External readers may temporarily prevent renaming on Windows.
            self.next_rotation = Instant::now() + UPDATE_INTERVAL;
        }
        self.file()?.write_all(bytes_to_write)?;
        let written = bytes_to_write.len();
        self.length += written as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

fn open_log_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

pub(super) fn report_fatal(data_dir: Option<&Path>, message: &str) {
    use tracing_subscriber::fmt::{
        format::Writer,
        time::{FormatTime as _, SystemTime},
    };

    let mut timestamp = String::new();
    let _ = SystemTime.format_time(&mut Writer::new(&mut timestamp));
    let message = format!("{timestamp} ERROR {}", ui::visible_text(message, false));
    let _ = writeln!(std::io::stderr().lock(), "{message}");
    if let Some(path) = data_dir
        && open_log_file(&path.join(LOG_FILENAME))
            .and_then(|mut file| writeln!(file, "{message}"))
            .is_ok()
    {
        return;
    }
    if let Ok(mut file) = tempfile::Builder::new()
        .prefix("alumnus-startup-")
        .suffix(".log")
        .tempfile()
        && writeln!(file, "{message}").is_ok()
    {
        let _ = file.keep();
    }
}

pub(super) struct Logs {
    runtime: Handle,
    path: PathBuf,
    messages: Rc<NativeI18n>,
    search: Entity<InputState>,
    minimum_level: Option<Level>,
    scroll: ScrollHandle,
    _search_updates: Subscription,
    contents: Option<Result<SharedString, ()>>,
    watch: Option<Task<()>>,
    copied: Option<Task<()>>,
}

impl Logs {
    pub(super) fn new(
        data_dir: &Path,
        runtime: Handle,
        messages: Rc<NativeI18n>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(messages.format(&tr!("app_logs_search")))
        });
        let search_updates = cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.filters_changed(cx);
            }
        });
        Self {
            runtime,
            path: data_dir.join(LOG_FILENAME),
            messages,
            search,
            minimum_level: None,
            scroll: ScrollHandle::new(),
            _search_updates: search_updates,
            contents: None,
            watch: None,
            copied: None,
        }
    }

    pub(super) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !visible {
            self.watch = None;
            self.copied = None;
            return;
        }
        if self.watch.is_some() {
            return;
        }
        let runtime = self.runtime.clone();
        let path = self.path.clone();
        let clock = cx.background_executor().clone();
        self.watch = Some(cx.spawn(async move |this, cx| {
            loop {
                let path = path.clone();
                let contents = runtime
                    .spawn_blocking(move || read_tail(&path))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .map(SharedString::from)
                    .ok_or(());
                if this
                    .update(cx, |this, cx| {
                        if this.contents.as_ref() != Some(&contents) {
                            this.contents = Some(contents);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                clock.timer(UPDATE_INTERVAL).await;
            }
        }));
    }

    fn matching_lines<'a>(&'a self, cx: &App) -> impl DoubleEndedIterator<Item = &'a str> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let minimum_level = self.minimum_level;
        self.contents
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map_or("", |text| text.as_str())
            .lines()
            .filter(move |line| {
                minimum_level.is_none_or(|minimum| {
                    // Tracing orders ERROR first and TRACE last.
                    log_fields(line).is_some_and(|(_, actual, _)| actual <= minimum)
                }) && (query.is_empty() || line.to_lowercase().contains(&query))
            })
    }

    fn filters_changed(&mut self, cx: &mut Context<Self>) {
        self.scroll.set_offset(gpui::Point::default());
        self.copied = None;
        cx.notify();
    }

    fn level_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let selected = self.minimum_level;
        let all = self.messages.format(&tr!("app_logs_all_levels"));
        let label = selected.map_or(all.as_str(), |level| level.as_str());
        let logs = cx.entity().downgrade();
        ui::library_toolbar_button("application-log-level")
            .label(label.to_owned())
            .child(ui::icon(IconName::ChevronDown, 12.))
            .accessibility_label(
                self.messages
                    .format(&tr!("app_logs_level_selection", level = label)),
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                std::iter::once((None, all.as_str()))
                    .chain(
                        LOG_LEVELS
                            .into_iter()
                            .map(|level| (Some(level), level.as_str())),
                    )
                    .fold(
                        menu.min_w(px(136.)).check_side(Side::Right),
                        |menu, (level, label)| {
                            let logs = logs.clone();
                            menu.item(
                                PopupMenuItem::new(label.to_owned())
                                    .checked(selected == level)
                                    .on_click(move |_, _, cx| {
                                        let _ = logs.update(cx, |logs, cx| {
                                            logs.minimum_level = level;
                                            logs.filters_changed(cx);
                                        });
                                    }),
                            )
                        },
                    )
            })
    }
}

impl Render for Logs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.messages.format(&tr!("app_logs"));
        let copy = self.messages.format(&tr!("copy_connection_logs"));
        let lines = self.matching_lines(cx).rev().collect::<Vec<_>>();
        let copied = self.copied.is_some();
        let notice = match self.contents.as_ref() {
            None => None,
            Some(Err(())) => Some((self.messages.format(&tr!("app_logs_read_failed")), ERROR)),
            Some(Ok(text)) if text.is_empty() => {
                Some((self.messages.format(&tr!("app_logs_empty")), MUTED))
            }
            Some(Ok(_)) if lines.is_empty() => {
                Some((self.messages.format(&tr!("app_logs_no_matches")), MUTED))
            }
            Some(Ok(_)) => None,
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                ui::library_toolbar()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .id("application-logs-heading")
                            .role(Role::Heading)
                            .aria_label(title.clone())
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        Input::new(&self.search)
                            .aria_label(self.messages.format(&tr!("app_logs_search")))
                            .prefix(ui::icon(IconName::Search, 14.))
                            .cleanable(true)
                            .h(px(crate::ui::BUTTON_HEIGHT))
                            .flex_1()
                            .min_w_0()
                            .max_w(px(360.)),
                    )
                    .child(self.level_menu(cx))
                    .child(
                        ui::library_toolbar_button("copy-application-logs")
                            .icon(ui::icon(
                                if copied {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                },
                                15.,
                            ))
                            .label(copy)
                            .when(copied, |button| {
                                button.accessibility_label(self.messages.format(&tr!("copied")))
                            })
                            .disabled(lines.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let text = this.matching_lines(cx).collect::<Vec<_>>().join("\n");
                                if !text.is_empty() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    this.copied =
                                        Some(ui::copy_feedback(cx, |this| this.copied = None));
                                }
                            })),
                    ),
            )
            .child(
                crate::ui::vertical_scroll(div().id("application-log-lines"), &self.scroll)
                    .flex_1()
                    .min_h_0()
                    .px_4()
                    .py_3()
                    .when(self.contents.is_none(), |panel| {
                        panel.child(ui::loading(
                            self.messages.format(&tr!("app_logs_loading")),
                            cx,
                        ))
                    })
                    .children(notice.map(|(message, color)| {
                        div()
                            .id("application-log-notice")
                            .role(Role::Label)
                            .aria_value(message.clone())
                            .text_color(color.rgb())
                            .child(message)
                    }))
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(px(crate::ui::TEXT_SM))
                            .children(lines.into_iter().enumerate().map(|(index, line)| {
                                div()
                                    .id(("application-log-line", index))
                                    .role(Role::Label)
                                    .aria_value(line.to_owned())
                                    .py_1()
                                    .border_b_1()
                                    .border_color(DIVIDER.rgb())
                                    .child(log_line(line))
                            })),
                    ),
            )
    }
}

fn log_fields(line: &str) -> Option<(&str, Level, &str)> {
    let (time, rest) = line.split_once(' ')?;
    let (level, message) = rest.trim_start().split_once(' ')?;
    Some((time, level.parse().ok()?, message))
}

fn log_line(line: &str) -> Div {
    let Some((time, level, message)) = log_fields(line) else {
        return div().whitespace_normal().child(line.to_owned());
    };
    let color = match level {
        Level::ERROR => ERROR,
        Level::WARN => ui::WARNING,
        Level::INFO => ui::INFO,
        _ => MUTED,
    };
    div()
        .flex()
        .gap_3()
        .child(
            div()
                .w(px(184.))
                .flex_shrink_0()
                .truncate()
                .text_color(MUTED.rgb())
                .child(time.to_owned()),
        )
        .child(
            div()
                .w(px(38.))
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color.rgb())
                .child(level.as_str()),
        )
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_color(TEXT.rgb())
                .child(message.to_owned()),
        )
}

fn read_tail(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let start = length.saturating_sub(MAX_BYTES);
    let read_start = start.saturating_sub(1);
    file.seek(SeekFrom::Start(read_start))?;
    let mut bytes = Vec::new();
    file.take(length - read_start).read_to_end(&mut bytes)?;
    let first_line = if start > 0 {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1)
    } else {
        0
    };
    let text = String::from_utf8_lossy(&bytes[first_line..]);
    let recent_length: usize = text
        .split_inclusive('\n')
        .rev()
        .take(MAX_LINES)
        .map(str::len)
        .sum();
    Ok(text[text.len() - recent_length..].to_owned())
}
