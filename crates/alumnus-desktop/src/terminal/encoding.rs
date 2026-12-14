use alumnus_sync_protocol::TerminalEncoding;
use encoding_rs::{CoderResult, Decoder, EncoderResult, Encoding};
use oem_cp::{Cp437, Cp737};

pub(crate) const ENCODINGS: [TerminalEncoding; 10] = [
    TerminalEncoding::Utf8,
    TerminalEncoding::Big5,
    TerminalEncoding::Cp437,
    TerminalEncoding::Cp737,
    TerminalEncoding::EucJp,
    TerminalEncoding::EucKr,
    TerminalEncoding::Gb18030,
    TerminalEncoding::ShiftJis,
    TerminalEncoding::Windows1251,
    TerminalEncoding::Windows1252,
];

pub(crate) fn label(encoding: TerminalEncoding) -> &'static str {
    match encoding {
        TerminalEncoding::Utf8 => "UTF-8",
        TerminalEncoding::Big5 => "Big5 (HKSCS)",
        TerminalEncoding::Cp437 => "CP437",
        TerminalEncoding::Cp737 => "CP737",
        TerminalEncoding::EucJp => "EUC-JP",
        TerminalEncoding::EucKr => "EUC-KR",
        TerminalEncoding::Gb18030 => "GB18030",
        TerminalEncoding::ShiftJis => "Shift_JIS",
        TerminalEncoding::Windows1251 => "Windows-1251",
        TerminalEncoding::Windows1252 => "Windows-1252",
    }
}

fn legacy_encoding(encoding: TerminalEncoding) -> Option<&'static Encoding> {
    Some(match encoding {
        TerminalEncoding::Big5 => encoding_rs::BIG5,
        TerminalEncoding::EucJp => encoding_rs::EUC_JP,
        TerminalEncoding::EucKr => encoding_rs::EUC_KR,
        TerminalEncoding::Gb18030 => encoding_rs::GB18030,
        TerminalEncoding::ShiftJis => encoding_rs::SHIFT_JIS,
        TerminalEncoding::Windows1251 => encoding_rs::WINDOWS_1251,
        TerminalEncoding::Windows1252 => encoding_rs::WINDOWS_1252,
        TerminalEncoding::Utf8 | TerminalEncoding::Cp437 | TerminalEncoding::Cp737 => return None,
    })
}

pub(super) struct TerminalCodec {
    encoding: TerminalEncoding,
    decoder: Option<Decoder>,
    decoded: String,
}

impl TerminalCodec {
    pub(super) fn new(encoding: TerminalEncoding) -> Self {
        Self {
            encoding,
            decoder: legacy_encoding(encoding).map(Encoding::new_decoder_without_bom_handling),
            decoded: String::new(),
        }
    }

    pub(super) fn decode<'a>(&'a mut self, bytes: &'a [u8]) -> &'a [u8] {
        self.decode_chunk(bytes, false)
    }

    pub(super) fn reset(&mut self) {
        *self = Self::new(self.encoding);
    }

    pub(super) fn finish(&mut self) -> &[u8] {
        self.decode_chunk(&[], true)
    }

    fn decode_chunk<'a>(&'a mut self, bytes: &'a [u8], last: bool) -> &'a [u8] {
        self.decoded.clear();
        if let Some(decoder) = &mut self.decoder {
            self.decoded.reserve(
                decoder
                    .max_utf8_buffer_length(bytes.len())
                    .expect("SSH output chunk fits in a UTF-8 buffer"),
            );
            let (result, read, _) = decoder.decode_to_string(bytes, &mut self.decoded, last);
            debug_assert_eq!(result, CoderResult::InputEmpty);
            debug_assert_eq!(read, bytes.len());
        } else {
            match self.encoding {
                TerminalEncoding::Utf8 => return bytes,
                TerminalEncoding::Cp437 => self
                    .decoded
                    .extend(bytes.iter().map(|&b| char::from(Cp437(b)))),
                TerminalEncoding::Cp737 => self
                    .decoded
                    .extend(bytes.iter().map(|&b| char::from(Cp737(b)))),
                _ => unreachable!("legacy encodings have a streaming decoder"),
            }
        }
        self.decoded.as_bytes()
    }

    pub(super) fn encode(&self, text: &str) -> Option<Vec<u8>> {
        if self.encoding == TerminalEncoding::Utf8 || text.is_ascii() {
            return Some(text.as_bytes().to_vec());
        }
        match self.encoding {
            TerminalEncoding::Cp437 => text
                .chars()
                .map(|c| Cp437::try_from(c).ok().map(u8::from))
                .collect(),
            TerminalEncoding::Cp737 => text
                .chars()
                .map(|c| Cp737::try_from(c).ok().map(u8::from))
                .collect(),
            encoding => {
                let mut encoder = legacy_encoding(encoding)?.new_encoder();
                let mut bytes = Vec::with_capacity(
                    encoder.max_buffer_length_from_utf8_without_replacement(text.len())?,
                );
                let (result, read) =
                    encoder.encode_from_utf8_to_vec_without_replacement(text, &mut bytes, true);
                (result == EncoderResult::InputEmpty && read == text.len()).then_some(bytes)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_split_shift_jis_and_preserves_ansi_sequences() {
        let mut codec = TerminalCodec::new(TerminalEncoding::ShiftJis);
        assert_eq!(codec.decode(b"\x1b[31m\x82"), b"\x1b[31m");
        assert_eq!(codec.decode(b"\xa0\x1b[0m"), "あ\x1b[0m".as_bytes());
        assert_eq!(codec.encode("\x1bあ\r"), Some(b"\x1b\x82\xa0\r".to_vec()));
        assert!(codec.decode(b"\x82").is_empty());
        assert_eq!(codec.finish(), "�".as_bytes());
    }

    #[test]
    fn encodes_oem_characters_without_replacing_unmappable_input() {
        let mut codec = TerminalCodec::new(TerminalEncoding::Cp437);
        assert_eq!(codec.decode(b"\x1b[0m\x82\r\n"), "\x1b[0mé\r\n".as_bytes());
        assert_eq!(codec.encode("é"), Some(vec![0x82]));
        assert_eq!(codec.encode("é😀"), None);
        assert_eq!(
            TerminalCodec::new(TerminalEncoding::Big5).encode("😀"),
            None
        );
    }
}
