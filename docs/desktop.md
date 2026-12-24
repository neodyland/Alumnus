# Desktop guide

[Alumnus](../README.md) / Desktop guide

[Connections and keys](#connections-and-keys) · [Terminal controls](#terminal-controls) · [Session logs](#session-logs) · [Linux setup](#linux-setup)

## Connections and keys

### Windows Hello, Touch ID, and FIDO2

Windows Hello and FIDO2 are enabled by default on Windows, and Touch ID is enabled by default on macOS. Pass `--no-default-features` with `--features windows-hello`, `--features fido2`, or `--features touch-id` to build a single authenticator feature.

On macOS, choose **Touch ID** in **Keychain** to generate a hardware-backed ECDSA P-256 SSH key in the Secure Enclave protected by Touch ID (with Apple Watch or macOS login password fallback), then run **Export to host** to install the public key.

On Windows, choose **FIDO2** in **Keychain** to create an OpenSSH WebAuthn ECDSA security key through the Windows passkey picker, then run **Export to host** to install the public key. Third-party Windows passkey providers may appear only for executables with a trusted Authenticode signature. New keys register under relying party `alumnus.neody.land`, while existing `alumnus.localhost` keys remain supported.

### Export a public key to Windows OpenSSH

**Export to host** uses Windows PowerShell and the default OpenSSH paths on
detected Windows hosts. Standard users get a key in `%USERPROFILE%\.ssh\authorized_keys`.
Members of the Administrators group must confirm each export to
`%ProgramData%\ssh\administrators_authorized_keys`. This file can grant access
to every administrator account on that host. Close the prompt to cancel.

Alumnus checks the file permissions and keeps existing key restrictions.
For custom `AuthorizedKeysFile` settings, install the key manually.

### Save hosts you connect to from search

Turn on **Add hosts to your vault when you connect from search** in **Settings → General →
Terminal settings**, or on the connection screen. When you type an address such as
`ops@host.test` and the shell opens, Alumnus adds the host to your default storage location.
A host with the same address, port, and username is not added twice.

### Host chaining

Open a host's details, expand **Show more**, and select **Host Chaining** to add up to 8 jump hosts from the same storage location. Alumnus verifies host keys and authenticates independently at each hop, and each intermediate server must allow SSH TCP forwarding.

### Sign in with a local SSH agent

In the **Public Key** tab, choose **Load keys from ssh-agent**, select a key by its
SHA-256 fingerprint, and click **Continue**. The local agent signs the request and
keeps the private key. This selection applies only to the current authentication
step. Agent forwarding has its own permission and remains unchanged. Alumnus uses
`SSH_AUTH_SOCK` or, on Windows, the default OpenSSH named pipe when the variable is unset.

### Mosh

Enable **Show more -> Mosh** on a host with `mosh-client` on your desktop `PATH` (for Windows, see [mosh-rs](https://github.com/Arunjay4213/mosh-rs)) and `mosh-server` installed on the destination. Mosh authenticates over SSH and then communicates over direct UDP (typically ports `60000-61000`) using UTF-8 ([Mosh documentation](https://mosh.org/)).

### SFTP file editing

Opening a remote file creates a local working copy. When you save changes in an external editor, the bottom bar prompts you to confirm **UPLOAD** and replaces the remote file atomically (requires the server's `posix-rename@openssh.com` extension).

### Known Hosts and migrations

Open **Known Hosts** to inspect trusted keys, import OpenSSH `known_hosts` files (matching hashed entries against saved addresses), clear keys to force re-verification, or right-click an entry and choose **Convert to Host**. The desktop applies numbered SQLite migrations on startup; if an incompatible development database fails to migrate, set `ALUMNUS_DATA_DIR` to a fresh directory.

## Terminal controls

Search the active screen and scrollback with `Ctrl+Shift+F` (`Cmd+F` on macOS). Toggle case sensitivity or regular expressions, move between matches with `Enter` and `Shift+Enter`, and press `Esc` to close.

### Shell and color settings

In **Settings → General → Local Terminal Path**, enter an executable name on your
`PATH` (such as `pwsh.exe`) or a full path without arguments. Press Enter to save.
Clear the field to use the default shell. Changes apply to new local terminals.

In **Settings → General → Terminal settings**, set **SSH color support (COLORTERM)** to
`truecolor` or `24bit` to advertise RGB color support on new SSH connections. The default
is **Don't send**. A host or group environment variable takes precedence. If the server
ignores this request, check its SSH environment policy or set `COLORTERM` in the remote shell.

### Mouse and selection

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

On Windows, `Ctrl+C` copies when text is selected and otherwise interrupts the running
command, and `Ctrl+V` pastes. `Ctrl+Shift+C` and `Ctrl+Shift+V` also work. To send
`Ctrl+C` or `Ctrl+V` to the shell every time, set your own Copy or Paste shortcut.

### Terminal modes and rendering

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

### Shell integration

Shell integration works when the shell emits the corresponding escape sequences.
OSC 0 and 2 append a title to the original tab name. OSC 7 shows the reported working
directory in the terminal footer. OSC 133 marks commands and their output. Use the
footer arrows to move between commands and **Select command output** to highlight the
output for copying. The footer shows the exit code when the shell reports one.
These values come from the terminal session and are cleared on disconnect.

### Links and clipboard

Ctrl-click a plain HTTP or HTTPS URL or an underlined OSC 8 link (Cmd-click on macOS)
to review the destination before opening it. URLs can wrap across terminal rows.
Only HTTP and HTTPS links without embedded credentials are allowed.

To let terminal applications copy text to your system clipboard, enable **Allow the focused
terminal to copy text to the clipboard (OSC 52)** in **Settings → General → Terminal settings**.
This permission is off by default and applies to the focused terminal in the active window.
Only enable it for trusted workloads. Clipboard reads through OSC 52 are always blocked.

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

## Data protection

Alumnus encrypts private keys, saved passphrases, and vault keys on the device.
The wrapping keys live in Windows Credential Manager, macOS Keychain, or Linux Secret Service.

Alumnus strips terminal control and Unicode bidirectional control characters from
remote filenames and error strings before displaying them. SFTP downloads use
`0o600` permissions on Unix and Mark-of-the-Web on Windows by default.

## Linux setup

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
