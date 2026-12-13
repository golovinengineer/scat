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

use std::io::{self, Write};
use std::time::Instant;

use crate::cli::Timestamp;

pub struct Timestamps {
    pub mode: Timestamp,
    dim: bool,
    started: Instant,
    last: Instant,
}

impl Timestamps {
    pub fn new(mode: Timestamp, dim: bool, started: Instant) -> Self {
        Self {
            mode,
            dim,
            started,
            last: started,
        }
    }

    /// Writes `text`, prefixing every line that starts in it.
    pub fn write(
        &mut self,
        out: &mut impl Write,
        text: &str,
        line_start: bool,
        now: Instant,
    ) -> io::Result<()> {
        let (dim, undim) = if self.dim {
            ("\x1b[2m", "\x1b[22m")
        } else {
            ("", "")
        };
        let secs = |since| now.saturating_duration_since(since).as_secs_f64();
        for (index, line) in text.split_inclusive('\n').enumerate() {
            // After a leading CR, which would move the cursor back over the stamp.
            let (cr, body) = line.split_at(line.len() - line.trim_start_matches('\r').len());
            out.write_all(cr.as_bytes())?;
            if line_start || index > 0 {
                match self.mode {
                    Timestamp::Off => {}
                    Timestamp::Abs => {
                        let time = chrono::Local::now().format("%H:%M:%S%.3f");
                        write!(out, "{dim}[{time}]{undim} ")?;
                    }
                    Timestamp::Rel => write!(out, "{dim}[{:>10.3}]{undim} ", secs(self.started))?,
                    Timestamp::Delta => write!(out, "{dim}[+{:>9.3}]{undim} ", secs(self.last))?,
                }
                self.last = now;
            }
            out.write_all(body.as_bytes())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn stamp(stamps: &mut Timestamps, text: &str, line_start: bool, after: Duration) -> String {
        let mut out = Vec::new();
        let now = stamps.started + after;
        stamps.write(&mut out, text, line_start, now).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn prefixes_each_line_start() {
        let mut stamps = Timestamps::new(Timestamp::Rel, false, Instant::now());
        for (text, line_start, expected) in [
            ("text", false, "text"),
            ("text\n", true, "[     1.500] text\n"),
            ("one\ntwo", true, "[     1.500] one\n[     1.500] two"),
            ("a\n\rb", false, "a\n\r[     1.500] b"),
        ] {
            let after = Duration::from_millis(1500);
            assert_eq!(stamp(&mut stamps, text, line_start, after), expected);
        }
        stamps.mode = Timestamp::Off;
        assert_eq!(stamp(&mut stamps, "a\nb", true, Duration::ZERO), "a\nb");
    }

    #[test]
    fn measures_delta_from_previous_stamp() {
        let mut stamps = Timestamps::new(Timestamp::Delta, true, Instant::now());
        stamp(&mut stamps, "one", true, Duration::from_millis(1500));
        assert_eq!(
            stamp(&mut stamps, "two", true, Duration::from_millis(2750)),
            "\x1b[2m[+    1.250]\x1b[22m two"
        );
    }

    #[test]
    fn formats_wall_clock() {
        let mut stamps = Timestamps::new(Timestamp::Abs, false, Instant::now());
        let out = stamp(&mut stamps, "text", true, Duration::ZERO);
        let shape: String = out
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(shape, "[00:00:00.000] text");
    }
}
