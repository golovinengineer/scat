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

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::io::{self, Write};

/// Keeps the bottom row for the status line by limiting scrolling to the rows above it.
pub struct StatusLine {
    cols: u16,
    rows: u16,
}

impl StatusLine {
    pub fn new(out: &mut impl Write, cols: u16, rows: u16) -> io::Result<Self> {
        let mut status = Self { cols, rows };
        status.resize(out, cols, rows)?;
        Ok(status)
    }

    /// Frees the bottom row and keeps scrolling above it; a cursor left on that row could not scroll.
    /// Clears below the cursor, where a resize may have left the old status line.
    pub fn resize(&mut self, out: &mut impl Write, cols: u16, rows: u16) -> io::Result<()> {
        self.cols = cols;
        self.rows = rows;
        if rows < 2 {
            return Ok(());
        }
        // DECSTBM homes the cursor, hence the saves and restores.
        write!(
            out,
            "\x1b7\x1b[r\x1b8\n\x1b[A\x1b7\x1b[B\r\x1b[J\x1b[1;{}r\x1b8",
            rows - 1
        )?;
        out.flush()
    }

    /// Also sets the region again, which device output may have reset.
    pub fn draw(&self, out: &mut impl Write, text: &str) -> io::Result<()> {
        if self.rows < 2 {
            return Ok(());
        }
        let text: String = text
            .chars()
            .chain(std::iter::repeat(' '))
            .take(self.cols.into())
            .collect();
        write!(
            out,
            "\x1b7\x1b[1;{}r\x1b[{};1H\x1b[2K\x1b[7m{text}\x1b[27m\x1b8",
            self.rows - 1,
            self.rows
        )?;
        out.flush()
    }
}

impl Drop for StatusLine {
    fn drop(&mut self) {
        let mut out = io::stdout();
        let _ = write!(out, "\x1b7\x1b[r\x1b[{};1H\x1b[2K\x1b8", self.rows);
        let _ = out.flush();
    }
}

pub struct RawMode;

impl RawMode {
    pub fn enable() -> io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        #[cfg(windows)]
        crossterm::ansi_support::supports_ansi();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = crossterm::terminal::disable_raw_mode();
            previous(info);
            std::process::exit(101);
        }));
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

pub fn key_to_bytes(key: KeyEvent) -> Option<Vec<u8>> {
    if key.kind != KeyEventKind::Press {
        return None;
    }

    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        // Windows reports AltGr as Ctrl+Alt, so only letters are control codes then.
        KeyCode::Char(c) if ctrl && (c.is_ascii_alphabetic() || !alt) => {
            match c.to_ascii_uppercase() {
                ' ' | '2' => Some(vec![0]),
                c @ '3'..='7' => Some(vec![c as u8 - b'3' + 0x1b]),
                '8' => Some(vec![0x7f]),
                '/' => Some(vec![0x1f]),
                c @ '@'..='_' => Some(vec![c as u8 & 0x1f]),
                _ => None,
            }
        }
        KeyCode::Char(c) if alt && !ctrl => {
            let mut bytes = vec![0x1b];
            bytes.extend_from_slice(c.to_string().as_bytes());
            Some(bytes)
        }
        KeyCode::Char(c) => Some(c.to_string().into_bytes()),
        KeyCode::Enter => Some(vec![b'\r']),
        KeyCode::Tab => Some(vec![b'\t']),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Backspace => Some(vec![0x7f]),
        KeyCode::Esc => Some(vec![0x1b]),
        KeyCode::Up => Some(b"\x1b[A".to_vec()),
        KeyCode::Down => Some(b"\x1b[B".to_vec()),
        KeyCode::Right => Some(b"\x1b[C".to_vec()),
        KeyCode::Left => Some(b"\x1b[D".to_vec()),
        KeyCode::Home => Some(b"\x1b[H".to_vec()),
        KeyCode::End => Some(b"\x1b[F".to_vec()),
        KeyCode::Insert => Some(b"\x1b[2~".to_vec()),
        KeyCode::Delete => Some(b"\x1b[3~".to_vec()),
        KeyCode::PageUp => Some(b"\x1b[5~".to_vec()),
        KeyCode::PageDown => Some(b"\x1b[6~".to_vec()),
        KeyCode::F(1) => Some(b"\x1bOP".to_vec()),
        KeyCode::F(2) => Some(b"\x1bOQ".to_vec()),
        KeyCode::F(3) => Some(b"\x1bOR".to_vec()),
        KeyCode::F(4) => Some(b"\x1bOS".to_vec()),
        KeyCode::F(5) => Some(b"\x1b[15~".to_vec()),
        KeyCode::F(6) => Some(b"\x1b[17~".to_vec()),
        KeyCode::F(7) => Some(b"\x1b[18~".to_vec()),
        KeyCode::F(8) => Some(b"\x1b[19~".to_vec()),
        KeyCode::F(9) => Some(b"\x1b[20~".to_vec()),
        KeyCode::F(10) => Some(b"\x1b[21~".to_vec()),
        KeyCode::F(11) => Some(b"\x1b[23~".to_vec()),
        KeyCode::F(12) => Some(b"\x1b[24~".to_vec()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn maps_terminal_keys_to_bytes() {
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(vec![3])
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('t'), KeyModifiers::CONTROL)),
            Some(vec![0x14])
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('['), KeyModifiers::CONTROL)),
            Some(vec![0x1b])
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('a'), KeyModifiers::NONE)),
            Some(b"a".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('é'), KeyModifiers::NONE)),
            Some("é".as_bytes().to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('x'), KeyModifiers::ALT)),
            Some(b"\x1bx".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Enter, KeyModifiers::NONE)),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Up, KeyModifiers::NONE)),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Delete, KeyModifiers::NONE)),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::F(1), KeyModifiers::NONE)),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::F(5), KeyModifiers::NONE)),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::F(12), KeyModifiers::NONE)),
            Some(b"\x1b[24~".to_vec())
        );
    }

    #[test]
    fn maps_unix_control_digits_and_altgr() {
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('4'), KeyModifiers::CONTROL)),
            Some(vec![0x1c])
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char(' '), KeyModifiers::CONTROL)),
            Some(vec![0])
        );
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('['), altgr)),
            Some(b"[".to_vec())
        );
        assert_eq!(
            key_to_bytes(key(KeyCode::Char('{'), altgr)),
            Some(b"{".to_vec())
        );
    }

    #[test]
    fn ignores_release_events() {
        assert_eq!(
            key_to_bytes(KeyEvent::new_with_kind(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )),
            None
        );
    }
}
