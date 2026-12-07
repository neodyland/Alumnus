use std::path::PathBuf;

use gpui::{Anchor, Div, PathPromptOptions, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;

use super::{Appearance, Setting};
use crate::{
    terminal::local::default_shell,
    tr,
    ui::{self, DIVIDER, ERROR, MUTED},
};

impl Appearance {
    pub(crate) fn local_terminal_path(&self) -> PathBuf {
        self.preferences
            .local_terminal_path
            .clone()
            .unwrap_or_else(default_shell)
    }

    pub(crate) fn local_terminal_ready(&self) -> bool {
        !self.pending
    }

    pub(super) fn local_terminal_settings(&self, cx: &Context<Self>) -> Div {
        let label = self.messages.format(&tr!("local_terminal_path"));
        let choose = self.messages.format(&tr!("local_terminal_choose"));
        let reset = self.messages.format(&tr!("local_terminal_default"));
        let path = self.local_terminal_path().to_string_lossy().into_owned();
        let is_default = self.preferences.local_terminal_path.is_none();
        let choose_target = cx.weak_entity();
        let reset_target = choose_target.clone();
        ui::section(label.clone())
            .child(
                Button::new("local-terminal-path")
                    .ghost()
                    .w_full()
                    .h(px(ui::FIELD_HEIGHT))
                    .border_b_1()
                    .border_color(DIVIDER.rgb())
                    .disabled(self.pending || self.store.is_none())
                    .accessibility_label(label)
                    .tooltip(path.clone())
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .gap_2()
                            .text_color(MUTED.rgb())
                            .child(div().flex_1().min_w_0().truncate().child(path))
                            .child(ui::icon(IconName::ChevronDown, 14.)),
                    )
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        let choose_target = choose_target.clone();
                        let reset_target = reset_target.clone();
                        menu.item(PopupMenuItem::new(choose.clone()).on_click(
                            move |_, window, cx| {
                                let _ = choose_target.update(cx, |this, cx| {
                                    this.choose_local_terminal(window, cx);
                                });
                            },
                        ))
                        .item(
                            PopupMenuItem::new(reset.clone())
                                .checked(is_default)
                                .on_click(move |_, window, cx| {
                                    let _ = reset_target.update(cx, |this, cx| {
                                        if this.preferences.local_terminal_path.is_some() {
                                            this.save_local_terminal(None, window, cx);
                                        }
                                    });
                                }),
                        )
                    }),
            )
            .when(self.error == Some(Setting::LocalTerminalPath), |section| {
                section.child(
                    div()
                        .text_color(ERROR.rgb())
                        .child(self.messages.format(&tr!("local_terminal_path_failed"))),
                )
            })
    }

    fn choose_local_terminal(&mut self, window: &Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.messages.format(&tr!("local_terminal_choose")).into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = picker.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        this.save_local_terminal(Some(path), window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                _ => {
                    this.error = Some(Setting::LocalTerminalPath);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_local_terminal(
        &mut self,
        path: Option<PathBuf>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.preferences.clone();
        next.local_terminal_path = path;
        self.save(next, Setting::LocalTerminalPath, window, cx);
    }
}
