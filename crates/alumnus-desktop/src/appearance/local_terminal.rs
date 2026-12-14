use std::path::{Path, PathBuf};

use gpui::{Div, Entity, PathPromptOptions, Subscription, Task, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    input::{Input, InputEvent, InputState},
};
use gpui_kit_assets::IconName;

use super::{Appearance, Setting};
use crate::{
    terminal::local::default_shell,
    tr,
    ui::{self, ERROR, MUTED},
};

pub(super) struct ShellSetting {
    input: Entity<InputState>,
    pub(super) autosave: Option<Task<()>>,
    _events: Subscription,
}

fn shell_path(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    // Windows Explorer's Copy as path surrounds the executable with quotes.
    let value = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value);
    (!value.is_empty()).then(|| PathBuf::from(value))
}

fn path_text(path: Option<&Path>) -> String {
    path.map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl ShellSetting {
    pub(super) fn new(
        path: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Appearance>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(path_text(path))
                .placeholder(default_shell().to_string_lossy().into_owned())
                .validate(|text, _| !text.contains(['\0', '\r', '\n']))
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::Change => this.schedule_shell_save(window, cx),
            InputEvent::PressEnter { .. } => this.save_shell_input(window, cx),
            _ => {}
        });
        Self {
            input,
            autosave: None,
            _events: events,
        }
    }

    pub(super) fn set_path(
        &self,
        path: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Appearance>,
    ) {
        self.input
            .update(cx, |input, cx| input.set_value(path_text(path), window, cx));
    }
}

impl Appearance {
    pub(crate) fn local_terminal_path(&self) -> PathBuf {
        self.preferences
            .local_terminal_path
            .clone()
            .unwrap_or_else(default_shell)
    }

    pub(crate) fn local_terminal_ready(&self) -> bool {
        !self.pending
            && !self
                .local_shell
                .as_ref()
                .is_some_and(|shell| shell.autosave.is_some())
    }

    pub(super) fn local_terminal_settings(&self, shell: &ShellSetting, cx: &Context<Self>) -> Div {
        let label = self.messages.format(&tr!("local_terminal_path"));
        let choose = self.messages.format(&tr!("local_terminal_choose"));
        let reset = self.messages.format(&tr!("local_terminal_default"));
        ui::section(label.clone())
            .child(
                div()
                    .text_size(px(ui::TEXT_SM))
                    .text_color(MUTED.rgb())
                    .child(
                        self.messages
                            .format(&tr!("local_terminal_path_description")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&shell.input)
                                .aria_label(label)
                                .h(px(ui::FIELD_HEIGHT)),
                        ),
                    )
                    .child(
                        ui::icon_button("choose-local-shell", IconName::FolderOpen, choose)
                            .disabled(self.pending)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.choose_local_terminal(window, cx)
                            })),
                    )
                    .child(
                        ui::icon_button("reset-local-shell", IconName::RotateCw, reset)
                            .disabled(self.pending || shell.input.read(cx).value().is_empty())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_local_terminal(None, window, cx)
                            })),
                    ),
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
                        this.set_local_terminal(Some(path), window, cx);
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

    fn set_local_terminal(
        &mut self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(shell) = &self.local_shell {
            shell.set_path(path.as_deref(), window, cx);
            self.save_shell_input(window, cx);
        }
    }

    fn schedule_shell_save(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(shell) = &mut self.local_shell {
            shell.autosave = Some(ui::debounce_save_in(window, cx, Self::save_shell_input));
            cx.notify();
        }
    }

    fn save_shell_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending {
            self.schedule_shell_save(window, cx);
            return;
        }
        let Some(shell) = &mut self.local_shell else {
            return;
        };
        shell.autosave = None;
        let path = shell_path(&shell.input.read(cx).value());
        if self.preferences.local_terminal_path == path {
            cx.notify();
            return;
        }
        let mut next = self.preferences.clone();
        next.local_terminal_path = path;
        self.save(next, Setting::LocalTerminalPath, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_setting_accepts_names_and_paths_without_splitting_arguments() {
        assert_eq!(shell_path("  pwsh.exe "), Some("pwsh.exe".into()));
        let path = r"C:\Program Files\PowerShell\7\pwsh.exe";
        assert_eq!(shell_path(path), Some(path.into()));
        assert_eq!(shell_path(&format!(" \"{path}\" ")), Some(path.into()));
        assert_eq!(shell_path("/bin/zsh"), Some("/bin/zsh".into()));
        assert_eq!(shell_path("  "), None);
        assert_eq!(shell_path("\"\""), None);
    }
}
