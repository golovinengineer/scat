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
    fn emit(&mut self, out: &mut String) {
        write!(out, "{:08x}  ", self.offset).unwrap();
        for index in 0..16 {
            if let Some(byte) = self.row.get(index) {
                write!(out, "{byte:02x} ").unwrap();
            } else {
                out.push_str("   ");
            }
            if index == 7 {
                out.push(' ');
            }
        }
        out.push(' ');
        out.push('|');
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
            self.row.push(byte);
            if self.row.len() == 16 {
                self.emit(out);
            }
        }
    }

    fn flush(&mut self, out: &mut String) {
        if !self.row.is_empty() {
            self.emit(out);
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
    fn holds_and_flushes_partial_row() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.decode(
            b"Hello\r\n\x00\x01\x02\x03\x04\x05\x06\x07\x08abcd",
            &mut out,
        );
        assert_eq!(out.len(), 80);
        let full_row_pipe = out.find('|').unwrap();
        decoder.flush(&mut out);
        let partial = &out[80..];
        assert!(partial.starts_with("00000010"));
        assert_eq!(partial.find('|'), Some(full_row_pipe));
    }

    #[test]
    fn empty_flush_emits_nothing() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.flush(&mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn continues_offset_after_partial_flush() {
        let mut decoder = Hex::default();
        let mut out = String::new();
        decoder.decode(&[0; 20], &mut out);
        decoder.flush(&mut out);
        out.clear();
        decoder.decode(&[0; 16], &mut out);
        assert!(out.starts_with("00000014  00"));
    }
}
