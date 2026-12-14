use russh::{Channel, ChannelMsg, client, keys::PublicKey};
use tokio::time;

use super::Error;

const MAX_SCRIPT_BYTES: usize = 16 * 1024;
const MAX_OUTPUT_BYTES: usize = 2048;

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
    channel: &mut Channel<client::Msg>,
    export: KeyExport,
) -> Result<(), Error> {
    let command = export.command()?;
    time::timeout(std::time::Duration::from_secs(30), async {
        channel.exec(true, command).await?;
        let mut output = Vec::new();
        let mut accepted = false;
        let mut status = None;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Success => accepted = true,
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
        if accepted && status == Some(0) {
            return Ok(());
        }
        let diagnostic = String::from_utf8_lossy(&output)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .flat_map(|line| {
                line.trim()
                    .chars()
                    .filter(|char| !char.is_control())
                    .chain([' '])
            })
            .collect::<String>();
        Err(Error::KeyExport(diagnostic.trim().to_owned()))
    })
    .await
    .map_err(|_| Error::Timeout)?
}
