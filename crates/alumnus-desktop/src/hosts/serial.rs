use std::{path::PathBuf, rc::Rc, time::Duration};

use alumnus_sync_protocol::TerminalEncoding;
use gpui::{
    Animation, AnimationExt as _, App, Div, Entity, FocusHandle, FontWeight, ScrollHandle,
    Subscription, WeakEntity, Window, div, prelude::*, px, relative,
};
use gpui_component::{
    Disableable as _,
    animation::ease_out_cubic,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use mf2::{Message, native::NativeI18n};
use serial2_tokio::{CharSize, Parity, SerialPort, StopBits};
use tokio::runtime::Handle;

use super::{Hosts, Uuid};
use crate::{
    sessions::SessionTabStatus,
    terminal::{
        encoding,
        serial::{self, Flow, Options},
    },
    tr,
    ui::{
        self, ACCENT, CANVAS, CONTROL, ERROR, MUTED, PanelMotion, STRONG_BORDER,
        search_select::{Confirm, SearchSelect, SearchSelectField, SearchSelectMenu, choice_row},
    },
};

pub(super) const SERIAL_ICON: IconName = IconName::EthernetPort;
const CONNECT_TRANSITION: Duration = Duration::from_millis(185);
const CHARSET_ROW_HEIGHT: f32 = 62.;
const ADVANCED_ROW_HEIGHT: f32 = 54.;
const ADVANCED_HEIGHT: f32 = CHARSET_ROW_HEIGHT + 4. * ADVANCED_ROW_HEIGHT + 8.;

const BAUD_RATES: &[u32] = &[
    110, 300, 600, 1200, 2400, 4800, 9600, 14400, 19200, 28800, 38400, 57600, 115200, 230400,
    460800, 921600, 1000000, 1500000, 2000000,
];

struct Picker<T> {
    id: &'static str,
    label: String,
    icon: IconName,
    state: Entity<SearchSelect>,
    choices: Vec<(T, String)>,
    selected: Option<T>,
}

impl<T: Clone + PartialEq + 'static> Picker<T> {
    fn new(
        id: &'static str,
        label: String,
        icon: IconName,
        choices: Vec<(T, String)>,
        selected: Option<T>,
        window: &mut Window,
        cx: &mut Context<SerialSetup>,
    ) -> Self {
        let state = cx.new(|cx| SearchSelect::new(String::new(), window, cx));
        let mut picker = Self {
            id,
            label,
            icon,
            state,
            choices,
            selected: None,
        };
        picker.set(selected, window, cx);
        picker
    }

    fn set(&mut self, value: Option<T>, window: &mut Window, cx: &mut App) {
        let label = self
            .choices
            .iter()
            .find(|(choice, _)| Some(choice) == value.as_ref())
            .map(|(_, label)| label.clone());
        self.selected = value.filter(|_| label.is_some());
        self.state.update(cx, |state, cx| {
            state.set_display(label.unwrap_or_default(), window, cx)
        });
    }

    fn matches(&self, cx: &App) -> Vec<&(T, String)> {
        let query = self.state.read(cx).query(cx).trim().to_lowercase();
        self.choices
            .iter()
            .filter(|(_, label)| label.to_lowercase().contains(&query))
            .collect()
    }

    fn highlighted(&self, matches: &[&(T, String)], cx: &App) -> usize {
        let current = matches
            .iter()
            .position(|(value, _)| Some(value) == self.selected.as_ref())
            .unwrap_or_default();
        self.state.read(cx).selected_index(current, matches.len())
    }
}

pub(super) struct SerialSetup {
    owner: WeakEntity<Hosts>,
    id: Uuid,
    messages: Rc<NativeI18n>,
    runtime: Handle,
    port: Picker<PathBuf>,
    baud: Picker<u32>,
    charset: Picker<TerminalEncoding>,
    focus: FocusHandle,
    options: Options,
    expanded: bool,
    advanced_motion: PanelMotion,
    scroll: ScrollHandle,
    scanning: bool,
    opening: bool,
    connected: bool,
    error: Option<String>,
    _picker_updates: [[Subscription; 2]; 3],
}

impl SerialSetup {
    pub(super) fn tab_status(&self) -> SessionTabStatus {
        if self.opening {
            SessionTabStatus::Connecting
        } else if self.error.is_some() {
            SessionTabStatus::Failed
        } else {
            SessionTabStatus::Idle
        }
    }

    pub(super) fn new(
        owner: WeakEntity<Hosts>,
        id: Uuid,
        messages: Rc<NativeI18n>,
        runtime: Handle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let options = Options::default();
        let port = Picker::new(
            "serial-port",
            messages.format(&tr!("serial_port")),
            SERIAL_ICON,
            Vec::new(),
            None,
            window,
            cx,
        );
        let baud = Picker::new(
            "serial-baud",
            messages.format(&tr!("serial_baud")),
            IconName::Gauge,
            BAUD_RATES
                .iter()
                .map(|&baud| (baud, baud.to_string()))
                .collect(),
            Some(options.baud_rate),
            window,
            cx,
        );
        let charset = Picker::new(
            "serial-charset",
            messages.format(&tr!("serial_charset")),
            IconName::CodeXml,
            encoding::ENCODINGS
                .into_iter()
                .map(|value| (value, encoding::label(value).to_owned()))
                .collect(),
            Some(TerminalEncoding::Utf8),
            window,
            cx,
        );
        let picker_updates = [
            Self::observe_picker(&port, |this| &mut this.port, window, cx),
            Self::observe_picker(&baud, |this| &mut this.baud, window, cx),
            Self::observe_picker(&charset, |this| &mut this.charset, window, cx),
        ];
        Self {
            owner,
            id,
            messages,
            runtime,
            port,
            baud,
            charset,
            focus: cx.focus_handle(),
            options,
            expanded: false,
            advanced_motion: PanelMotion::default(),
            scroll: ScrollHandle::new(),
            scanning: false,
            opening: false,
            connected: false,
            error: None,
            _picker_updates: picker_updates,
        }
    }

    fn observe_picker<T: Clone + PartialEq + 'static>(
        picker: &Picker<T>,
        field: fn(&mut Self) -> &mut Picker<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 2] {
        [
            cx.observe(&picker.state, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &picker.state,
                window,
                move |this, state, _: &Confirm, window, cx| {
                    if this.opening || !state.read(cx).is_open(window, cx) {
                        return;
                    }
                    let picker = field(this);
                    let matches = picker.matches(cx);
                    let highlighted = picker.highlighted(&matches, cx);
                    if let Some(value) = matches.get(highlighted).map(|(value, _)| value.clone()) {
                        this.pick(field, value, window, cx);
                    }
                },
            ),
        ]
    }

    fn pick<T: Clone + PartialEq + 'static>(
        &mut self,
        field: fn(&mut Self) -> &mut Picker<T>,
        value: T,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        field(self).set(Some(value), window, cx);
        self.error = None;
        cx.notify();
    }

    fn picker<T: Clone + PartialEq + 'static>(
        &self,
        picker: &Picker<T>,
        field: fn(&mut Self) -> &mut Picker<T>,
        enabled: bool,
        empty: String,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let menu = (enabled && picker.state.read(cx).is_open(window, cx)).then(|| {
            let matches = picker.matches(cx);
            let selected = picker.highlighted(&matches, cx);
            let rows = matches
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let value = value.clone();
                    choice_row(index, label.clone(), index == selected).on_click(cx.listener(
                        move |this, _, window, cx| this.pick(field, value.clone(), window, cx),
                    ))
                })
                .collect();
            SearchSelectMenu {
                rows,
                selected,
                empty,
            }
        });
        ui::labeled_field(
            picker.label.clone(),
            SearchSelectField {
                id: picker.id,
                label: picker.label.clone(),
                prefix: ui::icon(picker.icon, 14.)
                    .text_color(MUTED.rgb())
                    .into_any_element(),
                chevron: true,
                enabled,
                clear: None,
                menu,
            }
            .render(&picker.state, &self.focus, cx),
        )
    }

    pub(super) fn refresh_ports(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.opening || self.scanning {
            return;
        }
        self.scanning = true;
        self.error = None;
        let task = self.runtime.spawn_blocking(SerialPort::available_ports);
        cx.spawn_in(window, async move |this, cx| {
            let result = task
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.scanning = false;
                match result {
                    Ok(mut paths) => {
                        paths.sort_unstable();
                        paths.dedup();
                        this.port.choices = paths
                            .into_iter()
                            .map(|path| {
                                let label = path.to_string_lossy().into_owned();
                                (path, label)
                            })
                            .collect::<Vec<_>>();
                        this.port.set(this.port.selected.clone(), window, cx);
                    }
                    Err(reason) => {
                        this.error =
                            Some(this.text(tr!("serial_ports_error", reason = reason.as_str())))
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn connect(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.opening || self.scanning {
            return;
        }
        let Some((port, baud)) = self.port.selected.clone().zip(self.baud.selected) else {
            return;
        };
        self.opening = true;
        self.error = None;
        cx.notify();
        let label = port.to_string_lossy().into_owned();
        let label_for_failure = self.text(tr!("session_log_failed"));
        let mut recording = crate::session_logs::Recording::start("Serial", label.clone(), cx);
        let charset = self.charset.selected.unwrap_or_default();
        let options = Options {
            baud_rate: baud,
            ..self.options
        };
        let task = self
            .runtime
            .spawn_blocking(move || serial::open(&port, options));
        cx.spawn_in(window, async move |this, cx| {
            let result = task
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let port = match result {
                Ok(port) => port,
                Err(reason) => {
                    recording.finish(Some(label_for_failure));
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.opening = false;
                        this.error = Some(this.text(tr!(
                            "serial_open_error",
                            port = label.as_str(),
                            reason = reason.as_str()
                        )));
                        cx.notify();
                    });
                    return;
                }
            };
            if matches!(
                this.update_in(cx, |this, _, cx| {
                    this.connected = true;
                    cx.notify();
                    !cx.reduce_motion()
                }),
                Ok(true)
            ) {
                cx.background_executor().timer(CONNECT_TRANSITION).await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let _ = this.owner.update(cx, |owner, cx| {
                    let source = crate::terminal::local::Source::Serial(port, charset, recording);
                    owner.finish_serial_open(this.id, &label, source, window, cx);
                });
            });
        })
        .detach();
    }

    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn progress(&self, cx: &gpui::App) -> Div {
        let bar = div()
            .absolute()
            .left(px(12.))
            .right(px(12.))
            .h(px(4.))
            .rounded_full()
            .overflow_hidden()
            .bg(STRONG_BORDER.rgb());
        let bar = if self.connected && !cx.reduce_motion() {
            bar.child(div().h_full().bg(ACCENT.rgb()).with_animation(
                "serial-ready",
                Animation::new(CONNECT_TRANSITION).with_easing(ease_out_cubic),
                |line, progress| line.w(relative(progress)),
            ))
        } else if self.connected {
            bar.child(div().size_full().bg(ACCENT.rgb()))
        } else {
            bar
        };
        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .h(px(28.))
            .px_2()
            .child(bar)
            .child(progress_node(IconName::Settings, true))
            .child(progress_node(IconName::SquareTerminal, self.connected))
    }

    fn advanced(&mut self, window: &Window, cx: &Context<Self>) -> Div {
        let label = self.text(tr!("serial_advanced"));
        let height = self
            .advanced_motion
            .offset(self.expanded, window, cx)
            .map(|offset| px(ADVANCED_HEIGHT * (1. - offset)));
        div()
            .flex()
            .flex_col()
            .rounded(px(ui::CONTROL_RADIUS))
            .bg(CONTROL.rgb())
            .child(
                Button::new("serial-advanced")
                    .ghost()
                    .w_full()
                    .h(px(ui::FIELD_HEIGHT))
                    .px_3()
                    .accessibility_label(label.clone())
                    .aria_expanded(self.expanded)
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                            .child(ui::icon(
                                if self.expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                },
                                14.,
                            )),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.expanded = !this.expanded;
                        cx.notify();
                    })),
            )
            .when_some(height, |body, height| {
                body.child(
                    div()
                        .h(height)
                        .overflow_hidden()
                        .px_3()
                        .child(self.advanced_fields(window, cx)),
                )
            })
    }

    fn advanced_fields(&self, window: &Window, cx: &Context<Self>) -> Div {
        use CharSize::*;
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h(px(ADVANCED_HEIGHT))
            .child(
                self.picker(
                    &self.charset,
                    |this| &mut this.charset,
                    !self.opening && self.expanded,
                    self.text(tr!("no_matching_encodings")),
                    window,
                    cx,
                )
                .h(px(CHARSET_ROW_HEIGHT))
                .flex_shrink_0(),
            )
            .child(self.segments(
                "serial-data-bits",
                self.text(tr!("serial_data_bits")),
                (self.options.data_bits, |options, value| {
                    options.data_bits = value
                }),
                &[(Bits8, "8"), (Bits7, "7"), (Bits6, "6"), (Bits5, "5")],
                |_| true,
                cx,
            ))
            .child(self.segments(
                "serial-stop-bits",
                self.text(tr!("serial_stop_bits")),
                (self.options.stop_bits, |options, value| {
                    options.stop_bits = value
                }),
                &[(StopBits::One, "1"), (StopBits::Two, "2")],
                |_| true,
                cx,
            ))
            .child(self.segments(
                "serial-flow",
                self.text(tr!("serial_flow")),
                (self.options.flow, |options, value| options.flow = value),
                &[
                    (Flow::None, self.text(tr!("serial_flow_none")).as_str()),
                    (Flow::RtsCts, "RTS/CTS"),
                    (Flow::DsrDtr, "DSR/DTR"),
                    (Flow::XonXoff, "XON/XOFF"),
                ],
                Flow::supported,
                cx,
            ))
            .child(self.segments(
                "serial-parity",
                self.text(tr!("serial_parity")),
                (self.options.parity, |options, value| options.parity = value),
                &[
                    (Parity::None, self.text(tr!("serial_parity_none")).as_str()),
                    (Parity::Odd, self.text(tr!("serial_parity_odd")).as_str()),
                    (Parity::Even, self.text(tr!("serial_parity_even")).as_str()),
                ],
                |_| true,
                cx,
            ))
    }

    fn segments<T: Copy + Eq + 'static>(
        &self,
        id: &'static str,
        label: String,
        selection: (T, fn(&mut Options, T)),
        choices: &[(T, &str)],
        supported: impl Fn(T) -> bool,
        cx: &Context<Self>,
    ) -> Div {
        let (current, set) = selection;
        let selected = choices
            .iter()
            .position(|(value, _)| *value == current)
            .unwrap_or(0);
        let buttons = choices
            .iter()
            .copied()
            .enumerate()
            .map(|(index, (value, label))| {
                let supported = supported(value);
                Button::new(index)
                    .label(label.to_owned())
                    .disabled(self.opening || !self.expanded || !supported)
                    .when(!supported, |button| {
                        button.tooltip(self.text(tr!("serial_flow_unavailable")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        set(&mut this.options, value);
                        cx.notify();
                    }))
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .h(px(ADVANCED_ROW_HEIGHT))
            .flex_shrink_0()
            .child(ui::field_label(label))
            .child(ui::segments(id, buttons, selected, cx))
    }
}

impl Render for SerialSetup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let can_connect = self.port.selected.is_some() && !self.scanning && !self.opening;
        let close = self.text(tr!("close"));
        ui::vertical_scroll(
            div().id("serial-setup").track_focus(&self.focus),
            &self.scroll,
        )
        .flex_1()
        .min_h_0()
        .min_w_0()
        .bg(CANVAS.rgb())
        .px_5()
        .pt_8()
        .pb_6()
        .child(
            div()
                .mx_auto()
                .w_full()
                .max_w(px(396.))
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .px_2()
                        .child(ui::record_icon(SERIAL_ICON, 40., ui::SELECTED))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.text(tr!("serial"))),
                        ),
                )
                .child(self.progress(cx))
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_2()
                        .mt_3()
                        .child(
                            self.picker(
                                &self.port,
                                |this| &mut this.port,
                                !self.scanning && !self.opening,
                                self.text(tr!("serial_no_ports")),
                                window,
                                cx,
                            )
                            .flex_1()
                            .min_w_0(),
                        )
                        .child(
                            ui::icon_button(
                                "refresh-serial-ports",
                                IconName::RefreshCw,
                                self.text(tr!("serial_refresh")),
                            )
                            .ghost()
                            .loading(self.scanning)
                            .disabled(self.opening || self.scanning)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.refresh_ports(window, cx)),
                            ),
                        ),
                )
                .child(self.picker(
                    &self.baud,
                    |this| &mut this.baud,
                    !self.opening,
                    self.text(tr!("serial_no_baud")),
                    window,
                    cx,
                ))
                .child(self.advanced(window, cx))
                .when_some(self.error.as_ref(), |form, error| {
                    form.child(div().text_color(ERROR.rgb()).child(error.clone()))
                })
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap_3()
                        .pt_3()
                        .child(
                            Button::new("close-serial-setup")
                                .secondary()
                                .label(close)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let _ = this.owner.update(cx, |owner, cx| {
                                        owner.close_tab(this.id, window, cx)
                                    });
                                })),
                        )
                        .child(
                            Button::new("connect-serial")
                                .primary()
                                .label(self.text(tr!("connect")))
                                .disabled(!can_connect)
                                .loading(self.opening)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.connect(window, cx)),
                                ),
                        ),
                ),
        )
    }
}

fn progress_node(icon: IconName, active: bool) -> Div {
    ui::connection_progress_node(icon, 24., 13., if active { ACCENT } else { STRONG_BORDER })
        .relative()
}
