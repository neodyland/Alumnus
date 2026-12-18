use gpui::{
    App, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Role, ScrollHandle,
    Subscription, Window, deferred, div, prelude::*, px,
};
use gpui_component::{
    Selectable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;

use super::{Hosts, SERIAL_ICON, TabPane, Uuid};
use crate::{shortcuts::Shortcut, tr, ui};

pub(in crate::hosts) struct TabSwitcher {
    input: Entity<InputState>,
    selected: usize,
    scroll: ScrollHandle,
    previous_focus: Option<FocusHandle>,
    _events: Subscription,
}

#[derive(Clone, Copy)]
enum Destination {
    Hosts,
    Tab(Uuid),
    LocalTerminal,
}

struct Row {
    destination: Destination,
    name: String,
    icon: IconName,
}

impl Hosts {
    pub(in crate::hosts) fn toggle_tab_switcher(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shell.tab_switcher.is_some() {
            self.dismiss_tab_switcher(window, cx);
            return;
        }
        let placeholder = self.text(tr!("search_tabs"));
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::Change => {
                if let Some(switcher) = this.shell.tab_switcher.as_mut() {
                    switcher.selected = 0;
                    switcher.scroll.set_offset(gpui::Point::default());
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => {
                if let Some(switcher) = this.shell.tab_switcher.as_ref() {
                    let (mut tabs, local) = this.tab_switcher_rows(switcher, cx);
                    tabs.extend(local);
                    let index = switcher.selected.min(tabs.len().saturating_sub(1));
                    if let Some(row) = tabs.get(index) {
                        this.jump_to(row.destination, window, cx);
                    }
                }
            }
            _ => {}
        });
        let previous_focus = window.focused(cx);
        cx.focus_view(&input, window);
        self.shell.tab_switcher = Some(TabSwitcher {
            input,
            selected: 0,
            scroll: ScrollHandle::new(),
            previous_focus,
            _events: events,
        });
        cx.notify();
    }

    fn dismiss_tab_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(switcher) = self.shell.tab_switcher.take() {
            switcher
                .previous_focus
                .as_ref()
                .unwrap_or(&self.focus)
                .focus(window, cx);
            cx.notify();
        }
    }

    fn jump_to(&mut self, destination: Destination, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_tab_switcher(window, cx);
        match destination {
            Destination::Hosts => self.go_to_hosts(window, cx),
            Destination::Tab(id) => self.switch_tab(Some(id), window, cx),
            Destination::LocalTerminal => self.open_local_terminal(window, cx),
        }
    }

    pub(in crate::hosts) fn tab_switcher_button(&self, cx: &Context<Self>) -> Button {
        ui::icon_button(
            "tab-overflow",
            IconName::Ellipsis,
            self.text(tr!("jump_to_tab")),
        )
        .on_click(cx.listener(|this, _, window, cx| this.toggle_tab_switcher(window, cx)))
    }

    fn tab_switcher_rows(&self, switcher: &TabSwitcher, cx: &App) -> (Vec<Row>, Option<Row>) {
        let query = switcher.input.read(cx).value().trim().to_lowercase();
        let matches = |name: &str| name.to_lowercase().contains(&query);
        let hosts = self.text(tr!("hosts"));
        let mut rows = Vec::with_capacity(self.shell.tabs.len() + 1);
        if matches(&hosts) {
            rows.push(Row {
                destination: Destination::Hosts,
                name: hosts,
                icon: IconName::Server,
            });
        }
        rows.extend(self.shell.tabs.iter().filter_map(|tab| {
            let icon = match &tab.pane {
                TabPane::Launcher(_) => IconName::Plus,
                TabPane::Protocol(_) => IconName::Server,
                TabPane::Local { .. } if !tab.is_serial(cx) => IconName::SquareTerminal,
                TabPane::Local { .. } | TabPane::SerialSetup { .. } => SERIAL_ICON,
                TabPane::Session { .. } if self.agent_shared(tab.id) => IconName::Bot,
                TabPane::Session { .. } => IconName::Server,
            };
            let name = tab.label(cx);
            tab.matches_query(&name, &query, cx).then_some(Row {
                destination: Destination::Tab(tab.id),
                name,
                icon,
            })
        }));
        let local = self.text(tr!("local_terminal"));
        let quick_connect = (matches(&local) && self.appearance.read(cx).local_terminal_ready())
            .then_some(Row {
                destination: Destination::LocalTerminal,
                name: local,
                icon: IconName::SquareTerminal,
            });
        (rows, quick_connect)
    }

    pub(in crate::hosts) fn tab_switcher_panel(
        &self,
        switcher: &TabSwitcher,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (tabs, local) = self.tab_switcher_rows(switcher, cx);
        let tab_count = tabs.len();
        let count = tab_count + usize::from(local.is_some());
        let selected = switcher.selected.min(count.saturating_sub(1));
        let search = self.text(tr!("search_tabs"));
        let heading = |label| {
            div()
                .px_2()
                .py_1()
                .text_color(ui::MUTED.rgb())
                .font_weight(FontWeight::SEMIBOLD)
                .child(label)
        };
        let panel =
            div()
                .id("tab-switcher")
                .role(Role::Dialog)
                .aria_label(self.text(tr!("jump_to_tab")))
                .occlude()
                .flex()
                .flex_col()
                .min_h_0()
                .w(px(600.))
                .max_w_full()
                .max_h_full()
                .overflow_hidden()
                .p_2()
                .gap_1()
                .rounded(px(crate::ui::SECTION_RADIUS))
                .bg(ui::SURFACE.rgb())
                .shadow_lg()
                .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let direction = match event.keystroke.key.as_str() {
                        "escape" => {
                            this.dismiss_tab_switcher(window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        "up" => -1,
                        "down" => 1,
                        _ => return,
                    };
                    if let Some(switcher) = this.shell.tab_switcher.as_mut() {
                        switcher.selected = selected
                            .saturating_add_signed(direction)
                            .min(count.saturating_sub(1));
                        if switcher.selected < tab_count {
                            switcher.scroll.scroll_to_item(switcher.selected);
                        }
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .child(
                    Input::new(&switcher.input)
                        .aria_label(search)
                        .h(px(ui::FIELD_HEIGHT))
                        .focus_bordered(false)
                        .bg(ui::SELECTED.rgb())
                        .prefix(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_color(ui::ACCENT.rgb())
                                .child(ui::icon(IconName::Search, 15.))
                                .child(
                                    div()
                                        .rounded_full()
                                        .px_2()
                                        .py_0p5()
                                        .bg(ui::BORDER.rgb())
                                        .text_color(ui::TEXT.rgb())
                                        .text_size(px(ui::TEXT_SM))
                                        .child(self.text(tr!("jump_to"))),
                                ),
                        )
                        .when_some(Shortcut::JumpToTab.hint(cx), |input, shortcut| {
                            input.suffix(div().text_color(ui::MUTED.rgb()).child(shortcut))
                        }),
                )
                .when(tab_count > 0, |panel| {
                    panel.child(heading(self.text(tr!("open_tabs")))).child(
                        ui::vertical_scroll(div().id("tab-switcher-results"), &switcher.scroll)
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .children(tabs.into_iter().enumerate().map(|(index, row)| {
                                self.tab_switcher_row(row, index, selected, cx)
                            })),
                    )
                })
                .when_some(local, |panel, row| {
                    panel
                        .when(tab_count > 0, |panel| {
                            panel.child(div().mt_2().border_t_1().border_color(ui::DIVIDER.rgb()))
                        })
                        .child(heading(self.text(tr!("quick_connect"))))
                        .child(self.tab_switcher_row(row, tab_count, selected, cx))
                })
                .when(count == 0, |panel| {
                    panel.child(
                        div()
                            .p_2()
                            .text_color(ui::MUTED.rgb())
                            .child(self.text(tr!("no_matching_tabs"))),
                    )
                });
        deferred(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .px_4()
                .pt((window.viewport_size().height * 0.22).min(px(200.)))
                .pb_4()
                .child(
                    div()
                        .id("dismiss-tab-switcher")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                this.dismiss_tab_switcher(window, cx);
                                cx.stop_propagation();
                            }),
                        ),
                )
                .child(ui::popup_entrance("tab-switcher-entrance", panel, cx)),
        )
        .with_priority(2)
    }

    fn tab_switcher_row(
        &self,
        row: Row,
        index: usize,
        selected: usize,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(("tab-switcher-row", index))
            .ghost()
            .h(px(33.))
            .flex_shrink_0()
            .w_full()
            .px_2()
            .selected(selected == index)
            .when(selected == index, |button| {
                button.secondary().text_color(ui::INFO.rgb())
            })
            .accessibility_label(row.name.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .min_w_0()
                    .child(ui::icon(row.icon, 14.))
                    .child(div().min_w_0().truncate().child(row.name)),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.jump_to(row.destination, window, cx)),
            )
    }
}
