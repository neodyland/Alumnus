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
}
