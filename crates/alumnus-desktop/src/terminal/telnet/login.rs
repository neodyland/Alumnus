use crate::terminal::encoding::TerminalCodec;
use alumnus_client_core::credentials::ProfileCredentials;
use alumnus_sync_protocol::TerminalEncoding;
use zeroize::Zeroizing;

#[derive(Clone, Default)]
pub(crate) struct Login {
    username: Option<Zeroizing<Vec<u8>>>,
    password: Option<Zeroizing<Vec<u8>>>,
    line: Vec<u8>,
    escape: bool,
    csi: bool,
}

impl Login {
    pub(crate) fn new(value: &ProfileCredentials, encoding: TerminalEncoding) -> Option<Self> {
        let codec = TerminalCodec::new(encoding);
        let encode = |s: &str| {
            if s.len() > 4096 || s.chars().any(char::is_control) {
                return None;
            }
            let mut data = Zeroizing::new(codec.encode(s)?);
            data.push(b'\r');
            Some(data)
        };
        let mut login = Self::default();
        if let Some(user) = &value.username {
            login.username = Some(encode(user)?);
        }
        if let Some(password) = &value.password {
            login.password = Some(encode(password)?);
        }
        Some(login)
    }

    pub(super) fn finished(&self) -> bool {
        self.username.is_none() && self.password.is_none()
    }

    pub(super) fn answer(&mut self, bytes: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        for &byte in bytes {
            if self.escape {
                self.escape = false;
                self.csi = byte == b'[';
            } else if self.csi {
                self.csi = !(0x40..=0x7e).contains(&byte);
            } else if byte == 27 {
                self.escape = true;
            } else if matches!(byte, b'\r' | b'\n') {
                self.line.clear();
            } else if self.line.len() < 512 {
                self.line.push(byte.to_ascii_lowercase());
            }
        }
        let line = self.line.trim_ascii_end();
        let ends_with = |word: &[u8]| {
            line.strip_suffix(word).is_some_and(|prefix| {
                prefix.is_empty() || prefix.last().is_some_and(u8::is_ascii_whitespace)
            })
        };
        if line.eq_ignore_ascii_case(b"last login:") {
            self.username = None;
            self.password = None;
            return None;
        }
        if ends_with(b"login:")
            || ends_with(b"username:")
            || ends_with(b"user name:")
            || ends_with(b"user:")
        {
            self.line.clear();
            let username = self.username.take();
            if username.is_none() {
                self.password = None;
            }
            return username;
        }
        if self.username.is_none() && line.trim_ascii_start() == b"password:" {
            self.line.clear();
            return self.password.take();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_once_in_order_and_never_as_a_second_username() {
        let mut login = Login::new(
            &ProfileCredentials {
                username: Some("user".into()),
                password: Some(Zeroizing::new("abc".into())),
                ..Default::default()
            },
            TerminalEncoding::Utf8,
        )
        .unwrap();
        assert!(login.answer(b"Password: ").is_none());
        assert!(login.answer(b"\r\nrouter \x1b[32mLog").is_none());
        assert_eq!(login.answer(b"in:\x1b[0m ").unwrap().as_slice(), b"user\r");
        let mut retry = login.clone();
        assert!(login.answer(b"New password: ").is_none());
        assert!(retry.answer(b"Login: ").is_none());
        assert!(retry.answer(b"Password: ").is_none());
        assert_eq!(
            login.answer(b"\r\nPassword: ").unwrap().as_slice(),
            b"abc\r"
        );
        assert!(login.answer(b"\r\nPassword: ").is_none());
    }
}
