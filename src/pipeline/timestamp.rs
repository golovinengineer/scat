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

    /// Copies `text` to `out`, prefixing every line that starts in it.
    pub fn apply(&mut self, text: &str, line_start: bool, now: Instant, out: &mut String) {
        if self.mode == Timestamp::Off {
            out.push_str(text);
            return;
        }

        for (index, line) in text.split_inclusive('\n').enumerate() {
            // After a leading CR, which would move the cursor back over the stamp.
            let body = line.trim_start_matches('\r');
            out.push_str(&line[..line.len() - body.len()]);
            if line_start || index > 0 {
                if self.dim {
                    out.push_str("\x1b[2m");
                }
                match self.mode {
                    Timestamp::Off => unreachable!(),
                    Timestamp::Abs => {
                        write!(out, "[{}]", chrono::Local::now().format("%H:%M:%S%.3f")).unwrap()
                    }
                    Timestamp::Rel => write!(
                        out,
                        "[{:>10.3}]",
                        now.saturating_duration_since(self.started).as_secs_f64()
                    )
                    .unwrap(),
                    Timestamp::Delta => write!(
                        out,
                        "[+{:>9.3}]",
                        now.saturating_duration_since(self.last).as_secs_f64()
                    )
                    .unwrap(),
                }
                if self.dim {
                    out.push_str("\x1b[22m");
                }
                out.push(' ');
                self.last = now;
            }
            out.push_str(body);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn apply(mode: Timestamp, text: &str, line_start: bool, elapsed: Duration) -> String {
        let started = Instant::now();
        let mut stamps = Timestamps::new(mode, false, started);
        let mut out = String::new();
        stamps.apply(text, line_start, started + elapsed, &mut out);
        out
    }

    #[test]
    fn off_passes_through() {
        assert_eq!(
            apply(Timestamp::Off, "one\ntwo", true, Duration::ZERO),
            "one\ntwo"
        );
    }

    #[test]
    fn prefixes_only_at_line_start() {
        assert_eq!(apply(Timestamp::Rel, "text", false, Duration::ZERO), "text");
        assert_eq!(
            apply(Timestamp::Rel, "text", true, Duration::ZERO),
            "[     0.000] text"
        );
    }

    #[test]
    fn does_not_prefix_after_trailing_newline() {
        assert_eq!(
            apply(Timestamp::Rel, "text\n", true, Duration::ZERO),
            "[     0.000] text\n"
        );
    }

    #[test]
    fn prefixes_multiple_lines() {
        assert_eq!(
            apply(Timestamp::Rel, "one\ntwo", true, Duration::ZERO),
            "[     0.000] one\n[     0.000] two"
        );
    }

    #[test]
    fn prefixes_after_leading_carriage_return() {
        assert_eq!(
            apply(Timestamp::Rel, "a\n\rb", false, Duration::ZERO),
            "a\n\r[     0.000] b"
        );
        assert_eq!(
            apply(Timestamp::Rel, "\nb", false, Duration::ZERO),
            "\n[     0.000] b"
        );
    }

    #[test]
    fn formats_relative_seconds() {
        assert_eq!(
            apply(Timestamp::Rel, "text", true, Duration::from_millis(1500)),
            "[     1.500] text"
        );
    }

    #[test]
    fn measures_delta_from_previous_stamp() {
        let started = Instant::now();
        let mut stamps = Timestamps::new(Timestamp::Delta, false, started);
        let mut out = String::new();
        stamps.apply("one", true, started + Duration::from_millis(1500), &mut out);
        stamps.apply("two", true, started + Duration::from_millis(2750), &mut out);
        assert_eq!(out, "[+    1.500] one[+    1.250] two");
    }

    #[test]
    fn dims_only_the_stamp() {
        let started = Instant::now();
        let mut stamps = Timestamps::new(Timestamp::Rel, true, started);
        let mut out = String::new();
        stamps.apply("text", true, started, &mut out);
        assert_eq!(out, "\x1b[2m[     0.000]\x1b[22m text");
    }

    #[test]
    fn formats_absolute_timestamp() {
        let stamp = apply(Timestamp::Abs, "text", true, Duration::ZERO);
        assert_eq!(stamp.len(), 15 + "text".len());
        assert_eq!(stamp.as_bytes()[0], b'[');
        assert_eq!(stamp.as_bytes()[3], b':');
        assert_eq!(stamp.as_bytes()[6], b':');
        assert_eq!(stamp.as_bytes()[9], b'.');
        assert_eq!(stamp.as_bytes()[13], b']');
        assert_eq!(stamp.as_bytes()[14], b' ');
    }
}
