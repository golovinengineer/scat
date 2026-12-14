// Copyright 2026 Sergey Golovin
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

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::mem;
use std::path::Path;
use std::time::Instant;

use super::lines::Lines;

pub enum Escape {
    None,
    Esc,
    Csi,
    Osc,
}

pub struct Log {
    file: File,
    raw: bool,
    escape: Escape,
    pub lines: Lines,
    /// Length of the session's text already logged; the terminal's Lines may still hold its end.
    pub logged: usize,
    line_start: bool,
    /// Device text that Lines holds back, such as a CR that may end an empty line.
    held: String,
    tx: Vec<u8>,
    /// The last sent line ended with \r, so a following \n ends nothing.
    cr: bool,
    /// Stamped lines (markers, TX) waiting for the device's current line, often their echo, to end.
    pending: Vec<u8>,
}

impl Log {
    pub fn open(path: &Path, raw: bool, lines: Lines) -> io::Result<Self> {
        Ok(Self {
            file: OpenOptions::new().create(true).append(true).open(path)?,
            raw,
            escape: Escape::None,
            lines,
            logged: 0,
            line_start: true,
            held: String::new(),
            tx: Vec::new(),
            cr: false,
            pending: Vec::new(),
        })
    }

    /// Raw logs only: writes the device bytes unchanged. No-op when !raw.
    pub fn rx(&mut self, data: &[u8]) -> io::Result<()> {
        if self.raw {
            self.file.write_all(data)?;
        }
        Ok(())
    }

    /// Text logs only: writes device text without its ANSI escapes.
    pub fn text(&mut self, text: &str, now: Instant) -> io::Result<()> {
        let text = strip(&mut self.escape, text);
        let split = match text.find('\n') {
            Some(end) if !self.pending.is_empty() => end + 1,
            _ => text.len(),
        };
        self.put(&text[..split], now, false)?;
        if self.line_start {
            self.write_pending()?;
        }
        self.put(&text[split..], now, false)
    }

    /// Text logs only: logs `msg` as a line stamped now, after the current line.
    pub fn message(&mut self, msg: &str, now: Instant) -> io::Result<()> {
        self.queue(format!("{msg}\n"), now)
    }

    /// Logs each complete sent line; \r\n counts as one line end.
    pub fn tx(&mut self, data: &[u8], now: Instant) -> io::Result<()> {
        for &byte in data {
            if byte == b'\n' && mem::take(&mut self.cr) {
                continue;
            }
            self.cr = byte == b'\r';
            if matches!(byte, b'\r' | b'\n') {
                self.tx_line(now)?;
            } else {
                self.tx.push(byte);
            }
        }
        Ok(())
    }

    /// Logs held text, a leftover partial sent line and any lines still waiting.
    pub fn finish(mut self, now: Instant) -> io::Result<()> {
        self.put("", now, true)?;
        if !self.tx.is_empty() {
            self.tx_line(now)?;
        }
        self.write_pending()
    }

    fn tx_line(&mut self, now: Instant) -> io::Result<()> {
        let line = mem::take(&mut self.tx);
        let line = strip(&mut Escape::None, &String::from_utf8_lossy(&line));
        self.queue(format!("[TX] {line}\n"), now)
    }

    /// Stamps `line` now and writes it once the current line has ended.
    fn queue(&mut self, mut line: String, now: Instant) -> io::Result<()> {
        if self.raw {
            return Ok(());
        }
        // The time of a CR held at the start of a device line belongs to that line.
        let held = self.lines.held.take();
        self.lines
            .write(&mut self.pending, &mut line, &mut true, now, true)?;
        self.lines.held = held;
        if self.line_start {
            self.write_pending()?;
        }
        Ok(())
    }

    /// Ends the current line if needed and writes the waiting lines.
    fn write_pending(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if !self.line_start {
            self.file.write_all(b"\n")?;
            self.line_start = true;
        }
        let pending = mem::take(&mut self.pending);
        self.file.write_all(&pending)
    }

    fn put(&mut self, text: &str, now: Instant, flush: bool) -> io::Result<()> {
        if self.raw {
            return Ok(());
        }
        let mut text = mem::take(&mut self.held) + text;
        let mut out = Vec::new();
        self.lines
            .write(&mut out, &mut text, &mut self.line_start, now, flush)?;
        self.held = text;
        self.file.write_all(&out)
    }
}

/// Removes ANSI escapes; `escape` carries a sequence cut at the end of `text` to the next call.
pub fn strip(escape: &mut Escape, text: &str) -> String {
    text.chars()
        .filter(|&c| {
            let (next, keep) = match *escape {
                Escape::None if c == '\x1b' => (Escape::Esc, false),
                Escape::None => (Escape::None, true),
                Escape::Esc => match c {
                    '[' => (Escape::Csi, false),
                    ']' => (Escape::Osc, false),
                    // Intermediate bytes, as in ESC ( B.
                    ' '..='/' => (Escape::Esc, false),
                    _ => (Escape::None, false),
                },
                Escape::Csi if ('@'..='~').contains(&c) => (Escape::None, false),
                Escape::Csi => (Escape::Csi, false),
                Escape::Osc if c == '\x07' => (Escape::None, false),
                Escape::Osc if c == '\x1b' => (Escape::Esc, false),
                Escape::Osc => (Escape::Osc, false),
            };
            *escape = next;
            keep
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Timestamp;
    use std::fs;

    fn open(name: &str, raw: bool) -> (Log, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("scat-log-{}-{name}", std::process::id()));
        let _ = fs::remove_file(&path);
        let log = Log::open(
            &path,
            raw,
            Lines::new(Timestamp::Off, false, false, Vec::new(), Instant::now()),
        )
        .unwrap();
        (log, path)
    }

    #[test]
    fn strips_split_colour_escape() {
        let (mut log, path) = open("escape", false);
        log.text("a\x1b[3", Instant::now()).unwrap();
        log.message("--- m ---", Instant::now()).unwrap();
        log.text("1mb\x1b(B\n", Instant::now()).unwrap();
        drop(log);
        assert_eq!(fs::read(&path).unwrap(), b"ab\n--- m ---\n");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn logs_complete_and_partial_tx_lines() {
        let (mut log, path) = open("tx", false);
        log.tx(b"AT\r", Instant::now()).unwrap();
        log.text("rx", Instant::now()).unwrap();
        log.tx(b"x\r", Instant::now()).unwrap();
        log.tx(b"\ny", Instant::now()).unwrap();
        log.finish(Instant::now()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"[TX] AT\nrx\n[TX] x\n[TX] y\n");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn logs_tx_after_the_echoed_line() {
        let (mut log, path) = open("echo", false);
        log.text(">: he", Instant::now()).unwrap();
        log.tx(b"help\r", Instant::now()).unwrap();
        log.text("lp", Instant::now()).unwrap();
        log.text("\r\nout\r\n>: ", Instant::now()).unwrap();
        drop(log);
        assert_eq!(
            fs::read(&path).unwrap(),
            b">: help\r\n[TX] help\nout\r\n>: "
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn stamps_waiting_lines_with_their_own_time() {
        let path = std::env::temp_dir().join(format!("scat-log-{}-stamps", std::process::id()));
        let _ = fs::remove_file(&path);
        let started = Instant::now();
        let at = |secs| started + std::time::Duration::from_secs(secs);
        let lines = Lines::new(Timestamp::Rel, false, false, Vec::new(), started);
        let mut log = Log::open(&path, false, lines).unwrap();
        log.text("ab", at(1)).unwrap();
        log.message("--- m ---", at(2)).unwrap();
        log.text("c\n", at(3)).unwrap();
        drop(log);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[     1.000] abc\n[     2.000] --- m ---\n"
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn keeps_a_cr_held_across_chunks() {
        let (mut log, path) = open("cr", false);
        log.text("a\r\n\r", Instant::now()).unwrap();
        log.text("\nb\n", Instant::now()).unwrap();
        drop(log);
        assert_eq!(fs::read(&path).unwrap(), b"a\r\n\r\nb\n");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn raw_keeps_device_bytes_only() {
        let (mut log, path) = open("raw", true);
        log.rx(b"a\x1b[31mb\n").unwrap();
        log.text("text", Instant::now()).unwrap();
        log.message("message", Instant::now()).unwrap();
        log.tx(b"tx\r", Instant::now()).unwrap();
        log.finish(Instant::now()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"a\x1b[31mb\n");
        fs::remove_file(path).unwrap();
    }
}
