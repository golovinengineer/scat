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

use regex_lite::Regex;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use super::highlight;
use crate::cli::Timestamp;

/// How long a partial line waits for the rest, so its level can colour the whole line.
const MAX_HOLD: Duration = Duration::from_millis(100);

pub struct Lines {
    pub timestamp: Timestamp,
    pub hex: bool,
    color: bool,
    highlights: Vec<Regex>,
    started: Instant,
    last: Instant,
    pub held: Option<Instant>,
}

impl Lines {
    pub fn new(
        timestamp: Timestamp,
        hex: bool,
        color: bool,
        highlights: Vec<Regex>,
        started: Instant,
    ) -> Self {
        Self {
            timestamp,
            hex,
            color,
            highlights,
            started,
            last: started,
            held: None,
        }
    }

    /// Writes and drains the lines of `text`, stamped and coloured; a coloured partial line
    /// stays in `text` until it ends, `flush` is set or it is `MAX_HOLD` old.
    pub fn write(
        &mut self,
        out: &mut impl Write,
        text: &mut String,
        line_start: &mut bool,
        now: Instant,
        flush: bool,
    ) -> io::Result<()> {
        let clock = (jiff::ZonedDateTime::now(), Instant::now());
        let (dim, undim) = if self.color {
            ("\x1b[2m", "\x1b[22m")
        } else {
            ("", "")
        };
        let paint = self.color && !self.hex;
        let mut at = self.held.take().unwrap_or(now);
        let mut used = 0;
        for line in text.split_inclusive('\n') {
            let fresh = paint && *line_start;
            let complete = line.ends_with('\n');
            // A lone CR may still end an empty line, which takes the stamp before the CR.
            let bare_cr = *line_start && line.trim_start_matches('\r').is_empty();
            if !complete
                && !flush
                && (bare_cr || (fresh && now.saturating_duration_since(at) < MAX_HOLD))
            {
                self.held = Some(at);
                break;
            }
            used += line.len();
            let line = if fresh {
                highlight::paint(line, &self.highlights)
            } else {
                line.into()
            };
            // After a leading CR, which would move the cursor back over the stamp, unless it ends an empty line.
            let content = line.trim_start_matches('\r');
            let cr = if content.starts_with('\n') {
                0
            } else {
                line.len() - content.len()
            };
            let (cr, body) = line.split_at(cr);
            out.write_all(cr.as_bytes())?;
            if *line_start {
                let secs = |since| at.saturating_duration_since(since).as_secs_f64();
                match self.timestamp {
                    Timestamp::Off => {}
                    Timestamp::Abs => {
                        let time = &clock.0 - clock.1.saturating_duration_since(at);
                        write!(out, "{dim}[{}]{undim} ", time.strftime("%H:%M:%S%.3f"))?;
                    }
                    Timestamp::Rel => write!(out, "{dim}[{:>10.3}]{undim} ", secs(self.started))?,
                    Timestamp::Delta => write!(out, "{dim}[+{:>9.3}]{undim} ", secs(self.last))?,
                }
                self.last = at;
            }
            out.write_all(body.as_bytes())?;
            *line_start = complete;
            at = now;
        }
        text.drain(..used);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type State = (Lines, String, bool);

    fn state(timestamp: Timestamp, color: bool) -> State {
        let lines = Lines::new(timestamp, false, color, Vec::new(), Instant::now());
        (lines, String::new(), true)
    }

    fn feed(state: &mut State, more: &str, after_ms: u64, flush: bool) -> String {
        let (lines, text, line_start) = state;
        text.push_str(more);
        let now = lines.started + Duration::from_millis(after_ms);
        let mut out = Vec::new();
        lines.write(&mut out, text, line_start, now, flush).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn prefixes_each_line_start() {
        let mut state = state(Timestamp::Rel, false);
        for (more, expected) in [
            ("one\n", "[     1.500] one\n"),
            ("two\nthr", "[     1.500] two\n[     1.500] thr"),
            ("ee\n\rfour", "ee\n\r[     1.500] four"),
        ] {
            assert_eq!(feed(&mut state, more, 1500, false), expected);
        }
        state.0.timestamp = Timestamp::Off;
        assert_eq!(feed(&mut state, "\na\nb", 0, false), "\na\nb");
    }

    #[test]
    fn stamps_empty_lines_before_their_cr() {
        let mut state = state(Timestamp::Rel, false);
        assert_eq!(
            feed(&mut state, "a\r\n\r", 1500, false),
            "[     1.500] a\r\n"
        );
        assert_eq!(
            feed(&mut state, "\n\rb\n\r", 1500, false),
            "[     1.500] \r\n\r[     1.500] b\n"
        );
        assert_eq!(feed(&mut state, "", 1500, true), "\r[     1.500] ");
    }

    #[test]
    fn measures_delta_from_previous_stamp() {
        let mut state = state(Timestamp::Delta, true);
        feed(&mut state, "one\n", 1500, false);
        assert_eq!(
            feed(&mut state, "two\n", 2750, false),
            "\x1b[2m[+    1.250]\x1b[22m two\n"
        );
    }

    #[test]
    fn formats_wall_clock() {
        let mut state = state(Timestamp::Abs, false);
        let out = feed(&mut state, "text", 0, false);
        let shape: String = out
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(shape, "[00:00:00.000] text");
    }

    #[test]
    fn absolute_stamps_do_not_advance_during_output() {
        struct Slow(Vec<u8>);

        impl Write for Slow {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(10));
                self.0.write(buf)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let (mut lines, mut text, mut line_start) = state(Timestamp::Abs, false);
        text.push_str("a\nb\nc\n");
        let mut out = Slow(Vec::new());
        lines
            .write(&mut out, &mut text, &mut line_start, Instant::now(), false)
            .unwrap();
        let out = String::from_utf8(out.0).unwrap();
        let stamps: Vec<_> = out.lines().map(|line| &line[..14]).collect();
        assert_eq!(stamps, [stamps[0]; 3]);
    }

    #[test]
    fn holds_partial_line_until_its_level_is_known() {
        let mut state = state(Timestamp::Rel, true);
        let stamp = |secs| format!("\x1b[2m[{secs:>10}]\x1b[22m ");
        assert_eq!(feed(&mut state, "E (1) ", 1000, false), "");
        assert_eq!(
            feed(&mut state, "x\nnext", 1050, false),
            format!("{}\x1b[31mE (1) x\x1b[39m\n", stamp("1.000"))
        );
        assert_eq!(
            feed(&mut state, "", 1060, true),
            format!("{}next", stamp("1.050"))
        );
        assert_eq!(feed(&mut state, " more", 1070, false), " more");
        assert_eq!(feed(&mut state, "\nlong", 1100, false), "\n");
        assert_eq!(
            feed(&mut state, "er", 1200, false),
            format!("{}longer", stamp("1.100"))
        );
        state.0.hex = true;
        assert_eq!(
            feed(&mut state, "\nINFO", 1300, false),
            "\n\x1b[2m[     1.300]\x1b[22m INFO"
        );
    }
}
