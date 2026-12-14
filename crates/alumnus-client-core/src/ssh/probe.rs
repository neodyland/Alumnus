use std::io::ErrorKind;

use super::{Error, RemotePlatform, proxy};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Reached(Option<RemotePlatform>),
    Unreachable,
    /// A jump host on the route was unreachable, so the destination itself was never tried.
    JumpHostUnreachable,
    NeedsSignIn,
    NeedsVerification,
    Failed,
}

impl Outcome {
    pub fn from_error(error: &Error) -> Self {
        if is_network_failure(error) {
            return Self::Unreachable;
        }
        match error {
            Error::HostKeyChanged { .. } | Error::HostKeyDeclined => Self::NeedsVerification,
            Error::Proxy(proxy::Error::Credentials | proxy::Error::Authentication) => {
                Self::NeedsSignIn
            }
            _ => Self::Failed,
        }
    }

    /// This outcome for a probe that stopped while connecting through a jump host.
    pub fn on_jump_host(self) -> Self {
        match self {
            Self::Unreachable => Self::JumpHostUnreachable,
            outcome => outcome,
        }
    }
}

pub fn is_network_failure(error: &Error) -> bool {
    match error {
        Error::AddressResolution(_)
        | Error::Timeout
        | Error::Proxy(proxy::Error::Timeout | proxy::Error::Rejected)
        | Error::Ssh(russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)) => {
            true
        }
        Error::Io(error)
        | Error::Proxy(proxy::Error::Io(error))
        | Error::Ssh(russh::Error::IO(error)) => matches!(
            error.kind(),
            ErrorKind::ConnectionRefused
                | ErrorKind::TimedOut
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkUnreachable
                | ErrorKind::AddrNotAvailable
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::HostKey;

    fn io(kind: ErrorKind) -> std::io::Error {
        std::io::Error::from(kind)
    }

    fn host_key() -> Box<HostKey> {
        let key =
            russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
                .unwrap();
        Box::new(HostKey::from_public_key(key.public_key()).unwrap())
    }

    #[test]
    fn connection_errors_map_to_probe_outcomes() {
        let cases = [
            (
                Error::AddressResolution(io(ErrorKind::NotFound)),
                Outcome::Unreachable,
            ),
            (
                Error::Io(io(ErrorKind::ConnectionRefused)),
                Outcome::Unreachable,
            ),
            (Error::Io(io(ErrorKind::TimedOut)), Outcome::Unreachable),
            (
                Error::Io(io(ErrorKind::HostUnreachable)),
                Outcome::Unreachable,
            ),
            (
                Error::Io(io(ErrorKind::NetworkUnreachable)),
                Outcome::Unreachable,
            ),
            (
                Error::Io(io(ErrorKind::AddrNotAvailable)),
                Outcome::Unreachable,
            ),
            (Error::Timeout, Outcome::Unreachable),
            (Error::Proxy(proxy::Error::Timeout), Outcome::Unreachable),
            (Error::Proxy(proxy::Error::Rejected), Outcome::Unreachable),
            (
                Error::Proxy(proxy::Error::Io(io(ErrorKind::ConnectionRefused))),
                Outcome::Unreachable,
            ),
            (
                Error::Ssh(russh::Error::ChannelOpenFailure(
                    russh::ChannelOpenFailure::ConnectFailed,
                )),
                Outcome::Unreachable,
            ),
            (
                Error::Ssh(russh::Error::IO(io(ErrorKind::NetworkUnreachable))),
                Outcome::Unreachable,
            ),
            (Error::Io(io(ErrorKind::ConnectionReset)), Outcome::Failed),
            (Error::Ssh(russh::Error::Disconnect), Outcome::Failed),
            (
                Error::Proxy(proxy::Error::Io(io(ErrorKind::PermissionDenied))),
                Outcome::Failed,
            ),
            (
                Error::HostKeyChanged {
                    saved: host_key(),
                    presented: host_key(),
                },
                Outcome::NeedsVerification,
            ),
            (Error::HostKeyDeclined, Outcome::NeedsVerification),
            (
                Error::Proxy(proxy::Error::Credentials),
                Outcome::NeedsSignIn,
            ),
            (
                Error::Proxy(proxy::Error::Authentication),
                Outcome::NeedsSignIn,
            ),
            (Error::UnsupportedAuthentication, Outcome::Failed),
            (Error::MissingJumpHost, Outcome::Failed),
            (Error::Cancelled, Outcome::Failed),
        ];
        for (error, expected) in cases {
            assert_eq!(Outcome::from_error(&error), expected, "{error:?}");
        }
    }

    #[test]
    fn only_an_unreachable_jump_host_changes_the_outcome() {
        let outcomes = [
            Outcome::Unreachable,
            Outcome::NeedsSignIn,
            Outcome::NeedsVerification,
            Outcome::Failed,
            Outcome::Reached(None),
        ]
        .map(Outcome::on_jump_host);
        assert_eq!(
            outcomes,
            [
                Outcome::JumpHostUnreachable,
                Outcome::NeedsSignIn,
                Outcome::NeedsVerification,
                Outcome::Failed,
                Outcome::Reached(None),
            ]
        );
    }
}
