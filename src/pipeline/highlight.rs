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
use std::borrow::Cow;
use std::sync::LazyLock;

/// Zephyr, ESP-IDF and generic level markers with their foreground colour.
static LEVELS: LazyLock<[(Regex, &str); 4]> = LazyLock::new(|| {
    [
        (r"<err>|^E \([\d:.]+\)|\bERROR\b", "31"),
        (r"<wrn>|^W \([\d:.]+\)|\bWARN(ING)?\b", "33"),
        (r"<inf>|^I \([\d:.]+\)|\bINFO\b", "32"),
        (r"<dbg>|^[DV] \([\d:.]+\)|\b(DEBUG|TRACE)\b", "90"),
    ]
    .map(|(pattern, sgr)| (Regex::new(pattern).unwrap(), sgr))
});

/// Colours `line` by its log level and reverses `highlights` matches.
pub fn paint<'a>(line: &'a str, highlights: &[Regex]) -> Cow<'a, str> {
    // The device's own escapes could be split by ours.
    if line.contains('\x1b') {
        return line.into();
    }
    let body = line.trim_start_matches('\r');
    let core = body.trim_end_matches(['\r', '\n']);
    // The earliest marker wins: a log line's level precedes its message.
    let level = LEVELS
        .iter()
        .filter_map(|(regex, sgr)| regex.find(core).map(|found| (found.start(), *sgr)))
        .min();
    let mut ranges: Vec<_> = highlights
        .iter()
        .flat_map(|regex| regex.find_iter(core).map(|found| found.range()))
        .collect();
    if level.is_none() && ranges.is_empty() {
        return line.into();
    }
    ranges.sort_by_key(|range| range.start);

    let mut out = line[..line.len() - body.len()].to_string();
    if let Some((_, sgr)) = level {
        out.push_str(&format!("\x1b[{sgr}m"));
    }
    let mut done = 0;
    for range in ranges {
        let start = range.start.max(done);
        if start < range.end {
            out.push_str(&core[done..start]);
            out.push_str(&format!("\x1b[7m{}\x1b[27m", &core[start..range.end]));
            done = range.end;
        }
    }
    out.push_str(&core[done..]);
    if level.is_some() {
        out.push_str("\x1b[39m");
    }
    out.push_str(&body[core.len()..]);
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_known_levels() {
        for (line, expected) in [
            (
                "[00:00:01.000,000] <err> main: x\r\n",
                "\x1b[31m[00:00:01.000,000] <err> main: x\x1b[39m\r\n",
            ),
            ("W (1234) wifi: x\n", "\x1b[33mW (1234) wifi: x\x1b[39m\n"),
            ("\rINFO boot", "\r\x1b[32mINFO boot\x1b[39m"),
            (
                "[2026-12-14T00:00:00Z TRACE app] x",
                "\x1b[90m[2026-12-14T00:00:00Z TRACE app] x\x1b[39m",
            ),
            (
                "I (12:34:56.789) app: no ERROR",
                "\x1b[32mI (12:34:56.789) app: no ERROR\x1b[39m",
            ),
            ("ERRORS and INFORMATION\n", "ERRORS and INFORMATION\n"),
            ("\x1b[0;31mE (1) x\x1b[0m\n", "\x1b[0;31mE (1) x\x1b[0m\n"),
        ] {
            assert_eq!(paint(line, &[]), expected, "{line:?}");
        }
    }

    #[test]
    fn reverses_highlights() {
        let highlights = [Regex::new("ab|b").unwrap(), Regex::new("d").unwrap()];
        assert_eq!(
            paint("abcd\n", &highlights),
            "\x1b[7mab\x1b[27mc\x1b[7md\x1b[27m\n"
        );
        assert_eq!(
            paint("ERROR d", &highlights),
            "\x1b[31mERROR \x1b[7md\x1b[27m\x1b[39m"
        );
    }
}
