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

use anyhow::{anyhow, bail, Context, Result};
use defmt_decoder::log::format::{Formatter, FormatterConfig, FormatterFormat};
use defmt_decoder::{DecodeError, Locations, StreamDecoder, Table};
use std::panic;
use std::path::Path;

use super::Decoder;

/// What the ELF tells about its defmt messages.
pub struct Firmware {
    table: Table,
    locations: Locations,
    formatter: Formatter,
}

impl Firmware {
    pub fn load(path: &Path, format: &str, with_location: bool) -> Result<Option<Self>> {
        let context = || format!("cannot read defmt messages from {}", path.display());
        let elf = std::fs::read(path).with_context(context)?;
        let Some(table) = Table::parse(&elf).with_context(context)? else {
            return Ok(None);
        };
        let named = FormatterFormat::from_string(format, with_location);
        let locations = if with_location || named.is_none() {
            table.get_locations(&elf).with_context(context)?
        } else {
            Locations::new()
        };
        if with_location && locations.is_empty() {
            bail!(
                "--defmt-location: {} has no full debug info (debug = 2)",
                path.display()
            );
        }
        let config = FormatterConfig {
            format: named.unwrap_or(FormatterFormat::Custom(format)),
            is_timestamp_available: table.has_timestamp(),
        };
        // Lines with escapes aren't coloured by level, and pipes and logs want none.
        colored::control::set_override(false);
        // defmt-decoder has no other way to check a format.
        let hook = panic::take_hook();
        panic::set_hook(Box::new(|_| {}));
        let formatter = panic::catch_unwind(|| Formatter::new(config));
        panic::set_hook(hook);
        Ok(Some(Self {
            table,
            locations,
            formatter: formatter.map_err(|_| anyhow!("--defmt-format: invalid '{format}'"))?,
        }))
    }
}

pub struct Defmt<'a> {
    firmware: &'a Firmware,
    stream: Box<dyn StreamDecoder + Send + Sync + 'a>,
    /// Raw encoding has no frame ends: after an error the rest can't be decoded.
    lost: bool,
}

impl<'a> Defmt<'a> {
    pub fn new(firmware: &'a Firmware) -> Self {
        Self {
            firmware,
            stream: firmware.table.new_stream_decoder(),
            lost: false,
        }
    }
}

impl Decoder for Defmt<'_> {
    fn decode(&mut self, data: &[u8], out: &mut String) {
        if self.lost {
            return;
        }
        self.stream.received(data);
        loop {
            match self.stream.decode() {
                Ok(frame) => {
                    let location = self.firmware.locations.get(&frame.index());
                    let file = location.map(|l| l.file.to_string_lossy());
                    out.push_str(&self.firmware.formatter.format_frame(
                        frame,
                        file.as_deref(),
                        location.map(|l| l.line as u32),
                        location.map(|l| l.module.as_str()),
                    ));
                    out.push('\n');
                }
                Err(DecodeError::UnexpectedEof) => return,
                Err(DecodeError::Malformed) if self.firmware.table.encoding().can_recover() => {
                    out.push_str("<malformed defmt frame>\n");
                }
                Err(DecodeError::Malformed) => {
                    out.push_str("<malformed defmt data, reconnect to decode again>\n");
                    self.lost = true;
                    return;
                }
            }
        }
    }

    /// An unfinished frame waits for its rest, however late.
    fn flush(&mut self, _out: &mut String) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const ELF: &str = "tests/fixtures/defmt/app.elf";
    const FRAMES: &[u8] = b"\x00\x01\xdc\x05\x022okg\x00\x02\xdc\x05\xd82\xffU|\x00\
        \x03\xdc\x05\x102\x03\x01y\x00\x11\xdc\x05r\x00";
    const TEXT: &str = "1.500 INFO  boot ok\n1.500 WARN  temp -40 above 85\n\
        1.500 ERROR point P { x: 3, on: true }\nplain\n";

    fn decode<'a>(firmware: &Firmware, chunks: impl IntoIterator<Item = &'a [u8]>) -> String {
        let mut decoder = Defmt::new(firmware);
        let mut out = String::new();
        for chunk in chunks {
            decoder.decode(chunk, &mut out);
            decoder.flush(&mut out);
        }
        out
    }

    #[test]
    fn decodes_whole_and_split_frames() {
        let firmware = Firmware::load(Path::new(ELF), "default", false)
            .unwrap()
            .unwrap();
        assert_eq!(decode(&firmware, [FRAMES]), TEXT);
        assert_eq!(decode(&firmware, FRAMES.chunks(1)), TEXT);
    }

    #[test]
    fn goes_on_after_a_malformed_frame() {
        let firmware = Firmware::load(Path::new(ELF), "default", false)
            .unwrap()
            .unwrap();
        assert_eq!(
            decode(&firmware, [b"\x01\x02\x00", FRAMES]),
            format!("<malformed defmt frame>\n{TEXT}")
        );
    }

    #[test]
    fn stops_at_malformed_raw_data() {
        let mut elf = std::fs::read(ELF).unwrap();
        // The last one is the symbol's name, an earlier one is in the debug info.
        let at = elf.windows(7).rposition(|w| w == b"rzcobs\0").unwrap();
        elf[at..at + 7].copy_from_slice(b"raw\0\0\0\0");
        let path = std::env::temp_dir().join(format!("scat-raw-{}.elf", std::process::id()));
        std::fs::write(&path, elf).unwrap();
        let firmware = Firmware::load(&path, "default", false);
        std::fs::remove_file(path).unwrap();
        let frame = b"\x01\x00\xdc\x05\x00\x00\x02\x00\x00\x00ok";
        assert_eq!(
            decode(
                &firmware.unwrap().unwrap(),
                [&frame[..], b"\xff\xff", frame]
            ),
            "1.500 INFO  boot ok\n<malformed defmt data, reconnect to decode again>\n"
        );
    }

    #[test]
    fn formats_locations_without_colours() {
        for (format, location, expected) in [
            ("oneline", true, "1.500 [INFO ] boot ok (fw fw/src/main.rs:"),
            ("{L:severity} {f} {s}", false, "INFO  main.rs boot ok\n"),
        ] {
            let firmware = Firmware::load(Path::new(ELF), format, location)
                .unwrap()
                .unwrap();
            let out = decode(&firmware, [FRAMES]);
            assert!(out.starts_with(expected), "{out}");
        }
    }

    #[test]
    fn rejects_bad_format_and_elf() {
        for (path, format, expected) in [
            (ELF, "{nope", "--defmt-format: invalid '{nope'"),
            (
                "Cargo.toml",
                "default",
                "cannot read defmt messages from Cargo.toml",
            ),
        ] {
            let error = Firmware::load(Path::new(path), format, false)
                .err()
                .unwrap();
            assert_eq!(error.to_string(), expected);
        }
    }
}
