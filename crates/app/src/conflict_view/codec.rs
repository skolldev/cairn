//! A file's bytes as text to edit, and back again without a difference.

/// How the lines of the file end, which the editor doesn't show and must not change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Lf,
    CrLf,
    /// Some lines end one way and some the other: each `\r` stays in the text.
    Mixed,
}

/// Turns the versions of one file into text and the text into the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Codec {
    ending: Ending,
    /// Bytes that are no UTF-8 are characters from here on, which no file has.
    stand_ins: u32,
}

/// The end of the two planes whose characters mean nothing to anyone.
const STAND_INS: [u32; 2] = [0x10_ff00, 0xf_ff00];

impl Codec {
    /// One that suits all these versions. `None` if there is none, which takes a file made for it.
    pub fn new(versions: &[&[u8]]) -> Option<Self> {
        let (mut lf, mut crlf, mut odd) = (false, false, false);
        for version in versions {
            for (at, _) in version.iter().enumerate().filter(|(_, b)| **b == b'\n') {
                match at.checked_sub(1).map(|before| version[before]) {
                    Some(b'\r') => {
                        crlf = true;
                        odd |= at >= 2 && version[at - 2] == b'\r';
                    }
                    _ => lf = true,
                }
            }
        }
        let ending = match (lf, crlf) {
            _ if odd => Ending::Mixed,
            (_, false) => Ending::Lf,
            (false, true) => Ending::CrLf,
            (true, true) => Ending::Mixed,
        };
        let free = |from: &u32| {
            let taken = |c: char| (*from..from + 0x100).contains(&u32::from(c));
            let mut chunks = versions.iter().flat_map(|version| version.utf8_chunks());
            !chunks.any(|chunk| chunk.valid().chars().any(taken))
        };
        Some(Self {
            ending,
            stand_ins: STAND_INS.into_iter().find(free)?,
        })
    }

    pub fn decode(&self, bytes: &[u8]) -> String {
        let mut text = String::with_capacity(bytes.len());
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            text.extend(chunk.invalid().iter().map(|byte| {
                char::from_u32(self.stand_ins + u32::from(*byte)).expect("a character of its plane")
            }));
        }
        match self.ending {
            Ending::CrLf => text.replace("\r\n", "\n"),
            _ => text,
        }
    }

    pub fn encode(&self, text: &str) -> Vec<u8> {
        // Text pasted from elsewhere brings its own line endings.
        let text = match self.ending {
            Ending::Mixed => text.to_owned(),
            Ending::Lf => text.replace("\r\n", "\n"),
            Ending::CrLf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
        };
        let stand_ins = self.stand_ins..self.stand_ins + 0x100;
        let mut bytes = Vec::with_capacity(text.len());
        let mut done = 0;
        for (at, c) in text.char_indices() {
            if stand_ins.contains(&u32::from(c)) {
                bytes.extend_from_slice(&text.as_bytes()[done..at]);
                bytes.push((u32::from(c) - self.stand_ins) as u8);
                done = at + c.len_utf8();
            }
        }
        bytes.extend_from_slice(&text.as_bytes()[done..]);
        bytes
    }

    /// How the lines end, where it is worth saying.
    pub fn ending(&self) -> Option<&'static str> {
        match self.ending {
            Ending::Lf => None,
            Ending::CrLf => Some("CRLF"),
            Ending::Mixed => Some("Mixed line endings"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_comes_back() {
        let all: Vec<u8> = (0..=255).collect();
        for file in [
            &b"a\nb\n"[..],
            b"a\r\nb\r\n",
            b"a\r\nb\nc",
            b"a\r\r\nb\r\n",
            b"caf\xe9\r\n\xff\xfe\r\n",
            b"\r\r",
            b"",
            &all,
            "\u{10ff41}\u{10ffff}\n".as_bytes(),
        ] {
            let codec = Codec::new(&[file]).unwrap();
            assert_eq!(codec.encode(&codec.decode(file)), file);
        }
    }

    #[test]
    fn a_line_the_user_types_ends_as_the_others_do() {
        let codec = Codec::new(&[b"a\r\n", b"b\r\n"]).unwrap();
        assert_eq!(codec.decode(b"a\r\nb"), "a\nb");
        assert_eq!(codec.encode("a\nnew\r\nb\n"), b"a\r\nnew\r\nb\r\n");
        let codec = Codec::new(&[b"a\n"]).unwrap();
        assert_eq!(codec.encode("a\npasted\r\n"), b"a\npasted\n");
    }
}
