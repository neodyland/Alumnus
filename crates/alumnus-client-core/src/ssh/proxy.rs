use std::{io, net::IpAddr};

use alumnus_sync_protocol::{
    ProxyKind, ProxySettings, host_port, unbracket_host, valid_proxy_host,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite,
        AsyncWriteExt as _, BufReader,
    },
    net::TcpStream,
};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::Target;
use crate::{
    credentials,
    store::{Store, StoreError, canonical_host},
};

const HTTP_HEADER_LIMIT: usize = 16 * 1024;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyCredentials {
    pub username: String,
    pub password: Zeroizing<String>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyLogin {
    Direct(ProxyCredentials),
    Identity(Uuid),
}

impl ProxyLogin {
    pub fn lookup_id(scope: &str, profile: Uuid, settings: &ProxySettings) -> String {
        let kind = match settings.kind {
            ProxyKind::Http => "http",
            ProxyKind::Socks5 => "socks5",
        };
        let digest = credentials::identifier(&[
            scope,
            &profile.to_string(),
            kind,
            &canonical_host(unbracket_host(&settings.host)),
            &settings.port.to_string(),
        ]);
        format!("proxy-{digest}")
    }

    pub fn load(id: &str) -> Result<Option<Self>, credentials::CredentialError> {
        credentials::get_optional(credentials::PROFILE_CREDENTIALS, id)?
            .map(|value| serde_json::from_str(value.as_str()).map_err(Into::into))
            .transpose()
    }

    pub async fn save_for_connection(
        store: &Store,
        connection: Option<Uuid>,
        id: String,
        login: Option<Self>,
    ) -> Result<(), StoreError> {
        store
            .write_ssh_secret(
                connection,
                crate::credentials::SshSecret::Profile,
                id,
                move |id| Self::save(id, login.as_ref()).is_ok(),
            )
            .await
    }

    pub fn save(id: &str, login: Option<&Self>) -> Result<(), credentials::CredentialError> {
        if let Some(login) = login {
            let value = Zeroizing::new(serde_json::to_string(login)?);
            credentials::set(credentials::PROFILE_CREDENTIALS, id, value.as_str())?;
        } else {
            credentials::forget(credentials::PROFILE_CREDENTIALS, id)?;
        }
        Ok(())
    }
}

impl ProxyCredentials {
    pub fn valid_for(&self, kind: ProxyKind) -> bool {
        Self::valid_fields(kind, &self.username, self.password.as_str())
    }

    pub fn valid_fields(kind: ProxyKind, username: &str, password: &str) -> bool {
        !username.is_empty()
            && username.len() <= 255
            && password.len() <= 255
            && !username.chars().any(char::is_control)
            && !password.chars().any(char::is_control)
            && match kind {
                ProxyKind::Http => !username.contains(':'),
                ProxyKind::Socks5 => !password.is_empty(),
            }
    }
}

pub struct Proxy {
    pub settings: ProxySettings,
    pub credentials: Option<ProxyCredentials>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The proxy endpoint or destination is invalid")]
    InvalidEndpoint,
    #[error("The proxy credentials are missing or invalid")]
    Credentials,
    #[error("The proxy rejected authentication")]
    Authentication,
    #[error("The proxy rejected the connection")]
    Rejected,
    #[error("The proxy returned an invalid response")]
    InvalidResponse,
    #[error("The proxy connection timed out")]
    Timeout,
    #[error("The proxy connection failed")]
    Io(#[from] io::Error),
}

impl Proxy {
    pub(super) fn validate(&self, target: &Target) -> Result<(), Error> {
        if !self.settings.is_valid() || !valid_proxy_host(&target.host) || target.port == 0 {
            return Err(Error::InvalidEndpoint);
        }
        let credentials = self.credentials.as_ref();
        if credentials.is_none() && self.settings.requires_authentication
            || credentials.is_some_and(|credentials| !credentials.valid_for(self.settings.kind))
        {
            return Err(Error::Credentials);
        }
        Ok(())
    }

    pub(super) async fn socket(&self) -> Result<TcpStream, Error> {
        Ok(TcpStream::connect((unbracket_host(&self.settings.host), self.settings.port)).await?)
    }

    pub(super) async fn tunnel<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        target: &Target,
        stream: S,
    ) -> Result<BufReader<S>, Error> {
        let mut stream = BufReader::new(stream);
        let credentials = self.credentials.as_ref();
        match self.settings.kind {
            ProxyKind::Http => http_connect(&mut stream, target, credentials).await?,
            ProxyKind::Socks5 => socks5_connect(&mut stream, target, credentials).await?,
        }
        Ok(stream)
    }
}

async fn http_connect(
    stream: &mut (impl AsyncBufRead + AsyncWrite + Unpin),
    target: &Target,
    credentials: Option<&ProxyCredentials>,
) -> Result<(), Error> {
    let authority = host_port(&target.host, target.port);
    let mut request = Zeroizing::new(format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n"
    ));
    if let Some(credentials) = credentials {
        let login = Zeroizing::new(format!(
            "{}:{}",
            credentials.username,
            credentials.password.as_str()
        ));
        request.push_str("Proxy-Authorization: Basic ");
        STANDARD.encode_string(login.as_bytes(), &mut request);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;

    let mut remaining = HTTP_HEADER_LIMIT;
    loop {
        let response = read_http_header(stream, &mut remaining).await?;
        let line = response
            .split(|&byte| byte == b'\r')
            .next()
            .unwrap_or_default();
        let mut fields = line.split(|&byte| byte == b' ');
        if !matches!(fields.next(), Some(b"HTTP/1.0" | b"HTTP/1.1")) {
            return Err(Error::InvalidResponse);
        }
        let status = fields.next().filter(|status| status.len() == 3);
        match status {
            Some([b'1', second, third]) if second.is_ascii_digit() && third.is_ascii_digit() => {}
            Some([b'2', second, third]) if second.is_ascii_digit() && third.is_ascii_digit() => {
                return Ok(());
            }
            Some(b"407") => return Err(Error::Authentication),
            Some(status) if status.iter().all(u8::is_ascii_digit) => return Err(Error::Rejected),
            _ => return Err(Error::InvalidResponse),
        }
    }
}

async fn read_http_header(
    stream: &mut (impl AsyncBufRead + Unpin),
    remaining: &mut usize,
) -> Result<Vec<u8>, Error> {
    let mut header = Vec::new();
    while *remaining > 0 {
        let buffer = stream.fill_buf().await?;
        let available = &buffer[..buffer.len().min(*remaining)];
        if available.is_empty() {
            break;
        }
        let start = header.len();
        header.extend_from_slice(available);
        let suffix = start.saturating_sub(3);
        let end = header[suffix..]
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .map(|index| suffix + index + 4);
        // The same buffered stream carries the following SSH identification.
        let count = end.map_or(available.len(), |end| end - start);
        stream.consume(count);
        *remaining -= count;
        if let Some(end) = end {
            header.truncate(end);
            return Ok(header);
        }
    }
    Err(Error::InvalidResponse)
}

async fn socks5_connect(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    target: &Target,
    credentials: Option<&ProxyCredentials>,
) -> Result<(), Error> {
    let method = if credentials.is_some() { 2 } else { 0 };
    stream.write_all(&[5, 1, method]).await?;
    let mut negotiation = [0; 2];
    stream.read_exact(&mut negotiation).await?;
    match negotiation {
        [5, selected] if selected == method => {}
        [5, _] => return Err(Error::Authentication),
        _ => return Err(Error::InvalidResponse),
    }
    if let Some(credentials) = credentials {
        let mut auth = Zeroizing::new(vec![1, credentials.username.len() as u8]);
        auth.extend_from_slice(credentials.username.as_bytes());
        auth.push(credentials.password.len() as u8);
        auth.extend_from_slice(credentials.password.as_bytes());
        stream.write_all(&auth).await?;
        stream.read_exact(&mut negotiation).await?;
        match negotiation {
            [1, 0] => {}
            [1, _] => return Err(Error::Authentication),
            _ => return Err(Error::InvalidResponse),
        }
    }

    let mut request = vec![5, 1, 0];
    let host = unbracket_host(&target.host);
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            request.push(1);
            request.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            request.push(4);
            request.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            request.extend_from_slice(&[3, host.len() as u8]);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&target.port.to_be_bytes());
    stream.write_all(&request).await?;

    let mut reply = [0; 4];
    stream.read_exact(&mut reply).await?;
    let address_kind = match reply {
        [5, 0, 0, kind] => kind,
        [5, _, 0, _] => return Err(Error::Rejected),
        _ => return Err(Error::InvalidResponse),
    };
    let length = match address_kind {
        1 => 4,
        3 => {
            let length = stream.read_u8().await?;
            if length == 0 {
                return Err(Error::InvalidResponse);
            }
            usize::from(length)
        }
        4 => 16,
        _ => return Err(Error::InvalidResponse),
    };
    let mut bound = [0; 257];
    stream.read_exact(&mut bound[..length + 2]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    const BANNER: &[u8] = b"SSH-2.0-test\r\n";

    fn fixture(kind: ProxyKind, port: u16) -> Proxy {
        Proxy {
            settings: ProxySettings {
                kind,
                host: "127.0.0.1".into(),
                port,
                requires_authentication: true,
            },
            credentials: Some(ProxyCredentials {
                username: "fixture".into(),
                password: Zeroizing::new("test-password".into()),
            }),
        }
    }

    #[tokio::test]
    async fn http_connect_preserves_an_early_ssh_banner() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = fixture(ProxyKind::Http, listener.local_addr().unwrap().port());
        let target = Target {
            host: "2001:db8::2".into(),
            port: 22,
            username: "ssh-fixture".into(),
        };
        let (result, ()) = tokio::join!(
            async {
                proxy.validate(&target).unwrap();
                let mut tunnel = proxy
                    .tunnel(&target, proxy.socket().await.unwrap())
                    .await
                    .unwrap();
                let mut banner = [0; BANNER.len()];
                tunnel.read_exact(&mut banner).await.map(|_| banner)
            },
            async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut remaining = HTTP_HEADER_LIMIT;
                let request = read_http_header(&mut socket, &mut remaining).await.unwrap();
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("CONNECT [2001:db8::2]:22 HTTP/1.1\r\n"));
                let credentials = STANDARD.encode("fixture:test-password");
                assert!(request.contains(&format!("Proxy-Authorization: Basic {credentials}\r\n")));
                socket.write_all(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 Connection established\r\n\r\nSSH-2.0-test\r\n").await.unwrap();
            }
        );
        assert_eq!(result.unwrap(), BANNER);
    }

    #[tokio::test]
    async fn socks5_authenticates_and_passes_the_destination_name_to_the_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = fixture(ProxyKind::Socks5, listener.local_addr().unwrap().port());
        let target = Target {
            host: "ssh.example.test".into(),
            port: 2222,
            username: "ssh-fixture".into(),
        };
        let (result, ()) = tokio::join!(
            async {
                proxy.validate(&target).unwrap();
                let mut tunnel = proxy
                    .tunnel(&target, proxy.socket().await.unwrap())
                    .await
                    .unwrap();
                let mut banner = [0; BANNER.len()];
                tunnel.read_exact(&mut banner).await.map(|_| banner)
            },
            async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut methods = [0; 3];
                socket.read_exact(&mut methods).await.unwrap();
                assert_eq!(methods, [5, 1, 2]);
                socket.write_all(&[5, 2]).await.unwrap();

                let expected = b"\x01\x07fixture\x0dtest-password";
                let mut auth = [0; 23];
                socket.read_exact(&mut auth).await.unwrap();
                assert_eq!(&auth, expected);
                socket.write_all(&[1, 0]).await.unwrap();

                let mut header = [0; 5];
                socket.read_exact(&mut header).await.unwrap();
                assert_eq!(header, [5, 1, 0, 3, 16]);
                let mut name = [0; 16];
                socket.read_exact(&mut name).await.unwrap();
                assert_eq!(&name, b"ssh.example.test");
                assert_eq!(socket.read_u16().await.unwrap(), 2222);
                socket
                    .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 22])
                    .await
                    .unwrap();
                socket.write_all(BANNER).await.unwrap();
            }
        );
        assert_eq!(result.unwrap(), BANNER);
    }
}
