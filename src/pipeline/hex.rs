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
pub struct Hex {
    row: Vec<u8>,
    offset: u64,
}

impl Hex {
    fn cell(out: &mut String, byte: Option<u8>, index: usize) {
        if let Some(byte) = byte {
            write!(out, "{byte:02x} ").unwrap();
        } else {
            out.push_str("   ");
        }
        if index == 7 {
            out.push(' ');
        }
    }

    fn emit(&mut self, out: &mut String) {
        for index in self.row.len()..16 {
            Self::cell(out, None, index);
        }
        out.push_str(" |");
        for &byte in &self.row {
            out.push(if (0x20..=0x7e).contains(&byte) {
                byte as char
            } else {
                '.'
            });
        }
        out.push_str("|\r\n");
        self.offset += self.row.len() as u64;
        self.row.clear();
    }
}

impl Decoder for Hex {
    fn decode(&mut self, data: &[u8], out: &mut String) {
        for &byte in data {
            if self.row.is_empty() {
                write!(out, "{:08x}  ", self.offset).unwrap();
            }
            Self::cell(out, Some(byte), self.row.len());
            self.row.push(byte);
            if self.row.len() == 16 {
                self.emit(out);
            }
        }
    }

    fn flush(&mut self, _out: &mut String) {}

    fn finish(&mut self, out: &mut String) {
        if !self.row.is_empty() {
            self.emit(out);
        }
    }

    fn resume(&mut self, out: &mut String) {
        if !self.row.is_empty() {
            write!(out, "{:08x}  ", self.offset).unwrap();
            for (index, &byte) in self.row.iter().enumerate() {
                Self::cell(out, Some(byte), index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_full_row() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.decode(b"Hello\r\n\x00\x01\x02\x03\x04\x05\x06\x07\x08", &mut out);
        assert_eq!(
            out,
            "00000000  48 65 6c 6c 6f 0d 0a 00  01 02 03 04 05 06 07 08  |Hello...........|\r\n"
        );
    }

    #[test]
    fn decodes_byte_by_byte_like_one_chunk() {
        let data = b"Hello\r\n\x00\x01\x02\x03\x04\x05\x06\x07\x08abcd";
        let mut together = Hex::default();
        let mut together_out = String::new();
        together.decode(data, &mut together_out);

        let mut separate = Hex::default();
        let mut separate_out = String::new();
        for byte in data {
            separate.decode(&[*byte], &mut separate_out);
        }

        assert_eq!(separate_out, together_out);
    }

    #[test]
    fn finish_completes_partial_row() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.decode(b"abc", &mut out);
        decoder.finish(&mut out);
        let full =
            "00000000  00 00 00 00 00 00 00 00  00 00 00 00 00 00 00 00  |................|\r\n";
        assert_eq!(out.find('|'), full.find('|'));
        assert!(out.ends_with("\r\n"));

        out.clear();
        decoder.finish(&mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn continues_offset_after_finish() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.decode(&[0; 20], &mut out);
        decoder.finish(&mut out);
        out.clear();
        decoder.decode(&[0; 16], &mut out);
        assert!(out.starts_with("00000014  "));
    }

    #[test]
    fn resumes_partial_row() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.decode(b"abc", &mut out);
        out.clear();
        decoder.resume(&mut out);
        assert_eq!(out, "00000000  61 62 63 ");
        decoder.decode(b"d", &mut out);
        assert_eq!(out, "00000000  61 62 63 64 ");
    }
}
