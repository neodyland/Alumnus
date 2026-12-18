<div align="center">
  <img src="packaging/icons/alumnus.svg" alt="Alumnus" width="84" height="84" />
  <h1>Alumnus</h1>
  <p><strong>A native, GPU-accelerated SSH workspace with self-hosted encrypted sync.</strong></p>
  <p>Written in Rust for Windows, macOS, and Linux.</p>
  <p>
    <a href="https://github.com/neodyland/Alumnus/releases">Releases</a> &middot;
    <a href="#quick-start">Quick Start</a> &middot;
    <a href="#self-hosted-sync">Self-Hosted Sync</a> &middot;
    <a href="#security">Security</a> &middot;
    <a href="DESIGN.md">Design Doc</a>
  </p>
</div>

---

Most day-to-day server work still gets split across an SSH config file, a separate SFTP client, ad hoc port-forwarding commands, and a password manager. Alumnus puts the whole workflow into one native desktop app without Electron or mandatory cloud accounts.

Everything starts local on SQLite and your OS credential store. When you want multi-device sync or shared team inventory, you can point the app at your own PostgreSQL-backed sync server with client-side encrypted Personal Vaults and role-based Team Vaults.

## What is inside

| Area | Capabilities |
| --- | --- |
| Hosts & Groups | Nested groups with inherited defaults, OS detection badges, host chaining (up to 8 jump hosts), HTTP/SOCKS5 proxies, SSH agent forwarding, tags, and import from OpenSSH config, CSV, PuTTY, SecureCRT, and MobaXterm. |
| Sessions | GPU-rendered SSH terminal, Mosh (direct UDP), local shell, serial console, and local, remote, or dynamic port forwarding bound to saved hosts. |
| Terminal search | Search the active screen and scrollback with `Ctrl+Shift+F` (`Cmd+F` on macOS). Toggle case sensitivity or regular expressions, move between matches with `Enter` and `Shift+Enter`, and press `Esc` to close. |
| Dual-Pane SFTP | Local-to-remote and remote-to-remote drag-and-drop transfers, live progress with cancellation, permissions editing, and local working-copy editing with atomic-save detection and one-click upload. |
| Keychain & Passkeys | Generate or import Ed25519, ECDSA, and RSA keys, share Identities across hosts, manage Known Hosts, and authenticate with Windows Hello or FIDO2 WebAuthn hardware keys. |
| Snippets | Save command snippets and packages in Local, Personal, or Team Vaults, run them against target hosts, and review shared commands before execution. |
| Workspace | Quick-connect launcher (`+`) with `ssh user@host -p 2222` parsing, light and dark themes, custom UI and terminal fonts, configurable shortcuts, reduced-motion support, and an in-app log viewer. |

---

## AI Agents

Open **AI Agents** in the sidebar, choose **Selected hosts** or **All SSH hosts**,
and confirm **Enable access**. Access starts disabled. One permission covers
all MCP clients and the CLI on this device. Keep the desktop open and use
the same Alumnus profile for both processes. Complete host key verification
and any interactive SSH sign-in in **AI Agents** for one-shot operations
or in the shared SSH tab for interactive sessions.

**Anyone who can read the running profile's private bridge file can run
unrestricted commands as the SSH account without further prompts.** This
includes other local programs running as you. Shell commands can modify or
delete files even though the SFTP tools only read data. All-host access includes
future SSH hosts in all available vaults. A selected host needs new approval
after an address or effective port change. Permissions and the last 100 activity
records stay on this device. Activity contains the tool, host ID, time and result.
Keep secrets out of CLI arguments, shell history and agent transcripts.

Under **Connect an agent**, select **MCP config**, **Codex**, **Claude Code**
or **CLI**. Use the copy icon in the upper-right corner of the preview.
Merge the JSON into your MCP client configuration or run the displayed
command in your shell. On Windows, use PowerShell. Run the Claude Code
command in the project where you want to register Alumnus. The CLI tab
shows a command that lists the allowed hosts.

The desktop accepts local IPC only. The server needs no network port or sync
server upgrade.

| MCP tool | CLI equivalent |
| --- | --- |
| `hosts_list` | `alumnus agents hosts [query]` |
| `ssh_exec` | `alumnus agents exec HOST_ID 'uname -a'` |
| `sftp_list` | `alumnus agents ls HOST_ID /var/log [offset]` |
| `sftp_read` | `alumnus agents read HOST_ID /etc/os-release [offset [limit]] [--base64]` |

Run `alumnus --help` to list commands or `alumnus agents read --help` for
the arguments and options of a specific command. Use an exact ID from the
host list. Each one-shot SSH or SFTP call uses a separate connection.
`ssh_exec` has no interactive terminal, stdin or agent forwarding. The JSON
response includes `stdout`, `stderr`, `exit_code` and `truncated`. Each stream
retains up to 512 KiB. SFTP reads return up to 256 KiB per call. Use
`next_offset` to continue, and base64 for binary data or exact byte ranges.
Up to four one-shot operations and MCP-opened shared shells can run concurrently
in total. One-shot calls time out after five minutes including sign-in.
**Disable access** cancels one-shot operations, stops tab sharing and revokes
the host permission. Remote processes may continue after disconnect.

### Interactive SSH over MCP

Use `pty_list` first. Each MCP connection sees only tabs it opened and tabs you
explicitly shared with it. To share a connected SSH tab on an authorized host,
right-click the tab, choose **Share with** and confirm the client name and
connection ID. The name is supplied by the client. Check the ID against
`pty_list` when several clients are connected.

Shared tabs have a bot icon, an **AI** badge and an accent border. You and the
agent can type into the same shell. **The agent can see the current screen,
subsequent output and any secrets displayed there. It can use privileges and
forwarded agents already available in that shell.** Right-click the tab or
open **AI Agents** and choose **Stop sharing** to take back control. Exiting
the MCP server also stops sharing and leaves the SSH tab open. There is no
idle timeout. Closing the tab or losing the SSH connection ends the grant.

| MCP tool | Arguments and behavior |
| --- | --- |
| `pty_list` | Returns the client label and its shared sessions with their current status. |
| `pty_open` | Pass `host` from `hosts_list`. Opens a background SSH tab without startup snippets or agent forwarding. Wait for `connected` via `pty_list`. For `awaiting_user`, complete authentication in the tab. |
| `pty_write` | Pass `session`, `text` and optionally `enter: true` to append Return. Sends text and control sequences as typed, up to 64 KiB per call. |
| `pty_read` | Pass `session` and optionally `offset`. Read up to 64 KiB of combined terminal output including ANSI escapes. Reuse `next_offset` on the next poll. The in-memory buffer holds the latest 512 KiB since sharing began. `truncated` indicates that earlier bytes expired. |
| `pty_screen` | Pass `session` for the live screen lines, zero-based cursor, dimensions and alternate-screen status. Use this for full-screen programs such as Vim and htop. |
| `pty_resize` | Pass `session`, `columns` (2–500) and `rows` (1–250). The size stays fixed until sharing ends. |
| `pty_interrupt` | Pass `session` to send Ctrl+C. |
| `pty_close` | Pass `session` to close a tab this connection opened. For a manually shared tab, this only stops sharing. |

For example, after `pty_open` connects, call `pty_write` with
`{"session":"<session-id>","text":"htop","enter":true}`, poll `pty_screen`,
then send `q` with `pty_write` to quit htop. A queued write does not imply
that a command has finished. Treat terminal output as untrusted data.

## Session logs

Open **Session Logs** in the sidebar to search SSH, Mosh, local shell, and serial
connections by host, user, or protocol. Select a session to see when it started,
how it ended, and any recorded output. Use the trash icon to delete a finished
session and its output. Connection details, including hostnames and usernames,
are stored in the local SQLite database. Logs and their settings never sync.

**Settings → Data → Session Logs** defaults to 30 days. Enter 1–3650 days or
`0` to disable automatic deletion, then select **Save**. Shortening the period
removes expired sessions. Retention runs at startup and hourly while open.

**Record terminal output** is off by default. Enable it to save up to 1 MiB of
text per new session, encrypted using the device keychain. This is a text
transcript, so full-screen applications and cursor movements can look different.
Keystrokes are not captured directly, but echoed commands and secrets printed
by programs can appear in the output.

## Terminal controls

In **Settings → General → Local Terminal Path**, enter an executable name on your
`PATH` (such as `pwsh.exe`) or a full path without arguments. Press Enter to save.
Clear the field to use the default shell. Changes apply to new local terminals.

In **Settings → General → Terminal settings**, set **SSH color support (COLORTERM)** to
`truecolor` or `24bit` to advertise RGB color support on new SSH connections. The default
is **Don't send**. A host or group environment variable takes precedence. If the server
ignores this request, check its SSH environment policy or set `COLORTERM` in the remote shell.

Applications such as `htop` receive clicks, drags, and wheel events when they enable mouse tracking.
Hold Shift to select text or scroll through terminal history. With right-click paste enabled,
use Shift + right-click to paste while tracking is active.

Alt-drag (Option-drag on macOS) selects a rectangle. Add Shift when the application
is tracking the mouse. Use **Terminal actions** next to the search button to select
the entire screen and scrollback, clear only the scrollback, or reset the terminal
display and input modes without disconnecting. Reset does not restart the remote shell.
The default shortcuts for **Select all** and **Clear scrollback** are `Ctrl+Shift+A`
and `Ctrl+Shift+K` (`Cmd+A` and `Cmd+Shift+K` on macOS). You can also assign a reset
shortcut in **Settings → Shortcuts**.

Applications can request application keypad mode to distinguish keypad digits,
operators, and Enter from the main keyboard. Synchronized updates (DEC mode 2026)
are displayed automatically if the application misses its end marker.

In the alternate screen, the wheel sends up and down keys when mouse tracking is off and
alternate scrolling is enabled (DEC mode 1007). Applications can request focus events
(DEC mode 1004), the Kitty keyboard protocol, or xterm `modifyOtherKeys`. These modes
are negotiated per terminal. Kitty takes priority when both keyboard modes are active.

The terminal draws faint and struck-through text, colored underlines (single, double,
curly, dotted, and dashed), and block, bar, and underline cursors. Applications can
request cursor blinking. Reduce motion keeps the cursor steady.

Shell integration works when the shell emits the corresponding escape sequences.
OSC 0 and 2 append a title to the original tab name. OSC 7 shows the reported working
directory in the terminal footer. OSC 133 marks commands and their output. Use the
footer arrows to move between commands and **Select command output** to highlight the
output for copying. The footer shows the exit code when the shell reports one.
These values come from the terminal session and are cleared on disconnect.

Ctrl-click a plain HTTP or HTTPS URL or an underlined OSC 8 link (Cmd-click on macOS)
to review the destination before opening it. URLs can wrap across terminal rows.
Only HTTP and HTTPS links without embedded credentials are allowed.

To let terminal applications copy text to your system clipboard, enable **Allow the focused
terminal to copy text to the clipboard (OSC 52)** in **Settings → General → Terminal settings**.
This permission is off by default and applies to the focused terminal in the active window.
Only enable it for trusted workloads. Clipboard reads through OSC 52 are always blocked.

## Quick Start

### Install a release

Prebuilt packages and `SHA256SUMS` are attached to every [GitHub Release](https://github.com/neodyland/Alumnus/releases).

| Platform | Artifact |
| --- | --- |
| Windows (x64) | `Alumnus-<version>-windows-x64-setup.exe` |
| macOS (Apple Silicon, macOS 15+) | `Alumnus-<version>-macos-arm64.zip` |
| Linux (x64) | `Alumnus-<version>-linux-x64.tar.gz` |

Preview builds ship with `-unsigned-setup.exe` on Windows and `-development.zip` (ad hoc signed) on macOS. Windows Smart App Control may block unsigned builds, and macOS testers can allow a trusted preview under **Privacy & Security -> Open Anyway** ([Microsoft Smart App Control](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions), [Apple Gatekeeper](https://support.apple.com/en-us/102445)).

### Build from source

Install Rust with [rustup](https://rustup.rs/). The toolchain version is pinned in [rust-toolchain.toml](rust-toolchain.toml). Windows requires the Visual Studio C++ build tools and Windows SDK, macOS requires Xcode on macOS 15 or newer, and Linux requires a working X11 or Wayland graphics stack plus the apt build libraries listed in [ci.yml](.github/workflows/ci.yml).

```sh
cargo run --locked -p alumnus-desktop
cargo test --locked --workspace
```

Both `alumnus` and `alumnus-server` accept `--version`.

### Development profile

The default `cargo run` build starts **Alumnus Dev** with a **DEV** badge.
Builds with debug assertions enabled use this profile automatically. Release builds
use the installed app's data by default. To test an optimized build in isolation,
set `ALUMNUS_PROFILE=dev` for that process. This PowerShell 7 command limits the
override to a child shell.

```powershell
pwsh -NoProfile -Command '$env:ALUMNUS_PROFILE="dev"; cargo run --locked --release -p alumnus-desktop'
```

The development profile uses its own `Alumnus-Dev` data root and a persistent device
UUID for SQLite, logs, and OS keychain entries. `ALUMNUS_DATA_DIR` overrides the root.
Even under a shared root, Dev uses `active-dev-profile` to select a directory under
`device-profiles/<uuid>`. It leaves the release database and `active-device-profile`
untouched. Existing data from earlier debug builds stays in its original location.

Dev only syncs with `https://localhost:8443` by default. To use another test server,
set `ALUMNUS_DEV_SYNC_SERVER` to its HTTPS base URL before launch. The port and base
path must match. Saved connections for other servers remain on disk and are skipped
at startup. Use a separate test server or account to avoid changing production data.

<details>
<summary>Linux tarball setup, application launcher, and Debian 12 Mesa note</summary>

Extract the tarball and run `./alumnus/bin/alumnus`. On a minimal Ubuntu 24.04 system, install `libssl3t64`, `libxcb1`, `libxkbcommon0`, `libxkbcommon-x11-0`, and `libvulkan1` alongside a Vulkan driver for your GPU. Saving credentials on Linux requires an active Secret Service provider in the desktop session.

To add Alumnus to your desktop launcher, run the following from the directory containing the extracted `alumnus` folder:

```sh
data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "${HOME}/.local/bin"
ln -s "$(pwd -P)/alumnus/bin/alumnus" "${HOME}/.local/bin/alumnus"
install -Dm644 alumnus/share/applications/alumnus.desktop "$data_dir/applications/alumnus.desktop"
cp -R alumnus/share/icons "$data_dir/"
```

Keep `~/.local/bin` on your desktop session's `PATH` and leave the extracted directory in place so **Settings -> About** can open the bundled license notices.

On Debian 12 with X11 and Mesa 22.3's software Vulkan driver, the window can render black. Upgrading to Mesa 25.0 from `bookworm-backports` fixes it; as a per-launch workaround, `VK_DRIVER_FILES=/dev/null ./alumnus/bin/alumnus` lets Alumnus use OpenGL when available.

</details>

<details>
<summary>Desktop feature notes (FIDO2, Host Chaining, Mosh, SFTP, Known Hosts)</summary>

#### Windows Hello and FIDO2

Both features are enabled by default on Windows. Pass `--no-default-features` with `--features windows-hello` or `--features fido2` to build either one alone. Choose **FIDO2** in **Keychain** to create an OpenSSH WebAuthn ECDSA security key through the Windows passkey picker, then run **Export to host** to install the public key. Third-party Windows passkey providers may appear only for executables with a trusted Authenticode signature. New keys register under relying party `alumnus.neody.land`, while existing `alumnus.localhost` keys remain supported.

#### Export a public key to Windows OpenSSH

**Export to host** uses Windows PowerShell and the default OpenSSH paths on
detected Windows hosts. Standard users get a key in `%USERPROFILE%\.ssh\authorized_keys`.
Members of the Administrators group must confirm each export to
`%ProgramData%\ssh\administrators_authorized_keys`. This file can grant access
to every administrator account on that host. Close the prompt to cancel.

Alumnus checks the file permissions and keeps existing key restrictions.
For custom `AuthorizedKeysFile` settings, install the key manually.

#### Host Chaining

Open a host's details, expand **Show more**, and select **Host Chaining** to add up to 8 jump hosts from the same storage location. Alumnus verifies host keys and authenticates independently at each hop, and each intermediate server must allow SSH TCP forwarding.

#### Sign in with a local SSH agent

In the **Public Key** tab, choose **Load keys from ssh-agent**, select a key by its
SHA-256 fingerprint, and click **Continue**. The local agent signs the request and
keeps the private key. This selection applies only to the current authentication
step. Agent forwarding has its own permission and remains unchanged. Alumnus uses
`SSH_AUTH_SOCK` or, on Windows, the default OpenSSH named pipe when the variable is unset.

#### Mosh

Enable **Show more -> Mosh** on a host with `mosh-client` on your desktop `PATH` (for Windows, see [mosh-rs](https://github.com/Arunjay4213/mosh-rs)) and `mosh-server` installed on the destination. Mosh authenticates over SSH and then communicates over direct UDP (typically ports `60000-61000`) using UTF-8 ([Mosh documentation](https://mosh.org/)).

#### SFTP file editing

Opening a remote file creates a local working copy. When you save changes in an external editor, the bottom bar prompts you to confirm **UPLOAD** and replaces the remote file atomically (requires the server's `posix-rename@openssh.com` extension).

#### Known Hosts and migrations

Open **Known Hosts** to inspect trusted keys, import OpenSSH `known_hosts` files (matching hashed entries against saved addresses), clear keys to force re-verification, or right-click an entry and choose **Convert to Host**. The desktop applies numbered SQLite migrations on startup; if an incompatible development database fails to migrate, set `ALUMNUS_DATA_DIR` to a fresh directory.

</details>

---

## Self-Hosted Sync

The optional sync service (`alumnus-server`) is a single Rust binary backed by PostgreSQL. It supports administrator-created local accounts, OpenID Connect (PKCE `S256`), or both together.

Multi-architecture images (`linux/amd64` and `linux/arm64`) are published to GitHub Container Registry on every tagged release:

```sh
docker pull ghcr.io/neodyland/alumnus-server:latest
```

### Deploy with Docker Compose

Copy the example files from the repository root:

```sh
cp compose.yml.example compose.yml
cp .env.example .env
```

Generate `POSTGRES_PASSWORD`, `ALUMNUS_CURSOR_SECRET`, `ALUMNUS_ADMIN_TOKEN`, and `ALUMNUS_SYNC_GENERATION` once and paste them into `.env`. Keep those values intact across container updates.

```sh
printf 'POSTGRES_PASSWORD=%s\nALUMNUS_CURSOR_SECRET=%s\nALUMNUS_ADMIN_TOKEN=%s\nALUMNUS_SYNC_GENERATION=%s\n' \
  "$(openssl rand -hex 32)" \
  "$(openssl rand -base64 32)" \
  "$(openssl rand -base64 32)" \
  "$(uuidgen)"
```

<details>
<summary>PowerShell secret generator</summary>

```powershell
$rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
$bytes = New-Object byte[] 32
$rng.GetBytes($bytes)
"POSTGRES_PASSWORD=$([BitConverter]::ToString($bytes).Replace('-', ''))"
$rng.GetBytes($bytes)
"ALUMNUS_CURSOR_SECRET=$([Convert]::ToBase64String($bytes))"
$rng.GetBytes($bytes)
"ALUMNUS_ADMIN_TOKEN=$([Convert]::ToBase64String($bytes))"
$rng.Dispose()
"ALUMNUS_SYNC_GENERATION=$([guid]::NewGuid())"
```

</details>

Start PostgreSQL and the sync API (add `--build` if you want to build locally from source instead of pulling from GHCR):

```sh
docker compose up -d
```

Open `http://127.0.0.1:8080/` on the server (or tunnel it with `ssh -L 8080:127.0.0.1:8080 user@server`) and unlock the admin console with `ALUMNUS_ADMIN_TOKEN` to create local users, disable or re-enable accounts, or configure OpenID Connect.

**OIDC users** lists accounts that have used this sync server, identified by issuer and subject. It does not query the provider's user directory. Expand a user to see their teams and roles, or open **Teams** to inspect each team's membership, including archived teams and local members. Both views are read-only. Use **Refresh** to load recent changes.

Publish the API behind an HTTPS reverse proxy, keeping `/` and `/admin/*` restricted to your management network on public hosts:

```caddyfile
sync.example.com {
    reverse_proxy 127.0.0.1:8080
}
```

In the desktop app, open **Cloud sync**, enter `https://sync.example.com`, sign in, and unlock your **Personal Vault** with a recovery passphrase or recovery key.

### Upgrades and compatibility

The desktop app and sync server ship in lockstep under the same `vX.Y.Z` tag. Stable releases publish `:X.Y.Z`, `:X.Y`, and `:latest` to `ghcr.io/neodyland/alumnus-server` (replacing SemVer `+` metadata with `_`), while prereleases publish only `:X.Y.Z-prerelease` without moving `:X.Y` or `:latest`. Air-gapped deployments can also load the `alumnus-server-linux.tar.gz` archive attached to each GitHub Release.

Always update `alumnus-server` before updating desktop clients (`docker compose pull && docker compose up -d`). The record API checks the numeric `Alumnus-Sync-Format` header on each request. Update both the server and desktop clients when a release changes the record format. Incompatible versions stop syncing, and current clients indicate which side needs an update. SQLx migrations are append-only LF files.

<details>
<summary>OpenID Connect (Keycloak, Pocket ID) and Team Vault API</summary>

Register a public native OIDC client with authorization code flow, PKCE `S256`, refresh tokens, and dynamic loopback ports for `http://127.0.0.1:<port>/callback`. Configure the provider to issue RS256 JWT access tokens for a dedicated sync API audience such as `alumnus-sync` using the same `sub` claim as the ID token.

In Keycloak, add `http://127.0.0.1/callback` as a valid redirect URI, enable Standard Flow with PKCE `S256`, and attach an audience mapper for the sync API audience.

In Pocket ID, enable **Public client** and **PKCE**, add `http://127.0.0.1/callback`, create an API under **Administration -> APIs** (for example `https://sync.example.com`), grant **User-delegated access** to the client, and enter the resource URI without a trailing slash in both **Sync API audience** and **API resource** inside the Alumnus console ([callback wildcards](https://pocket-id.org/docs/advanced/callback-url-wildcards), [API setup](https://pocket-id.org/docs/guides/apis)).

Team Vault owners can issue 7-day one-time invite links for `editor` or `viewer` roles, which recipients paste into **Cloud sync**. Shared Team Vault host and group records are readable by the sync server. Owners can manage membership programmatically with `GET /v1/vaults/{vault}/members`, `PUT /v1/vaults/{vault}/members/{member}`, `DELETE /v1/vaults/{vault}/members/{member}`, and `DELETE /v1/vaults/{vault}/invites`. Server administrators can disable users from the console's **Disable / Enable** buttons or via `PUT /admin/users/{id}/disabled` with `{"disabled":true}`.

Under a Team Vault host's **Credentials → Credential storage**, owners and editors can choose **Personal** or **Team Vault**. SSH credentials entered directly in Personal mode remain on the device. Personal Identities remain in each member's own vault and are restored after signing in and unlocking it. Shared usernames, passwords, and software SSH keys are available to all active members when they are online. To enable shared storage, generate 32 random bytes as Base64 with `openssl rand -base64 32` and set `ALUMNUS_TEAM_CREDENTIAL_KEY` on every server instance. The server encrypts shared credentials before writing them to PostgreSQL and decrypts them for authenticated members. Keep the key with your backups in separate, protected secret storage.

Telnet has its own **Credential storage** setting. For synced hosts, the **Personal** option encrypts direct Telnet logins and Identity selections on the client and syncs them through the member's Personal Vault. Local hosts use local credentials and local Identities. Telnet uses the Identity's username and password only. To share a Telnet login, an owner or editor must explicitly select **Team Vault** and enter a separate username and password. The app always asks before sending saved login details because Telnet transmits them in plain text. Update the sync server and all clients before using Telnet sync.

Owners can archive a Team Vault from **Cloud sync** and view or restore it under **Archived Team Vaults**. Archiving hides the vault from regular lists, keeps its saved records available to the owner, and suspends editing and member access. Use `PUT /v1/vaults/{vault}/archive` with `{"archived":true}` or `{"archived":false}` to change the state and `GET /v1/vaults?include_archived=true` to include the caller's archived vaults.

</details>

<details>
<summary>Environment variables, database backups, and PostgreSQL integration tests</summary>

| Variable | Description |
| --- | --- |
| `DATABASE_URL` | PostgreSQL connection URL (add `sslmode=verify-full` and a trusted CA for remote servers) |
| `ALUMNUS_CURSOR_SECRET` | At least 32 random bytes encoded as standard Base64 |
| `ALUMNUS_TEAM_CREDENTIAL_KEY` | Optional shared credential encryption key. Exactly 32 random bytes encoded as standard Base64 |
| `ALUMNUS_SYNC_GENERATION` | UUID shared across all server instances using the same database |
| `ALUMNUS_ADMIN_TOKEN` | Administrator key (at least 32 characters) enabling the web console at `/` |
| `ALUMNUS_ADMIN_CONFIG` | Saved OIDC config file (defaults to `alumnus-oidc.json` or `/var/lib/alumnus/oidc.json` in the container; overrides OIDC env vars) |
| `ALUMNUS_LISTEN` | Bind address (defaults to `127.0.0.1:8080` for the binary and `0.0.0.0:8080` in the container) |
| `ALUMNUS_TRUSTED_PROXY_IP` | Reverse proxy peer IP used to read `X-Forwarded-For` for per-client rate limiting |
| `ALUMNUS_OIDC_ISSUER` | Exact HTTPS issuer URL for access tokens |
| `ALUMNUS_OIDC_AUDIENCE` | Dedicated sync API audience, distinct from the desktop client ID |
| `ALUMNUS_OIDC_CLIENT_ID` | Public desktop OIDC client ID |
| `ALUMNUS_OIDC_JWKS_URL` | Optional HTTPS JWKS URL override (auto-discovered when omitted) |
| `ALUMNUS_OIDC_SCOPES` | Optional space-separated extra scopes |
| `ALUMNUS_OIDC_AUDIENCE_PARAM` | Optional provider-specific `audience` request parameter |
| `ALUMNUS_OIDC_RESOURCE` | Optional RFC 8707 resource URI |
| `RUST_LOG` | Server log filter (defaults to `info`) |
| `ALUMNUS_SERVER_IMAGE` | Optional Docker Compose image override (for example `ghcr.io/neodyland/alumnus-server:0.1.0`) |
| `ALUMNUS_PORT` | Host loopback port mapped by Docker Compose (defaults to `8080`) |

Process and database health checks are exposed at `/health/live` and `/health/ready`.

Back up and restore with matching PostgreSQL major-version tools:

```sh
pg_dump --format=custom --file=alumnus.dump "$DATABASE_URL"

pg_restore --exit-on-error --no-owner --no-privileges \
  --dbname="$RESTORE_DATABASE_URL" alumnus.dump
```

After a restore, assign a freshly generated `ALUMNUS_SYNC_GENERATION` UUID across all server instances before reopening traffic so clients fetch a fresh snapshot and reconcile pending local edits.

Run the PostgreSQL integration suite against a test instance whose role can create temporary databases:

```sh
DATABASE_URL=postgres://postgres:password@127.0.0.1:5432/postgres \
  cargo test --locked -p alumnus-server -- --include-ignored
```

</details>

---

## Security

Alumnus verifies every SSH server's host key before using saved credentials or prompting for secrets. Private keys, saved passphrases, and vault keys are encrypted on the device with wrapping keys stored in the OS credential store (Windows Credential Manager, macOS Keychain, or Linux Secret Service).

Personal Vault hosts, groups, SSH keys, and identities are encrypted client-side before leaving the desktop. On the wire, the server uses Rustls with AWS-LC for OIDC and PostgreSQL TLS (preferring hybrid post-quantum TLS 1.3 `X25519MLKEM768` when supported by the peer), Argon2id for key derivation, and constant-time comparisons for secrets. Untrusted remote filenames and error strings are stripped of terminal control and Unicode BiDi characters before display, and SFTP downloads default to strict local permissions (`0o600` on Unix, Mark-of-the-Web on Windows).

Full architecture and protocol details are documented in [DESIGN.md](DESIGN.md).

---

## Releases & Packaging

Continuous integration runs in [ci.yml](.github/workflows/ci.yml) on branch pushes and pull requests. Tagged releases are handled separately by [release.yml](.github/workflows/release.yml): bump the workspace version in [Cargo.toml](Cargo.toml), push a matching tag such as `v0.1.0`, and GitHub Actions will build and verify all desktop packages, publish the multi-arch container image to GHCR, and create the GitHub Release with `SHA256SUMS`.

To publish an unsigned preview prerelease, set the Actions variable `ALUMNUS_UNSIGNED_PRERELEASE_TAG` to the exact prerelease tag (such as `v0.1.0-beta.1`) before pushing. Keep the Windows Installer `AppId` (`42B21C94-6DE4-4D2B-B7E5-9CC8A5E4A3E4`), macOS bundle ID (`app.alumnus.desktop`), and WebAuthn relying party (`alumnus.neody.land`) unchanged across releases. Every desktop package and server container ships a target-specific `THIRD-PARTY-LICENSES.txt` generated with `cargo-about 0.9.3` and [packaging/licenses.sh](packaging/licenses.sh).

<details>
<summary>Windows SignPath setup, macOS notarization secrets, and local macOS packaging</summary>

Connect the repository to the [SignPath GitHub Actions integration](https://docs.signpath.io/trusted-build-systems/github) and create two ZIP artifact configurations signing the PE file at the archive root: `alumnus.exe` for the application and `alumnus-setup.exe` for the installer, both under a timestamped Authenticode production policy ([configuration examples](https://docs.signpath.io/artifact-configuration/examples)).

| GitHub Actions setting | Value |
| --- | --- |
| Secret `SIGNPATH_API_TOKEN` | Submitter API token authorized for the production policy |
| Variable `SIGNPATH_ORGANIZATION_ID` | SignPath organization ID |
| Variable `SIGNPATH_PROJECT_SLUG` | Alumnus project slug |
| Variable `SIGNPATH_SIGNING_POLICY_SLUG` | Production signing policy slug |
| Variable `SIGNPATH_APPLICATION_CONFIGURATION_SLUG` | Artifact configuration for `alumnus.exe` |
| Variable `SIGNPATH_INSTALLER_CONFIGURATION_SLUG` | Artifact configuration for `alumnus-setup.exe` |

| macOS GitHub Actions secrets | Value |
| --- | --- |
| `MACOS_SIGNING_P12`, `MACOS_SIGNING_PASSWORD`, `MACOS_SIGNING_IDENTITY` | Base64-encoded Developer ID Application `.p12`, password, and signing identity |
| `MACOS_NOTARY_KEY`, `MACOS_NOTARY_KEY_ID`, `MACOS_NOTARY_ISSUER` | Base64-encoded App Store Connect `.p8` key, key ID, and issuer ID |

To package and notarize a macOS release locally on macOS 15+ with a Developer ID Application certificate and an `xcrun notarytool` profile ([Apple notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)):

```sh
rustup target add aarch64-apple-darwin
MACOSX_DEPLOYMENT_TARGET=15.0 cargo build --locked --release \
  --target aarch64-apple-darwin -p alumnus-desktop

ALUMNUS_MACOS_SIGNING_IDENTITY='Developer ID Application: Your Name (TEAMID)' \
ALUMNUS_MACOS_NOTARY_PROFILE=Alumnus \
  bash packaging/macos/bundle.sh 0.1.0 target/aarch64-apple-darwin/release/alumnus dist
```

</details>

## Code signing policy

For Windows releases signed through the foundation, free code signing is provided by SignPath.io, certificate by SignPath Foundation. The application and installer are built by GitHub Actions from the matching Alumnus release tag. The GitHub repository maintainers manage write access and review contributions. Only release approvers authorized by the maintainers in SignPath may approve production signing requests. Repository and SignPath team members use multi-factor authentication. [SignPath Foundation conditions](https://signpath.org/terms)

---

## Translations

The English catalog lives at [crates/alumnus-desktop/locales/en/messages.mf2](crates/alumnus-desktop/locales/en/messages.mf2). Add a language by creating `crates/alumnus-desktop/locales/<locale>/messages.mf2` with a BCP 47 locale tag and matching `@locale` header while preserving message IDs and named arguments. The build validates and embeds all catalogs automatically, falling back to English for untranslated entries.

## License

Dual-licensed under either the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
