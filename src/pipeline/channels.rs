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

use std::collections::BTreeMap;
use std::fmt::Write;
use std::mem;

use super::Decoder;
use crate::transport::Source;

/// Decodes each RTT channel on its own and joins their text; a serial port is channel 0.
#[derive(Default)]
pub struct Channels {
    decoders: BTreeMap<usize, Box<dyn Decoder>>,
    current: usize,
    /// Starts each line while channels are merged.
    name: Option<String>,
    /// The current channel's line is unfinished.
    open: bool,
}

impl Channels {
    /// Makes `source` current, None keeps the channel; ends the line another channel left unfinished.
    pub fn select(
        &mut self,
        source: Option<Source>,
        out: &mut String,
        new: impl FnOnce() -> Box<dyn Decoder>,
    ) {
        if let Some(source) = source {
            if source.number != self.current {
                self.with(out, |decoder, out| decoder.finish(out));
                if mem::take(&mut self.open) {
                    out.push('\n');
                }
                self.current = source.number;
            }
            self.name = source.merged.then_some(source.name);
        }
        self.decoders.entry(self.current).or_insert_with(new);
    }

    /// Appends what `f` gets from the current channel's decoder.
    pub fn with(&mut self, out: &mut String, f: impl FnOnce(&mut dyn Decoder, &mut String)) {
        let Some(decoder) = self.decoders.get_mut(&self.current) else {
            return;
        };
        let mut text = String::new();
        f(decoder.as_mut(), &mut text);
        for line in text.split_inclusive('\n') {
            if let (false, Some(name)) = (self.open, &self.name) {
                write!(out, "[{name}] ").unwrap();
            }
            out.push_str(line);
            self.open = !line.ends_with('\n');
        }
    }

    pub fn preview(&self, out: &mut String) {
        if let Some(decoder) = self.decoders.get(&self.current) {
            decoder.preview(out);
        }
    }

    /// Drops the decoders with what they hold back, such as a cut defmt frame.
    pub fn clear(&mut self) {
        self.decoders.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::decoder;

    fn feed(hex: bool, merged: bool, chunks: &[(usize, &str)]) -> String {
        let mut channels = Channels::default();
        let mut out = String::new();
        for &(number, data) in chunks {
            let source = Source {
                number,
                name: format!("ch{number}"),
                merged,
            };
            channels.select(Some(source), &mut out, || decoder(hex, None));
            channels.with(&mut out, |decoder, out| {
                decoder.decode(data.as_bytes(), out)
            });
        }
        out
    }

    #[test]
    fn names_merged_lines_once() {
        assert_eq!(
            feed(false, true, &[(0, "one"), (0, " two\n"), (1, "a\nb\n")]),
            "[ch0] one two\n[ch1] a\n[ch1] b\n"
        );
    }

    #[test]
    fn ends_the_line_of_another_channel() {
        let chunks = [(0, "one"), (1, "two\n"), (0, "three")];
        assert_eq!(
            feed(false, true, &chunks),
            "[ch0] one\n[ch1] two\n[ch0] three"
        );
        assert_eq!(feed(false, false, &chunks), "one\ntwo\nthree");
    }

    #[test]
    fn completes_the_hex_row_of_another_channel() {
        let out = feed(true, true, &[(0, "ab"), (1, "c")]);
        assert!(out.starts_with("[ch0] 00000000  61 62 "), "{out}");
        assert!(
            out.contains("|ab              |\r\n[ch1] 00000000  63 "),
            "{out}"
        );
    }
}
