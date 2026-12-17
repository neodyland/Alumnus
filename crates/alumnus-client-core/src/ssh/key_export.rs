use base64::{Engine as _, engine::general_purpose::STANDARD};
use russh::{ChannelMsg, client, keys::PublicKey};
use tokio::{
    sync::{mpsc, oneshot},
    time,
};

use super::{Error, Event, HostVerifier, RemotePlatform, deliver};

const MAX_SCRIPT_BYTES: usize = 16 * 1024;
const MAX_OUTPUT_BYTES: usize = 2048;
const POWERSHELL: &str = "powershell.exe -NoLogo -NoProfile -NonInteractive -Command -";
const WINDOWS_INSTALL: &str = include_str!("key_export.ps1");
const WINDOWS_PROBE: &str = r#"& {
$ErrorActionPreference = 'Stop'
$groups = [Security.Principal.WindowsIdentity]::GetCurrent().Groups
if (!$groups) { throw 'Cannot determine Windows group membership.' }
if ($groups.Value -contains 'S-1-5-32-544') { 'ALUMNUS_ADMIN' } else { 'ALUMNUS_USER' }
}

"#;

pub const DEFAULT_DIRECTORY: &str = ".ssh";
pub const DEFAULT_FILENAME: &str = "authorized_keys";
pub const DEFAULT_SCRIPT: &str = r#"set -eu
umask 077
case "$1" in
  /*) directory=$1 ;;
  "~") directory=$HOME ;;
  "~/"*) directory=$HOME/"${1#\~/}" ;;
  *) directory=$HOME/"$1" ;;
esac
file=$directory/$2

if [ -L "$directory" ] || [ -L "$file" ]; then
  printf '%s\n' 'The selected path is a symbolic link.' >&2
  exit 1
fi
mkdir -p "$directory"
if [ -e "$file" ] && [ ! -f "$file" ]; then
  printf '%s\n' 'The destination is not a regular file.' >&2
  exit 1
fi

if [ -f "$file" ]; then
  key_type=${3%% *}
  key_blob=${3#* }
  key_blob=${key_blob%% *}
  present=$(awk -v alg="$key_type" -v blob="$key_blob" '
    /^[[:space:]]*(#|$)/ { next }
    $1 == alg && $2 == blob { found = 1; next }
    {
      # An option list is one token, with spaces permitted inside quoted values.
      sub(/^[[:space:]]*/, "", $0)
      if (sub(/^([^[:space:]"\\]|"([^"\\]|\\.)*")+[[:space:]]+/, "", $0) &&
          $1 == alg && $2 == blob) found = 1
    }
    END { print found + 0 }
  ' "$file")
  if [ "$present" = 1 ]; then
    exit 0
  fi
  if [ -s "$file" ] && [ -n "$(tail -c 1 "$file")" ]; then
    printf '\n' >> "$file"
  fi
fi
printf '%s\n' "$3" >> "$file""#;

#[derive(Clone)]
pub struct KeyExport {
    pub directory: String,
    pub filename: String,
    pub public_key: String,
    pub script: String,
}

impl KeyExport {
    pub fn validate(&self) -> Result<(), Error> {
        let acceptable = |value: &str, limit| {
            !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
        };
        if !acceptable(&self.directory, 4096)
            || !acceptable(&self.filename, 255)
            || self.filename.contains(['/', '\\'])
            || matches!(self.filename.as_str(), "." | "..")
            || !acceptable(&self.public_key, 64 * 1024)
            || PublicKey::from_openssh(&self.public_key).is_err()
            || self.script.trim().is_empty()
            || self.script.len() > MAX_SCRIPT_BYTES
            || self.script.contains('\0')
        {
            return Err(Error::InvalidKeyExport);
        }
        Ok(())
    }

    fn command(&self) -> Result<String, Error> {
        self.validate()?;
        Ok(format!(
            "/bin/sh -c {} sh {} {} {}",
            shell_quote(&self.script),
            shell_quote(&self.directory),
            shell_quote(&self.filename),
            shell_quote(&self.public_key),
        ))
    }
}

pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(super) async fn install(
    session: &client::Handle<HostVerifier>,
    export: KeyExport,
    platform: Option<RemotePlatform>,
    events: &mpsc::Sender<Event>,
) -> Result<(), Error> {
    if platform != Some(RemotePlatform::Windows) {
        return execute(session, &export.command()?, None).await.map(|_| ());
    }
    export.validate()?;
    if export.directory != DEFAULT_DIRECTORY
        || export.filename != DEFAULT_FILENAME
        || export.script != DEFAULT_SCRIPT
    {
        return Err(Error::KeyExport(
            "Windows OpenSSH requires the default export settings.".into(),
        ));
    }
    let probe = execute(session, POWERSHELL, Some(WINDOWS_PROBE.into())).await?;
    let admin = match probe.as_str() {
        "ALUMNUS_USER" => false,
        "ALUMNUS_ADMIN" => {
            let (answer, decision) = oneshot::channel();
            deliver(events, Event::ConfirmAdministratorKeyExport { answer }).await?;
            if !decision.await.unwrap_or(false) {
                return Err(Error::Cancelled);
            }
            true
        }
        _ => {
            return Err(Error::KeyExport(
                "Could not verify the Windows account type.".into(),
            ));
        }
    };
    let script = windows_script(&export.public_key, admin);
    let result = execute(session, POWERSHELL, Some(script)).await?;
    if result != "ALUMNUS_OK" {
        return Err(Error::KeyExport(
            "Windows did not confirm the public key registration.".into(),
        ));
    }
    Ok(())
}

fn windows_script(public_key: &str, admin: bool) -> String {
    // Keep key comments out of shell syntax and send only ASCII over stdin.
    let body = WINDOWS_INSTALL
        .replace("__ADMIN__", if admin { "$true" } else { "$false" })
        .replace("__KEY__", &STANDARD.encode(public_key));
    // PowerShell -Command - requires an empty line after a multiline statement.
    format!("{}\n\n", body.trim_end())
}

async fn execute(
    session: &client::Handle<HostVerifier>,
    command: &str,
    mut stdin: Option<String>,
) -> Result<String, Error> {
    time::timeout(std::time::Duration::from_secs(30), async {
        let mut channel = session.channel_open_session().await?;
        channel.exec(true, command).await?;
        let mut output = Vec::new();
        let mut accepted = false;
        let mut status = None;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Success => {
                    accepted = true;
                    if let Some(input) = stdin.take() {
                        channel.data_bytes(input.into_bytes()).await?;
                        channel.eof().await?;
                    }
                }
                ChannelMsg::Failure => break,
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::ExtendedData { data, .. } | ChannelMsg::Data { data } => {
                    output.extend_from_slice(
                        &data[..data.len().min(MAX_OUTPUT_BYTES - output.len())],
                    );
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        let message = diagnostic(&output);
        if accepted && status == Some(0) {
            Ok(message)
        } else {
            Err(Error::KeyExport(message))
        }
    })
    .await
    .map_err(|_| Error::Timeout)?
}

fn diagnostic(output: &[u8]) -> String {
    // Japanese cmd.exe can emit CP932 even for a UTF-8 SSH session.
    let encoding = if encoding_rs::Encoding::for_bom(output).is_some()
        || std::str::from_utf8(output).is_ok()
    {
        encoding_rs::UTF_8
    } else {
        encoding_rs::SHIFT_JIS
    };
    let (decoded, _, errors) = encoding.decode(output);
    let decoded = if errors {
        String::from_utf8_lossy(output)
    } else {
        decoded
    };
    decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.chars()
                .filter(|ch| !ch.is_control())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_powershell_appends_once_and_respects_restricted_keys() {
        use std::{
            fs,
            io::Write,
            process::{Command, Stdio},
        };
        let root = tempfile::tempdir().unwrap();
        let invoke = |script: &str| {
            let mut process = Command::new("powershell.exe")
                .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "-"])
                .env("ALUMNUS_TEST_ROOT", root.path())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            process
                .stdin
                .take()
                .unwrap()
                .write_all(script.as_bytes())
                .unwrap();
            let output = process.wait_with_output().unwrap();
            assert!(output.status.success(), "{}", diagnostic(&output.stderr));
            diagnostic(&output.stdout)
        };
        assert!(matches!(
            invoke(WINDOWS_PROBE).as_str(),
            "ALUMNUS_ADMIN" | "ALUMNUS_USER"
        ));
        // Exercise the per-user path even when the CI service is an administrator.
        let key = "ssh-ed25519 AAAAtest 日本語 ' $env:USERNAME";
        let script = windows_script(key, false)
            .replace("$env:USERPROFILE", "$env:ALUMNUS_TEST_ROOT")
            .replace("$env:ProgramData", "$env:ALUMNUS_TEST_ROOT")
            .replace("$identity.Groups.Value -contains $admins.Value", "$false");
        assert!(script.is_ascii());
        assert_eq!(invoke(&script), "ALUMNUS_OK");
        let file = root.path().join(".ssh/authorized_keys");
        assert_eq!(fs::read_to_string(&file).unwrap(), format!("{key}\n"));
        let original = "# ssh-ed25519 AAAAtest\nssh-ed25519 AAAAother";
        fs::write(&file, original).unwrap();
        assert_eq!(invoke(&script), "ALUMNUS_OK");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("{original}\n{key}\n")
        );
        let restricted = r#"command="echo hello",no-pty ssh-ed25519 AAAAtest original"#;
        fs::write(&file, restricted).unwrap();
        assert_eq!(invoke(&script), "ALUMNUS_OK");
        assert_eq!(fs::read_to_string(&file).unwrap(), restricted);

        // Use a SID that an unprivileged test process can assign as owner.
        let shared = windows_script(key, true)
            .replace("$env:USERPROFILE", "$env:ALUMNUS_TEST_ROOT")
            .replace("$env:ProgramData", "$env:ALUMNUS_TEST_ROOT")
            .replace("$identity.Groups.Value -contains $admins.Value", "$true")
            .replace(
                "[Security.Principal.SecurityIdentifier]::new('S-1-5-32-544')",
                "$identity.User",
            );
        assert_eq!(invoke(&shared), "ALUMNUS_OK");
        let shared_file = root.path().join("ssh/administrators_authorized_keys");
        assert_eq!(fs::read_to_string(shared_file).unwrap(), format!("{key}\n"));
        assert_eq!(fs::read_to_string(file).unwrap(), restricted);
    }

    #[test]
    fn key_export_diagnostics_preserve_japanese_and_strip_control_characters() {
        let message = "指定されたパスが見つかりません。";
        let (cp932, _, _) = encoding_rs::SHIFT_JIS.encode(message);
        assert_eq!(diagnostic(&cp932), message);
        assert_eq!(diagnostic(message.as_bytes()), message);
        assert_eq!(diagnostic(b" denied\r\n\n  test\x07 "), "denied test");
    }
}
