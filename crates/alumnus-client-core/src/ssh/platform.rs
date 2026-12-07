use std::{
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
    time::Duration,
};

use russh::{ChannelMsg, client};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time,
};

use super::HostVerifier;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_OUTPUT: usize = 8 * 1024;
const UNIX_PROBE: &str = concat!(
    r#"/bin/sh -c 'os=$(uname -s) || exit; printf "Alumnus-OS: %s\n" "$os"; "#,
    r#"if [ "$os" = Linux ]; then if [ -r /etc/os-release ]; then cat /etc/os-release; "#,
    "elif [ -r /usr/lib/os-release ]; then cat /usr/lib/os-release; fi; fi'",
);
const WINDOWS_PROBE: &str = "cmd.exe /d /c ver";
const ROUTER_OS_PROBE: &str = ":put [/system resource get platform]";

#[derive(Clone, Copy)]
pub enum OsProbe {
    Unix,
    Windows,
    RouterOs,
}

impl OsProbe {
    pub const ALL: [Self; 3] = [Self::Unix, Self::Windows, Self::RouterOs];

    pub fn command(self) -> &'static str {
        match self {
            Self::Unix => UNIX_PROBE,
            Self::Windows => WINDOWS_PROBE,
            Self::RouterOs => ROUTER_OS_PROBE,
        }
    }

    fn parse(self, output: &[u8]) -> Option<RemotePlatform> {
        match self {
            Self::Unix => unix_platform(output),
            Self::Windows => windows_platform(output),
            Self::RouterOs => std::str::from_utf8(output)
                .ok()?
                .lines()
                .any(|line| line.trim() == "MikroTik")
                .then_some(RemotePlatform::RouterOs),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemotePlatform {
    Linux,
    Debian,
    Ubuntu,
    RaspberryPi,
    Alpine,
    Arch,
    Fedora,
    RedHat,
    Suse,
    NixOs,
    OpenWrt,
    Windows,
    MacOs,
    FreeBsd,
    Bsd,
    RouterOs,
}

pub(super) async fn detect(session: &client::Handle<HostVerifier>) -> Option<RemotePlatform> {
    for os in OsProbe::ALL {
        let output = probe(session, os.command()).await?;
        if let Some(platform) = os.parse(&output) {
            return Some(platform);
        }
    }
    None
}

async fn probe(session: &client::Handle<HostVerifier>, command: &str) -> Option<Vec<u8>> {
    let mut channel = time::timeout(PROBE_TIMEOUT, session.channel_open_session())
        .await
        .ok()?
        .ok()?;
    let mut closed = false;
    let result = time::timeout(PROBE_TIMEOUT, async {
        channel.exec(true, command).await.ok()?;
        let mut output = Vec::new();
        let mut success = false;
        let mut failed = false;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Success => success = true,
                ChannelMsg::Failure => return None,
                ChannelMsg::ExitStatus { exit_status } => failed = exit_status != 0,
                ChannelMsg::Data { data } => {
                    if output.len() + data.len() > MAX_OUTPUT {
                        return None;
                    }
                    output.extend_from_slice(&data);
                }
                ChannelMsg::Close => {
                    closed = true;
                    break;
                }
                _ => {}
            }
        }
        success.then_some(if failed { Vec::new() } else { output })
    })
    .await
    .ok()
    .flatten();
    if !closed {
        let _ = time::timeout(Duration::from_millis(100), channel.close()).await;
    }
    result
}

fn unix_platform(output: &[u8]) -> Option<RemotePlatform> {
    use RemotePlatform::*;

    let mut lines = std::str::from_utf8(output).ok()?.lines();
    let kernel = lines.find_map(|line| line.strip_prefix("Alumnus-OS: "))?;
    let platform = match kernel {
        "Linux" => {
            let id = lines
                .find_map(|line| line.strip_prefix("ID="))
                .map(|id| id.trim().trim_matches(['"', '\'']));
            match id {
                Some("debian") => Debian,
                Some("ubuntu") => Ubuntu,
                Some("raspbian") => RaspberryPi,
                Some("alpine") => Alpine,
                Some("arch") => Arch,
                Some("fedora") => Fedora,
                Some("rhel") => RedHat,
                Some("suse" | "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "sles") => {
                    Suse
                }
                Some("nixos") => NixOs,
                Some("openwrt") => OpenWrt,
                _ => Linux,
            }
        }
        "Darwin" => MacOs,
        "FreeBSD" => FreeBsd,
        "OpenBSD" | "NetBSD" | "DragonFly" => Bsd,
        name if name.starts_with("CYGWIN")
            || name.starts_with("MSYS")
            || name.starts_with("MINGW") =>
        {
            Windows
        }
        _ => return None,
    };
    Some(platform)
}

fn windows_platform(output: &[u8]) -> Option<RemotePlatform> {
    std::str::from_utf8(output)
        .ok()?
        .lines()
        .any(|line| line.trim_start().starts_with("Microsoft Windows ["))
        .then_some(RemotePlatform::Windows)
}

fn identification_hint(line: &[u8]) -> Option<RemotePlatform> {
    let (_, software) = std::str::from_utf8(line)
        .ok()?
        .trim_end()
        .strip_prefix("SSH-")?
        .split_once('-')?;
    let product = software.split_ascii_whitespace().next()?;
    if product.starts_with("OpenSSH_for_Windows") {
        return Some(RemotePlatform::Windows);
    }
    if product.eq_ignore_ascii_case("ROSSSH") || product.eq_ignore_ascii_case("RouterOS") {
        return Some(RemotePlatform::RouterOs);
    }
    if product.starts_with("OpenSSH_") {
        let package = software.split_ascii_whitespace().nth(1)?;
        if package.starts_with("Ubuntu-") {
            return Some(RemotePlatform::Ubuntu);
        }
        if package.starts_with("Debian-") {
            return Some(RemotePlatform::Debian);
        }
    }
    None
}

pub(super) type PlatformHint = Arc<OnceLock<Option<RemotePlatform>>>;

pub(super) struct ObservedIdentification<T> {
    stream: T,
    hint: PlatformHint,
    line: Vec<u8>,
    remaining: usize,
}

impl<T> ObservedIdentification<T> {
    pub(super) fn new(stream: T, hint: PlatformHint) -> Self {
        Self {
            stream,
            hint,
            line: Vec::with_capacity(256),
            remaining: 4096,
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for ObservedIdentification<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let start = buffer.filled().len();
        let read = Pin::new(&mut self.stream).poll_read(cx, buffer);
        if matches!(read, Poll::Ready(Ok(()))) && self.hint.get().is_none() {
            for &byte in &buffer.filled()[start..] {
                if self.remaining == 0 {
                    let _ = self.hint.set(None);
                    break;
                }
                self.remaining -= 1;
                if byte == b'\n' {
                    if self.line.starts_with(b"SSH-") {
                        let _ = self.hint.set(identification_hint(&self.line));
                        break;
                    }
                    self.line.clear();
                } else {
                    self.line.push(byte);
                }
            }
        }
        read
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for ObservedIdentification<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_distribution_id_and_recognizes_non_linux_kernels() {
        assert_eq!(
            unix_platform(b"Welcome\nAlumnus-OS: Linux\nID=\"ubuntu\"\nID_LIKE=debian\n"),
            Some(RemotePlatform::Ubuntu)
        );
        assert_eq!(
            unix_platform(b"Alumnus-OS: Linux\nID=unknown\nID_LIKE=debian\n"),
            Some(RemotePlatform::Linux)
        );
        assert_eq!(
            unix_platform(b"Alumnus-OS: Darwin\n"),
            Some(RemotePlatform::MacOs)
        );
        assert_eq!(unix_platform(b"ID=ubuntu\n"), None);
    }

    #[test]
    fn recognizes_platform_information_in_the_ssh_identification() {
        assert_eq!(
            identification_hint(b"SSH-2.0-ROSSSH\r"),
            Some(RemotePlatform::RouterOs)
        );
        assert_eq!(
            identification_hint(b"SSH-2.0-OpenSSH_for_Windows_9.5\r"),
            Some(RemotePlatform::Windows)
        );
        assert_eq!(
            identification_hint(b"SSH-2.0-OpenSSH_9.6p1 Ubuntu-3ubuntu13.9\r"),
            Some(RemotePlatform::Ubuntu)
        );
        assert_eq!(identification_hint(b"SSH-2.0-OpenSSH_9.6p1\r"), None);
    }
}
