// Copyright 2025 Sergey Golovin
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::fmt::Write;

use super::Decoder;

#[derive(Default)]
pub struct Text {
    carry: Vec<u8>,
}

impl Decoder for Text {
    fn decode(&mut self, data: &[u8], out: &mut String) {
        self.carry.extend_from_slice(data);
        let mut start = 0;

        loop {
            match std::str::from_utf8(&self.carry[start..]) {
                Ok(valid) => {
                    out.push_str(valid);
                    self.carry.clear();
                    return;
                }
                Err(error) => {
                    let valid_end = start + error.valid_up_to();
                    out.push_str(std::str::from_utf8(&self.carry[start..valid_end]).unwrap());
                    if let Some(len) = error.error_len() {
                        for byte in &self.carry[valid_end..valid_end + len] {
                            write!(out, "\\x{byte:02X}").unwrap();
                        }
                        start = valid_end + len;
                    } else {
                        self.carry.drain(..valid_end);
                        return;
                    }
                }
            }
        }
    }

    fn flush(&mut self, out: &mut String) {
        for byte in &self.carry {
            write!(out, "\\x{byte:02X}").unwrap();
        }
        self.carry.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_ascii_and_ansi_through() {
        let mut decoder = Text::default();
        let mut out = String::new();
        decoder.decode(b"Hello\r\n\x1b[31mred\x1b[0m", &mut out);
        assert_eq!(out, "Hello\r\n\x1b[31mred\x1b[0m");
    }

    #[test]
    fn joins_split_utf8_character() {
        let mut decoder = Text::default();
        let mut out = String::new();
        decoder.decode(b"\xe2", &mut out);
        assert!(out.is_empty());
        decoder.decode(b"\x82\xac", &mut out);
        assert_eq!(out, "€");
    }

    #[test]
    fn escapes_invalid_bytes() {
        let mut decoder = Text::default();
        let mut out = String::new();
        decoder.decode(b"a\xffb", &mut out);
        assert_eq!(out, "a\\xFFb");
    }

    #[test]
    fn handles_new_data_after_incomplete_sequence() {
        let mut decoder = Text::default();
        let mut out = String::new();
        decoder.decode(b"\xe2", &mut out);
        decoder.decode(b"x", &mut out);
        assert_eq!(out, "\\xE2x");
    }

    #[test]
    fn flushes_incomplete_sequence() {
        let mut decoder = Text::default();
        let mut out = String::new();
        decoder.decode(b"\xe2\x82", &mut out);
        decoder.flush(&mut out);
        assert_eq!(out, "\\xE2\\x82");
    }

    #[test]
    fn joins_four_byte_character_split_three_ways() {
        let mut decoder = Text::default();
        let mut out = String::new();
        for chunk in [&b"\xF0"[..], b"\x9F", b"\x98\x80"] {
            decoder.decode(chunk, &mut out);
        }
        assert_eq!(out, "\u{1F600}");
    }

    #[test]
    fn escapes_overlong_and_surrogate_bytes() {
        let mut decoder = Text::default();
        let mut out = String::new();
        decoder.decode(b"\xC0\x80\xED\xA0\x80", &mut out);
        assert_eq!(out, "\\xC0\\x80\\xED\\xA0\\x80");
    }
}
