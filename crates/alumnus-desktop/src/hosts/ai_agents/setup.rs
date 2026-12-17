use super::{Hosts, tr, ui};
use gpui::{ClipboardItem, Div, SharedString, Task, div, prelude::*, px};
use gpui_component::{
    ActiveTheme as _,
    button::{Button, ButtonVariants as _},
};
use serde_json::json;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Config,
    Codex,
    Claude,
    Cli,
}

pub(super) struct Setup {
    selected: Tab,
    config: SharedString,
    codex: SharedString,
    claude: SharedString,
    cli: SharedString,
    copied: Option<Task<()>>,
}

fn shell_literal(value: &str) -> String {
    if cfg!(windows) {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

impl Setup {
    pub(super) fn new() -> Self {
        let executable = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("alumnus"));
        let env = ["ALUMNUS_PROFILE", "ALUMNUS_DATA_DIR"]
            .into_iter()
            .filter_map(|key| {
                let mut value = std::env::var(key).ok()?;
                if key == "ALUMNUS_DATA_DIR"
                    && let Ok(root) = std::path::absolute(&value)
                {
                    value = root.to_string_lossy().into_owned();
                }
                Some((key, value))
            });
        Self::build(&executable.to_string_lossy(), env)
    }

    fn build(command: &str, env: impl IntoIterator<Item = (&'static str, String)>) -> Self {
        let mut server = json!({"command":command,"args":["mcp"]});
        let mut pairs = Vec::new();
        let mut prefix = String::new();
        let mut restore = String::new();
        for (key, value) in env {
            server["env"][key] = json!(value);
            pairs.push(shell_literal(&format!("{key}={value}")));
            if cfg!(windows) {
                prefix.push_str(&format!(
                    "$old_{key} = $env:{key}; $env:{key} = {}; ",
                    shell_literal(&value)
                ));
                restore.push_str(&format!("$env:{key} = $old_{key}; "));
            } else {
                prefix.push_str(&format!("{key}={} ", shell_literal(&value)));
            }
        }
        let exe = shell_literal(command);
        let cli = if cfg!(windows) {
            let call = format!("& {exe} agents hosts | Out-Host");
            if prefix.is_empty() {
                call
            } else {
                format!("& {{ {prefix}try {{ {call} }} finally {{ {restore}}} }}")
            }
        } else {
            format!("{prefix}{exe} agents hosts")
        };
        let mut codex = String::from("codex mcp add alumnus");
        let mut claude = String::from("claude mcp add");
        if !pairs.is_empty() {
            codex.push_str(&format!(" --env {}", pairs.join(" --env ")));
            // Claude takes a variadic --env, so --transport must separate it from the server name.
            claude.push_str(&format!(" --env {}", pairs.join(" ")));
        }
        let config = serde_json::to_string_pretty(&json!({"mcpServers":{"alumnus":server}}))
            .expect("MCP configuration contains only JSON values");
        Self {
            selected: Tab::Config,
            config: config.into(),
            codex: format!("{codex} -- {exe} mcp").into(),
            claude: format!("{claude} --transport stdio alumnus -- {exe} mcp").into(),
            cli: cli.into(),
            copied: None,
        }
    }

    fn content(&self) -> &SharedString {
        match self.selected {
            Tab::Config => &self.config,
            Tab::Codex => &self.codex,
            Tab::Claude => &self.claude,
            Tab::Cli => &self.cli,
        }
    }
}

impl Hosts {
    pub(super) fn agent_setup(&self, cx: &Context<Self>) -> Div {
        let setup = &self.agents.setup;
        let tabs = [
            (Tab::Config, self.text(tr!("agents_mcp"))),
            (Tab::Codex, self.text(tr!("agents_codex"))),
            (Tab::Claude, self.text(tr!("agents_claude"))),
            (Tab::Cli, self.text(tr!("agents_cli"))),
        ];
        let selected = tabs
            .iter()
            .position(|(tab, _)| *tab == setup.selected)
            .unwrap_or_default();
        let buttons = tabs
            .into_iter()
            .enumerate()
            .map(|(index, (tab, label))| {
                Button::new(("agent-setup-tab", index))
                    .label(label)
                    .on_click(cx.listener(move |hosts, _, _, cx| {
                        let setup = &mut hosts.agents.setup;
                        if setup.selected != tab {
                            setup.selected = tab;
                            setup.copied = None;
                            cx.notify();
                        }
                    }))
            })
            .collect();
        let mut hint = self.text(match setup.selected {
            Tab::Config => tr!("agents_mcp_help"),
            Tab::Codex => tr!("agents_codex_help"),
            Tab::Claude => tr!("agents_claude_help"),
            Tab::Cli => tr!("agents_cli_help"),
        });
        if cfg!(windows) && setup.selected != Tab::Config {
            hint.push(' ');
            hint.push_str(&self.text(tr!("agents_powershell")));
        }
        let text = setup.content().clone();
        let copy = ui::copy_button(
            "copy-agent-setup",
            setup.copied.is_some(),
            self.text(tr!("copy")),
            &self.messages,
        )
        .ghost()
        .on_click(cx.listener(|hosts, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(
                hosts.agents.setup.content().to_string(),
            ));
            hosts.agents.setup.copied = Some(ui::copy_feedback(cx, |hosts| {
                hosts.agents.setup.copied = None
            }));
        }));
        let preview = div()
            .flex()
            .items_start()
            .min_w_0()
            .gap_2()
            .bg(ui::CHROME.rgb())
            .rounded(px(ui::CONTROL_RADIUS))
            .p_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p_1()
                    .whitespace_normal()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(px(ui::TEXT_SM))
                    .child(text),
            )
            .child(copy.flex_shrink_0());
        ui::section(self.text(tr!("agents_connect")))
            .child(ui::segments("agent-setup-tabs", buttons, selected, cx))
            .child(preview)
            .child(ui::field_label(hint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tab_shows_the_matching_setup_text() {
        let mut setup = Setup::build("app path/alumnus", []);
        let config: serde_json::Value = serde_json::from_str(setup.content()).unwrap();
        assert_eq!(
            config["mcpServers"]["alumnus"],
            json!({"command":"app path/alumnus","args":["mcp"]})
        );
        setup.selected = Tab::Codex;
        assert_eq!(
            setup.content().as_ref(),
            "codex mcp add alumnus -- 'app path/alumnus' mcp"
        );
        setup.selected = Tab::Claude;
        assert_eq!(
            setup.content().as_ref(),
            "claude mcp add --transport stdio alumnus -- 'app path/alumnus' mcp"
        );
        setup.selected = Tab::Cli;
        assert!(setup.content().contains("'app path/alumnus' agents hosts"));
    }

    #[test]
    fn registration_keeps_profile_and_data_directory_together() {
        let setup = Setup::build(
            "alumnus",
            [
                ("ALUMNUS_PROFILE", "dev".into()),
                ("ALUMNUS_DATA_DIR", "test data".into()),
            ],
        );
        assert!(setup.claude.contains(
            "--env 'ALUMNUS_PROFILE=dev' 'ALUMNUS_DATA_DIR=test data' --transport stdio alumnus --"
        ));
        assert!(
            setup
                .codex
                .contains("--env 'ALUMNUS_PROFILE=dev' --env 'ALUMNUS_DATA_DIR=test data' --")
        );
        let config: serde_json::Value = serde_json::from_str(&setup.config).unwrap();
        assert_eq!(
            config["mcpServers"]["alumnus"]["env"],
            json!({"ALUMNUS_PROFILE":"dev","ALUMNUS_DATA_DIR":"test data"})
        );
    }
}
