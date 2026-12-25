# AI Agents

[Alumnus](../README.md) / AI Agents

## Enable access

Open **AI Agents** in the sidebar, choose **Selected hosts**, **All except
blocked**, or **All SSH hosts**, and confirm **Enable access**. Access starts
disabled. **Selected hosts** is an allowlist; **All except blocked** allows all
current and future SSH hosts except checked hosts, and a blocked host stays
blocked if its address changes. One permission covers all MCP clients and the
CLI on this device. Optionally enable **Manage hosts**
to allow MCP and CLI to create hosts in writable vaults, update authorized
hosts (including moving them between writable vaults when access is not
limited to selected hosts), and delete authorized hosts. Optionally enable
**Manage port forwarding** to allow MCP and CLI to list, add, update and delete
port forwarding rules, and start or stop tunnels for authorized hosts. Both
management permissions are off by default. Keep the desktop open and use the
same Alumnus profile for both processes. Complete host key verification and
any interactive SSH sign-in in **AI Agents** for one-shot operations or in the
shared SSH tab for interactive sessions.

**Anyone who can read the running profile's private bridge file can run
unrestricted commands as the SSH account without further prompts.** This
includes other local programs running as you. Shell commands can modify or
delete files even though the SFTP tools only read data. All-host access includes
future SSH hosts in all available vaults. A selected host needs new approval
after an address or effective port change. Host management is separate: when
enabled, it allows creating hosts in writable vaults, updating or deleting
authorized hosts, and moving an authorized host to another writable vault
(it receives a new host ID). With **Selected hosts**, host updates cannot
change the username, credentials, jump hosts, proxy, group inheritance,
terminal environment, or move the host; use **All except blocked**, **All SSH
hosts**, or reapply the host in Alumnus AI Agents settings before making those
changes. Hosts with SSH disabled stay listed for host management but cannot
start SSH sessions. Port forwarding management is also separate: when enabled, it allows
creating, updating and deleting forwarding rules for authorized hosts in
writable vaults and starting or stopping their agent-started tunnels.
Started tunnels bind their configured address and port and forward traffic
until stopped, AI Agents access is changed or disabled, or Alumnus exits.
Bind local listeners carefully; `0.0.0.0` exposes them to other machines.
Permissions and the last 100 activity
records stay on this device. Activity contains the tool, host ID, time and result.
Keep secrets out of CLI arguments, shell history and agent transcripts.

## Connect a client

Under **Connect an agent**, select **MCP config**, **Codex**, **Claude Code**
or **CLI**. Use the copy icon in the upper-right corner of the preview.
Merge the JSON into your MCP client configuration or run the displayed
command in your shell. On Windows, use PowerShell. Run the Claude Code
command in the project where you want to register Alumnus. The CLI tab
shows a command that lists the allowed hosts.

The desktop accepts local IPC only. The server needs no network port or sync
server upgrade.

## One-shot commands and file access

| MCP tool | CLI equivalent |
| --- | --- |
| `hosts_list` | `alumnus agents hosts [query]` |
| `ssh_exec` | `alumnus agents exec HOST_ID 'uname -a'` |
| `sftp_list` | `alumnus agents ls HOST_ID /var/log [offset]` |
| `sftp_read` | `alumnus agents read HOST_ID /etc/os-release [offset [limit]] [--base64]` |
| `hosts_add` | `alumnus agents add-host ADDRESS [PROFILE_OPTIONS]` |
| `hosts_update` | `alumnus agents update-host HOST_ID [--address ADDRESS] [PROFILE_OPTIONS]` |
| `hosts_delete` | `alumnus agents delete-host HOST_ID` |
| `forwarding_list` | `alumnus agents forwarding [query]` |
| `forwarding_add` | `alumnus agents add-forwarding HOST_ID --listen-port PORT [--name NAME] [--mode local\|remote\|dynamic] [--listen-address ADDRESS] [--destination-host HOST --destination-port PORT]` |
| `forwarding_update` | `alumnus agents update-forwarding RULE_ID [--host HOST_ID] [--name NAME] [--mode MODE] [--listen-address ADDRESS] [--listen-port PORT] [--destination-host HOST] [--destination-port PORT]` |
| `forwarding_delete` | `alumnus agents delete-forwarding RULE_ID` |
| `forwarding_start` | `alumnus agents start-forwarding RULE_ID` |
| `forwarding_stop` | `alumnus agents stop-forwarding RULE_ID` |

`hosts_add` defaults to the writable default vault. Pass `library` as `local`,
a connection UUID, or `connection-uuid/team-uuid` to choose a cloud or team
vault. Both add and update accept the GUI profile fields: display name,
username, port, group ID, tags, backspace mode, SSH and Telnet, terminal
encoding and theme, startup snippet, environment variables, Mosh, proxy
settings, jump hosts, inheritance flags, and an existing keychain `key_id`.
Update only changes supplied fields; pass `null` for nullable fields to clear
them, an empty list to clear tags or environment variables, and `null` for
`jump_hosts` to inherit (an empty list sets a direct route). `startup_snippet`
uses `null` to clear. Pass a different `library` to move the host; moving
assigns a new host ID. `hosts_list` includes writable `libraries`, `groups`,
`snippets`, and keychain `keys` when host management is enabled so IDs can be
discovered. SSH passwords, Telnet credentials, and agent forwarding settings
are not exposed through the agent API. Authenticated proxy settings can be
stored as profile metadata; configure the proxy login in Alumnus. Run
`alumnus agents update-host --help` for the corresponding CLI flags and
`none`/`inherit` clear values.

## Port forwarding over MCP

With **Manage port forwarding** enabled, MCP and CLI can manage rules only
for SSH hosts that are authorized in **AI Agents** and writable in their
vault. `forwarding_add` creates a rule in the same vault as the selected host.
`mode` is `local`, `remote` or `dynamic` (SOCKS5); local and remote rules
require a destination host and port, while dynamic rules forbid a destination.
The default listen address is `127.0.0.1`; use `listen_address` deliberately.
`forwarding_update` changes only supplied fields, can switch an authorized
rule to another authorized host in the same vault, and switching to `dynamic`
clears its destination. Deleting or changing the endpoint or host of a rule
stops its active tunnel.

`forwarding_start` opens the tunnel and returns the rule with a `status` of
`starting`, `active`, `awaiting_user`, `failed` or `stopped`. If user sign-in
or host key verification is required, complete it in the **Port Forwarding**
tab and poll `forwarding_list` until the status becomes `active`. Each rule
entry includes its rule `id`, `host` ID, mode, listen and destination fields,
and current status. `forwarding_stop` stops a tunnel started by agents and
leaves the rule saved; tunnels started manually in Alumnus are left alone.
Disabling AI Agents, changing access, or closing Alumnus stops tunnels
started by agents. Remote forwarding uses ports opened on the SSH server;
follow the target server's security policy and avoid exposing unintended
listeners.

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

## Interactive SSH over MCP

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
