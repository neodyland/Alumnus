use super::{Request, ipc, mcp};
use clap::{Parser, error::ErrorKind};
use std::process::ExitCode;

/// Start the Alumnus desktop app or use its local agent tools
#[derive(Parser)]
#[command(name = "alumnus", display_name = "Alumnus", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Start the MCP server on standard input and output
    Mcp,
    /// Use SSH hosts authorized in the desktop app's AI Agents tab
    #[command(
        subcommand,
        after_help = "Use the host ID from 'alumnus agents hosts'."
    )]
    Agents(Request),
}

pub(crate) fn run() -> Option<ExitCode> {
    let parsed = Cli::try_parse().map(|cli| cli.command).transpose()?;
    #[cfg(windows)]
    crate::attach_cli_console();
    Some(match parsed {
        Ok(command) => execute(command),
        Err(error) if error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            print!("{error}");
            ExitCode::SUCCESS
        }
        Err(error) => error.exit(),
    })
}

fn execute(command: Command) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    match command {
        Command::Mcp => match runtime.block_on(mcp::serve()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("MCP server failed: {error}");
                ExitCode::FAILURE
            }
        },
        Command::Agents(request) => print_reply(runtime.block_on(ipc::call(request))),
    }
}

fn print_reply(reply: super::Reply) -> ExitCode {
    match reply {
        Ok(value) => {
            println!("{value}");
            match value.get("exit_code") {
                None => ExitCode::SUCCESS,
                Some(code) => ExitCode::from(code.as_u64().unwrap_or(1).min(255) as u8),
            }
        }
        Err(error) => {
            eprintln!("{}", serde_json::json!({"error":error}));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn agents(args: &[&str]) -> clap::error::Result<Command> {
        Cli::try_parse_from(
            ["alumnus", "agents"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .map(|cli| cli.command.expect("agents command"))
    }

    #[test]
    fn command_tree_is_consistent() {
        Cli::command().debug_assert();
        assert!(Cli::try_parse_from(["alumnus"]).unwrap().command.is_none());
        assert!(matches!(
            Cli::try_parse_from(["alumnus", "mcp"]).unwrap().command,
            Some(Command::Mcp)
        ));
        for args in [
            &["alumnus", "--help"][..],
            &["alumnus", "mcp", "-h"],
            &["alumnus", "agents", "read", "--help"],
        ] {
            assert!(
                matches!(Cli::try_parse_from(args), Err(error) if error.kind() == ErrorKind::DisplayHelp)
            );
        }
        assert!(
            matches!(agents(&[]), Err(error) if error.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand)
        );
    }

    #[test]
    fn shell_text_is_one_unmodified_argument() {
        for command in ["printf '%s' \"$HOME\" | wc -c", "-leading-dash"] {
            assert!(matches!(
                agents(&["exec", "x", command]),
                Ok(Command::Agents(Request::SshExec { host, command: text })) if host == "x" && text == command
            ));
        }
        assert!(agents(&["exec", "x"]).is_err());
        assert!(agents(&["exec", "x", "echo", "extra"]).is_err());
    }

    #[test]
    fn agent_commands_preserve_defaults_and_positionals() {
        assert!(
            matches!(agents(&["hosts"]), Ok(Command::Agents(Request::HostsList { query })) if query.is_empty())
        );
        assert!(matches!(
            agents(&["ls", "id", "/", "4"]),
            Ok(Command::Agents(Request::SftpList { offset: 4, .. }))
        ));
        assert!(matches!(
            agents(&["read", "id", "file"]),
            Ok(Command::Agents(Request::SftpRead { offset: 0, limit, base64: false, .. }))
                if limit == crate::agents::MAX_READ
        ));
        assert!(matches!(
            agents(&["read", "id", "file", "10", "25", "--base64"]),
            Ok(Command::Agents(Request::SftpRead {
                offset: 10,
                limit: 25,
                base64: true,
                ..
            }))
        ));
        assert!(agents(&["read", "id", "file", "0", "0"]).is_err());
        assert!(agents(&["read", "id", "file", "0", "9999999"]).is_err());
        assert!(agents(&["ls", "id", "/", "invalid"]).is_err());
    }

    #[test]
    fn host_management_commands_parse() {
        use crate::agents::Clearable;

        assert!(matches!(
            agents(&[
                "add-host",
                "host.example",
                "--name",
                "Build",
                "--port",
                "2222",
                "--username",
                "deploy"
            ]),
            Ok(Command::Agents(Request::HostsAdd { address, options }))
                if address == "host.example"
                    && options.name.as_deref() == Some("Build")
                    && options.port == Some(Clearable::Set(2222))
                    && options.username.as_deref() == Some("deploy")
        ));
        let group = uuid::Uuid::new_v4();
        let snippet = uuid::Uuid::new_v4();
        let hop = uuid::Uuid::new_v4();
        let key = uuid::Uuid::new_v4();
        assert!(matches!(
            agents(&[
                "update-host",
                "local/id",
                "--library",
                "local",
                "--address",
                "new.example",
                "--name",
                "Renamed",
                "--port",
                "2200",
                "--username",
                "root",
                "--group-id",
                &group.to_string(),
                "--backspace",
                "control_h",
                "--ssh-enabled",
                "false",
                "--telnet-enabled",
                "true",
                "--telnet-port",
                "2323",
                "--telnet-encoding",
                "shift_jis",
                "--telnet-theme",
                "hacker",
                "--encoding",
                "euc_jp",
                "--theme",
                "graphite",
                "--startup-snippet",
                &snippet.to_string(),
                "--env",
                "A=1",
                "--env",
                "B=2",
                "--mosh",
                "true",
                "--proxy",
                r#"{"kind":"http","host":"proxy.example","port":3128}"#,
                "--tag",
                "prod",
                "--tag",
                "web",
                "--jump-hosts",
                &format!("{hop}"),
                "--use-host-defaults",
                "true",
                "--use-host-credentials",
                "true",
                "--prefer-group-credentials",
                "true",
                "--key-id",
                &key.to_string()
            ]),
            Ok(Command::Agents(Request::HostsUpdate { host, address, options }))
                if host == "local/id"
                    && address.as_deref() == Some("new.example")
                    && options.library.as_deref() == Some("local")
                    && options.name.as_deref() == Some("Renamed")
                    && options.port == Some(Clearable::Set(2200))
                    && options.username.as_deref() == Some("root")
                    && options.group_id == Some(Clearable::Set(group))
                    && options.backspace.is_some()
                    && options.ssh_enabled == Some(false)
                    && options.telnet_enabled == Some(true)
                    && options.telnet_port == Some(2323)
                    && options.telnet_encoding.is_some()
                    && options.telnet_theme.is_some()
                    && options.encoding.is_some()
                    && options.theme.is_some()
                    && options.startup_snippet.is_some()
                    && options.environment.as_ref().is_some_and(|env| env.len() == 2)
                    && options.mosh.is_some()
                    && options.proxy.is_some()
                    && options.tags.as_ref().is_some_and(|tags| tags.len() == 2)
                    && options.jump_hosts.is_some()
                    && options.use_host_defaults == Some(true)
                    && options.use_host_credentials == Some(true)
                    && options.prefer_group_credentials == Some(true)
                    && options.key_id == Some(Clearable::Set(key))
        ));
        assert!(matches!(
            agents(&[
                "update-host",
                "local/id",
                "--port",
                "none",
                "--group-id",
                "none",
                "--encoding",
                "inherit",
                "--mosh",
                "inherit",
                "--jump-hosts",
                "none",
                "--key-id",
                "none",
                "--clear-tags",
                "--clear-env"
            ]),
            Ok(Command::Agents(Request::HostsUpdate { options, .. }))
                if options.port == Some(Clearable::Clear)
                    && options.group_id == Some(Clearable::Clear)
                    && options.encoding == Some(Clearable::Clear)
                    && options.mosh == Some(Clearable::Clear)
                    && options.jump_hosts == Some(Clearable::Clear)
                    && options.key_id == Some(Clearable::Clear)
                    && options.clear_tags
                    && options.clear_environment
        ));
        assert!(matches!(
            agents(&["delete-host", "local/id"]),
            Ok(Command::Agents(Request::HostsDelete { host })) if host == "local/id"
        ));
    }

    #[test]
    fn forwarding_commands_parse() {
        use alumnus_sync_protocol::ForwardingMode;

        assert!(matches!(
            agents(&["forwarding"]),
            Ok(Command::Agents(Request::ForwardingList { query })) if query.is_empty()
        ));
        assert!(matches!(
            agents(&["forwarding", "database"]),
            Ok(Command::Agents(Request::ForwardingList { query })) if query == "database"
        ));
        assert!(matches!(
            agents(&[
                "add-forwarding",
                "local/host-id",
                "--name",
                "Database",
                "--mode",
                "remote",
                "--listen-address",
                "0.0.0.0",
                "--listen-port",
                "15432",
                "--destination-host",
                "db.example",
                "--destination-port",
                "5432"
            ]),
            Ok(Command::Agents(Request::ForwardingAdd {
                host,
                name,
                mode,
                listen_address,
                listen_port,
                destination_host,
                destination_port,
            })) if host == "local/host-id"
                && name.as_deref() == Some("Database")
                && mode == Some(ForwardingMode::Remote)
                && listen_address.as_deref() == Some("0.0.0.0")
                && listen_port == 15432
                && destination_host.as_deref() == Some("db.example")
                && destination_port == Some(5432)
        ));
        assert!(matches!(
            agents(&[
                "update-forwarding",
                "local/rule-id",
                "--mode",
                "dynamic",
                "--listen-address",
                "127.0.0.1",
                "--listen-port",
                "1080",
                "--name",
                "SOCKS"
            ]),
            Ok(Command::Agents(Request::ForwardingUpdate {
                rule,
                host,
                name,
                mode,
                listen_address,
                listen_port,
                destination_host,
                destination_port,
            })) if rule == "local/rule-id"
                && host.is_none()
                && name.as_deref() == Some("SOCKS")
                && mode == Some(ForwardingMode::Dynamic)
                && listen_address.as_deref() == Some("127.0.0.1")
                && listen_port == Some(1080)
                && destination_host.is_none()
                && destination_port.is_none()
        ));
        for (command, expected) in [
            ("delete-forwarding", "delete"),
            ("start-forwarding", "start"),
            ("stop-forwarding", "stop"),
        ] {
            let parsed = agents(&[command, "local/rule-id"]).unwrap();
            match (expected, parsed) {
                ("delete", Command::Agents(Request::ForwardingDelete { rule }))
                | ("start", Command::Agents(Request::ForwardingStart { rule }))
                | ("stop", Command::Agents(Request::ForwardingStop { rule })) => {
                    assert_eq!(rule, "local/rule-id")
                }
                _ => panic!("wrong forwarding command parsed"),
            }
        }
    }
}
