<div align="center">
  <img src="packaging/icons/alumnus.svg" alt="Alumnus" width="84" height="84" />
  <h1>Alumnus</h1>
  <p><strong>A native, GPU-accelerated SSH workspace with self-hosted encrypted sync.</strong></p>
  <p>Written in Rust for Windows, macOS, and Linux.</p>
  <p>
    <a href="https://github.com/neodyland/Alumnus/releases">Releases</a> &middot;
    <a href="#quick-start">Quick Start</a> &middot;
    <a href="#guides">Guides</a> &middot;
    <a href="#self-hosted-sync">Self-Hosted Sync</a> &middot;
    <a href="#security">Security</a>
  </p>
</div>

Alumnus brings SSH terminals, SFTP, port forwarding, and key management into one desktop app.
You can work locally without an account. Hosts and settings live in SQLite, and the OS credential
store protects your keys.

## Quick Start

Prebuilt packages and `SHA256SUMS` are attached to every [GitHub Release](https://github.com/neodyland/Alumnus/releases).

| Platform | Artifact |
| --- | --- |
| Windows (x64) | `Alumnus-<version>-windows-x64-setup.exe` |
| macOS (Apple Silicon, macOS 15+) | `Alumnus-<version>-macos-arm64.zip` |
| Linux (x64) | `Alumnus-<version>-linux-x64.tar.gz` |

Preview builds ship with `-unsigned-setup.exe` on Windows and `-development.zip` (ad hoc signed) on macOS. Windows Smart App Control may block unsigned builds, and macOS testers can allow a trusted preview under **Privacy & Security -> Open Anyway** ([Microsoft Smart App Control](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions), [Apple Gatekeeper](https://support.apple.com/en-us/102445)).

For Linux dependencies and desktop launcher setup, see the [Linux guide](docs/desktop.md#linux-setup).
To build from source, follow the [development guide](docs/development.md#build-from-source).

Open Alumnus, select **+**, and enter a connection such as `ssh user@host -p 2222`.
Verify the server's host key fingerprint before signing in.

## Features

| Area | What you can do |
| --- | --- |
| Hosts | Organize hosts with stars, tags, and nested groups. Import from OpenSSH, CSV, PuTTY, SecureCRT, MobaXterm, or Termius. |
| Connections | Open SSH, Mosh, Telnet, local shell, and serial sessions. Use jump hosts, HTTP or SOCKS5 proxies, and local, remote, or dynamic port forwarding. |
| Terminal | Search scrollback with regular expressions, navigate command output, and customize fonts, themes, and shortcuts. |
| SFTP | Drag files between local and remote panes or two servers, edit permissions, and upload changes from your editor. |
| Keychain | Manage SSH keys, reusable Identities, and known hosts. Sign in with ssh-agent, Windows Hello, or FIDO2. |
| Snippets | Group commands into packages, choose target hosts, and review shared commands before running them. |

## Guides

| Guide | Topics |
| --- | --- |
| [Desktop](docs/desktop.md) | SSH authentication, Mosh, SFTP, terminal controls, and local session logs |
| [AI Agents](docs/ai-agents.md) | Connect Codex or Claude Code, use the CLI, and share interactive SSH tabs over MCP |
| [Self-hosted sync](docs/self-hosting.md) | Deploy with Docker Compose, configure OIDC, manage Team Vaults, and restore PostgreSQL backups |
| [Backup format](docs/backup-format.md) | Library exports, encryption, and file versions |
| [Development and releases](docs/development.md) | Build, test, isolate development data, translate the app, and sign packages |

## Self-Hosted Sync

For multi-device access or team sharing, run `alumnus-server` with PostgreSQL.
It supports local accounts and OpenID Connect. Follow the [deployment guide](docs/self-hosting.md#deploy-with-docker-compose),
then connect from **Cloud sync** in the desktop app.

## Security

- **SSH** verifies the server's host key before using saved credentials or prompting for secrets. Telnet sends credentials in plain text.
- **Personal Vault** data is encrypted on the client. The sync server can read Team Vault records and decrypt explicitly shared credentials for authorized members. [Team Vault access and storage](docs/self-hosting.md#team-vaults)
- **AI Agents** access is disabled by default. Enabling it grants unrestricted shell access to the approved hosts for local MCP clients and the CLI. [Permissions and tab sharing](docs/ai-agents.md#enable-access)

See [desktop security details](docs/desktop.md#data-protection) and [server security details](docs/self-hosting.md#transport-security).

## Code signing policy

For Windows releases signed through the foundation, free code signing is provided by SignPath.io, certificate by SignPath Foundation. The application and installer are built by GitHub Actions from the matching Alumnus release tag. The GitHub repository maintainers manage write access and review contributions. Only release approvers authorized by the maintainers in SignPath may approve production signing requests. Repository and SignPath team members use multi-factor authentication. [SignPath Foundation conditions](https://signpath.org/terms)

## License

Dual-licensed under either the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
