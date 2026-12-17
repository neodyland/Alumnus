use alumnus_client_core::ssh::{TerminalSize, TerminalType};

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

const BINARY: u8 = 0;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

#[derive(Default, Clone, Copy)]
enum State {
    #[default]
    Data,
    Command,
    Option(u8),
    Sub,
    SubEscape,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Off,
    Requested,
    On,
}

#[derive(Default)]
pub(super) struct Codec {
    state: State,
    local: [Mode; 32],
    remote: [Mode; 32],
    // Only TTYPE SEND has a payload we need. Discard arbitrarily long subnegotiations.
    sub: [u8; 2],
    len: usize,
    cr: bool,
    terminal: TerminalType,
    size: Option<TerminalSize>,
}

impl Codec {
    pub(super) fn start(&mut self, terminal: TerminalType) -> Vec<u8> {
        self.terminal = terminal;
        let mut bytes = Vec::new();
        for option in [TTYPE, NAWS, SGA] {
            self.local[option as usize] = Mode::Requested;
            bytes.extend([IAC, WILL, option]);
        }
        for option in [SGA, ECHO] {
            self.remote[option as usize] = Mode::Requested;
            bytes.extend([IAC, DO, option]);
        }
        bytes
    }

    pub(super) fn receive(&mut self, data: &[u8], output: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &b in data {
            self.state = match self.state {
                State::Data if b == IAC => State::Command,
                State::Data => {
                    if !(self.cr && b == 0) {
                        output.push(b);
                    }
                    self.cr = b == b'\r' && self.remote[BINARY as usize] != Mode::On;
                    State::Data
                }
                State::Command => match b {
                    IAC => {
                        self.cr = false;
                        output.push(IAC);
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Option(b),
                    SB => {
                        self.len = 0;
                        State::Sub
                    }
                    _ => State::Data,
                },
                State::Option(verb) => {
                    self.negotiate(verb, b, reply);
                    State::Data
                }
                State::Sub if b == IAC => State::SubEscape,
                State::SubEscape if b == SE => {
                    if self.len == 2
                        && self.sub == [TTYPE, 1]
                        && self.local[TTYPE as usize] == Mode::On
                    {
                        reply.extend([IAC, SB, TTYPE, 0]);
                        reply.extend(self.terminal.as_str().bytes());
                        reply.extend([IAC, SE]);
                    }
                    State::Data
                }
                State::Sub | State::SubEscape => {
                    if let Some(slot) = self.sub.get_mut(self.len) {
                        *slot = b;
                    }
                    self.len = (self.len + 1).min(3);
                    State::Sub
                }
            };
        }
    }

    fn negotiate(&mut self, verb: u8, option: u8, reply: &mut Vec<u8>) {
        let (modes, supported, yes, no) = if matches!(verb, DO | DONT) {
            (
                &mut self.local,
                matches!(option, BINARY | SGA | TTYPE | NAWS),
                WILL,
                WONT,
            )
        } else {
            (
                &mut self.remote,
                matches!(option, BINARY | SGA | ECHO),
                DO,
                DONT,
            )
        };
        if !supported {
            if matches!(verb, DO | WILL) {
                reply.extend([IAC, no, option]);
            }
            return;
        }
        let mode = &mut modes[option as usize];
        if matches!(verb, DONT | WONT) {
            if *mode == Mode::On {
                reply.extend([IAC, no, option]);
            }
            *mode = Mode::Off;
        } else if *mode != Mode::On {
            if *mode == Mode::Off {
                reply.extend([IAC, yes, option]);
            }
            *mode = Mode::On;
            if option == NAWS {
                self.resize(self.size.unwrap_or(crate::terminal::START_SIZE), reply);
            }
        }
    }

    pub(super) fn resize(&mut self, size: TerminalSize, reply: &mut Vec<u8>) {
        self.size = Some(size);
        if self.local[NAWS as usize] == Mode::On {
            reply.extend([IAC, SB, NAWS]);
            for value in [size.columns, size.rows] {
                for byte in (value.min(u16::MAX.into()) as u16).to_be_bytes() {
                    escape(byte, reply);
                }
            }
            reply.extend([IAC, SE]);
        }
    }

    pub(super) fn input(&self, data: &[u8], bytes: &mut Vec<u8>) {
        let mut iter = data.iter().copied().peekable();
        while let Some(b) = iter.next() {
            if self.local[BINARY as usize] != Mode::On && b == b'\r' {
                bytes.extend(b"\r\n");
                iter.next_if_eq(&b'\n');
            } else {
                escape(b, bytes);
            }
        }
    }
}

fn escape(b: u8, bytes: &mut Vec<u8>) {
    bytes.push(b);
    if b == IAC {
        bytes.push(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_negotiation_separates_terminal_bytes_and_escapes_naws() {
        let mut codec = Codec::default();
        codec.start(TerminalType::Vt100);
        let mut output = vec![];
        let mut reply = vec![];
        codec.resize(
            TerminalSize {
                columns: 255,
                ..crate::terminal::START_SIZE
            },
            &mut reply,
        );
        for b in [
            b'a', IAC, DO, NAWS, IAC, DO, NAWS, IAC, DO, TTYPE, IAC, SB, TTYPE, 1, IAC, SE, IAC,
            IAC, b'\r', 0, b'b',
        ] {
            codec.receive(&[b], &mut output, &mut reply);
        }
        assert_eq!(output, [b'a', 255, b'\r', b'b']);
        assert_eq!(
            reply,
            b"\xff\xfa\x1f\x00\xff\xff\x00\x18\xff\xf0\xff\xfa\x18\x00vt100\xff\xf0"
        );
    }

    #[test]
    fn refuses_unsupported_options_and_preserves_binary_input() {
        let mut codec = Codec::default();
        let mut bytes = vec![];
        codec.input(b"a\r\nb\r\xff", &mut bytes);
        assert_eq!(bytes, b"a\r\nb\r\n\xff\xff");
        bytes.clear();
        codec.receive(
            &[IAC, WILL, 99, IAC, DO, 255, IAC, DO, BINARY],
            &mut vec![],
            &mut bytes,
        );
        assert_eq!(bytes, [IAC, DONT, 99, IAC, WONT, 255, IAC, WILL, BINARY]);
        bytes.clear();
        codec.input(b"\r\xff", &mut bytes);
        assert_eq!(bytes, b"\r\xff\xff");
    }
}
