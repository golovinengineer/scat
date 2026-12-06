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

use anyhow::Result;
use std::io::{self, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::pipeline;
use crate::term::{key_to_bytes, RawMode};
use crate::transport::{Transport, TransportEvent};

enum Command {
    Quit,
    Help,
    Clear,
    Hex,
    Stats,
    SendPrefix,
}

const PREFIX: u8 = 0x14; // Ctrl-T

const COMMANDS: &[(u8, Command, &str)] = &[
    (b'q', Command::Quit, "quit"),
    (b'?', Command::Help, "show this help"),
    (b'c', Command::Clear, "clear the screen"),
    (b'h', Command::Hex, "toggle hex view"),
    (b's', Command::Stats, "show RX/TX bytes and uptime"),
    (PREFIX, Command::SendPrefix, "send a literal Ctrl-T"),
];

enum Event {
    Device(TransportEvent),
    Input(crossterm::event::Event),
    Quit,
}

pub fn run(mut transport: Box<dyn Transport>, mut hex: bool) -> Result<()> {
    const IDLE: Duration = Duration::from_millis(50);
    println!(
        "Connected to {}. Ctrl-T ? for help, Ctrl-T q to quit.",
        transport.describe()
    );
    let mut decoder = pipeline::decoder(hex);
    let _raw = RawMode::enable()?;
    let (tx, rx) = mpsc::channel::<Event>();

    let quit_tx = tx.clone();
    ctrlc::set_handler(move || {
        let _ = quit_tx.send(Event::Quit);
    })?;

    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let io_tx = tx.clone();
    thread::spawn(move || {
        let mut buf = [0; 4096];
        loop {
            for data in out_rx.try_iter() {
                if let Err(e) = transport.write(&data) {
                    let _ = io_tx.send(Event::Device(TransportEvent::Error(e)));
                    return;
                }
            }
            match transport.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    if io_tx
                        .send(Event::Device(TransportEvent::Data(buf[..n].to_vec())))
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) => {
                    let _ = io_tx.send(Event::Device(TransportEvent::Error(e)));
                    return;
                }
            }
        }
    });

    let input_tx = tx.clone();
    thread::spawn(move || loop {
        match crossterm::event::read() {
            Ok(ev) => {
                if input_tx.send(Event::Input(ev)).is_err() {
                    return;
                }
            }
            Err(_) => {
                let _ = input_tx.send(Event::Quit);
                return;
            }
        }
    });

    let started = Instant::now();
    let mut rx_bytes: u64 = 0;
    let mut tx_bytes: u64 = 0;
    let mut prefix = false;
    let mut line_start = true;
    let mut stdout = io::stdout().lock();
    let mut text = String::new();
    let mut flush_at: Option<Instant> = None;
    let result = loop {
        let timeout = flush_at.map_or(Duration::MAX, |t| {
            t.saturating_duration_since(Instant::now())
        });
        let ev = match rx.recv_timeout(timeout) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout) => {
                decoder.flush(&mut text);
                show(&mut stdout, &mut text, &mut line_start)?;
                flush_at = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };

        match ev {
            Event::Device(TransportEvent::Data(data)) => {
                rx_bytes += data.len() as u64;
                decoder.decode(&data, &mut text);
                show(&mut stdout, &mut text, &mut line_start)?;
                flush_at = Some(Instant::now() + IDLE);
            }
            Event::Device(TransportEvent::Error(e)) => break Err(e.into()),
            Event::Device(_) => {}
            Event::Quit => break Ok(()),
            Event::Input(crossterm::event::Event::Key(key)) => {
                let Some(data) = key_to_bytes(key) else {
                    continue;
                };
                if !prefix {
                    if data == [PREFIX] {
                        prefix = true;
                    } else {
                        tx_bytes += data.len() as u64;
                        let _ = out_tx.send(data);
                    }
                } else {
                    prefix = false;
                    let Some((_, command, _)) = COMMANDS.iter().find(|(key, _, _)| data == [*key])
                    else {
                        continue;
                    };
                    match command {
                        Command::Quit => break Ok(()),
                        Command::Help => {
                            for (key, _, desc) in COMMANDS {
                                let key_name = if *key == PREFIX {
                                    "Ctrl-T".into()
                                } else {
                                    char::from(*key).to_string()
                                };
                                notice(
                                    &mut stdout,
                                    &mut line_start,
                                    &format!("Ctrl-T {key_name:<6}  {desc}"),
                                )?;
                            }
                        }
                        Command::Clear => {
                            stdout.write_all(b"\x1b[2J\x1b[H")?;
                            stdout.flush()?;
                            line_start = true;
                        }
                        Command::Hex => {
                            decoder.flush(&mut text);
                            show(&mut stdout, &mut text, &mut line_start)?;
                            hex = !hex;
                            decoder = pipeline::decoder(hex);
                            notice(
                                &mut stdout,
                                &mut line_start,
                                if hex { "hex view: on" } else { "hex view: off" },
                            )?;
                        }
                        Command::Stats => {
                            let s = started.elapsed().as_secs();
                            notice(
                                &mut stdout,
                                &mut line_start,
                                &format!(
                                    "rx {rx_bytes} B, tx {tx_bytes} B, up {}:{:02}:{:02}",
                                    s / 3600,
                                    s / 60 % 60,
                                    s % 60
                                ),
                            )?;
                        }
                        Command::SendPrefix => {
                            tx_bytes += 1;
                            let _ = out_tx.send(data);
                        }
                    }
                }
            }
            Event::Input(_) => {}
        }
    };
    decoder.flush(&mut text);
    show(&mut stdout, &mut text, &mut line_start)?;
    result
}

fn show(out: &mut impl Write, text: &mut String, line_start: &mut bool) -> io::Result<()> {
    if !text.is_empty() {
        *line_start = text.ends_with('\n');
    }
    out.write_all(text.as_bytes())?;
    text.clear();
    out.flush()
}

fn notice(out: &mut impl Write, line_start: &mut bool, msg: &str) -> io::Result<()> {
    if !*line_start {
        out.write_all(b"\r\n")?;
    }
    write!(out, "\r[scat] {msg}\r\n")?;
    out.flush()?;
    *line_start = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_keys_are_unique() {
        for (index, (key, _, _)) in COMMANDS.iter().enumerate() {
            assert!(!COMMANDS[..index].iter().any(|(other, _, _)| key == other));
        }
    }
}
