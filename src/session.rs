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

use anyhow::{anyhow, Result};
use std::io::{self, IsTerminal, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::{Args, Backspace, Eol, Map};
use crate::pipeline::{self, Decoder};
use crate::term::{key_to_bytes, RawMode};
use crate::transport::{Transport, TransportEvent};

enum Command {
    Quit,
    Help,
    Clear,
    Hex,
    Echo,
    Stats,
    SendPrefix,
}

const PREFIX: u8 = 0x14; // Ctrl-T

const COMMANDS: &[(u8, Command, &str)] = &[
    (b'q', Command::Quit, "quit"),
    (b'?', Command::Help, "show this help"),
    (b'c', Command::Clear, "clear the screen"),
    (b'e', Command::Echo, "toggle local echo"),
    (b'h', Command::Hex, "toggle hex view"),
    (b's', Command::Stats, "show RX/TX bytes and uptime"),
    (PREFIX, Command::SendPrefix, "send a literal Ctrl-T"),
];

enum Event {
    Device(TransportEvent),
    Input(crossterm::event::Event),
    Quit,
}

pub fn run(mut transport: Box<dyn Transport>, args: &Args) -> Result<()> {
    const IDLE: Duration = Duration::from_millis(50);
    let mut hex = args.hex;
    let mut echo = args.echo;
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    if tty {
        println!(
            "Connected to {}. Ctrl-T ? for help, Ctrl-T q to quit.",
            transport.describe()
        );
    } else {
        eprintln!("Connected to {}. Ctrl-C to quit.", transport.describe());
    }
    let mut decoder = pipeline::decoder(hex);
    let _raw = tty.then(RawMode::enable).transpose()?;
    let (tx, rx) = mpsc::channel::<Event>();

    let quit_tx = tx.clone();
    ctrlc::set_handler(move || {
        let _ = quit_tx.send(Event::Quit);
    })?;

    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let io_tx = tx.clone();
    let no_reconnect = args.no_reconnect;
    thread::spawn(move || {
        let mut buf = [0; 4096];
        loop {
            let result = out_rx
                .try_iter()
                .try_for_each(|data| transport.write(&data))
                .and_then(|()| transport.read(&mut buf));
            let event = match result {
                Ok(0) => continue,
                Ok(n) => TransportEvent::Data(buf[..n].to_vec()),
                Err(e) => {
                    let sent = io_tx.send(Event::Device(TransportEvent::Disconnected(e)));
                    if sent.is_err() || no_reconnect {
                        return;
                    }
                    loop {
                        thread::sleep(Duration::from_millis(250));
                        if let Ok(path) = transport.reconnect() {
                            break TransportEvent::Reconnected(path);
                        }
                    }
                }
            };
            if io_tx.send(Event::Device(event)).is_err() {
                return;
            }
        }
    });

    if tty {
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
    } else if !io::stdin().is_terminal() {
        // A terminal stdin stays unread so `scat port > log &` isn't stopped by SIGTTIN.
        let input_tx = out_tx.clone();
        thread::spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = stdin.read(&mut buf) {
                if input_tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
    }

    let started = Instant::now();
    let mut last_rx = started;
    let mut rx_bytes: u64 = 0;
    let mut tx_bytes: u64 = 0;
    let mut prefix = false;
    let mut line_start = true;
    let mut stdout = io::stdout().lock();
    let mut text = String::new();
    let mut flush_at: Option<Instant> = None;
    let mut lost: Option<io::Error> = None;
    let result = loop {
        let deadline = args.timeout.map(|t| last_rx + t);
        let wake = flush_at.into_iter().chain(deadline).min();
        let timeout = wake.map_or(Duration::MAX, |t| {
            t.saturating_duration_since(Instant::now())
        });
        let ev = match rx.recv_timeout(timeout) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout) => {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    break lost.map_or(Ok(()), |e| Err(anyhow!("device disconnected: {e}")));
                }
                decoder.flush(&mut text);
                show(&mut stdout, &mut text, &mut line_start)?;
                flush_at = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };

        match ev {
            Event::Device(TransportEvent::Data(data)) => {
                last_rx = Instant::now();
                rx_bytes += data.len() as u64;
                display(decoder.as_mut(), &args.map, hex, &data, &mut text);
                show(&mut stdout, &mut text, &mut line_start)?;
                flush_at = Some(Instant::now() + IDLE);
            }
            Event::Device(TransportEvent::Disconnected(e)) => {
                decoder.flush(&mut text);
                show(&mut stdout, &mut text, &mut line_start)?;
                flush_at = None;
                if args.no_reconnect {
                    // Not an io::Error: main takes BrokenPipe for a closed stdout.
                    break Err(anyhow!("device disconnected: {e}"));
                }
                marker(&mut stdout, tty, &mut line_start, "disconnected")?;
                lost = Some(e);
            }
            Event::Device(TransportEvent::Reconnected(path)) => {
                lost = None;
                marker(
                    &mut stdout,
                    tty,
                    &mut line_start,
                    &format!("reconnected ({path})"),
                )?;
            }
            Event::Quit => break Ok(()),
            Event::Input(crossterm::event::Event::Key(key)) => {
                let Some(data) = key_to_bytes(key) else {
                    continue;
                };
                if !prefix {
                    if data == [PREFIX] {
                        prefix = true;
                    } else {
                        if lost.is_some() {
                            continue;
                        }
                        let data = map_outgoing(args, data);
                        tx_bytes += data.len() as u64;
                        if echo {
                            display(decoder.as_mut(), &args.map, hex, &data, &mut text);
                            show(&mut stdout, &mut text, &mut line_start)?;
                            flush_at = Some(Instant::now() + IDLE);
                        }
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
                        Command::Echo => {
                            echo = !echo;
                            notice(
                                &mut stdout,
                                &mut line_start,
                                if echo {
                                    "local echo: on"
                                } else {
                                    "local echo: off"
                                },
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
                            if lost.is_none() {
                                tx_bytes += 1;
                                let _ = out_tx.send(data);
                            }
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

/// Applies the incoming `--map` rules to device bytes (text view only).
fn map_incoming(map: &[Map], data: &[u8]) -> Vec<u8> {
    let mut mapped = Vec::with_capacity(data.len());
    for &byte in data {
        if byte == b'\r' && map.contains(&Map::Igncr) {
            continue;
        }
        let byte = if byte == b'\r' && map.contains(&Map::Icrnl) {
            b'\n'
        } else {
            byte
        };
        if byte == b'\n' && map.contains(&Map::Inlcrnl) {
            mapped.extend_from_slice(b"\r\n");
        } else {
            mapped.push(byte);
        }
    }
    mapped
}

/// Applies --send-eol and --backspace to the bytes of one key.
fn map_outgoing(args: &Args, data: Vec<u8>) -> Vec<u8> {
    if data == b"\r" {
        match args.send_eol {
            Eol::Cr => b"\r".to_vec(),
            Eol::Lf => b"\n".to_vec(),
            Eol::Crlf => b"\r\n".to_vec(),
        }
    } else if data == [0x7f] && args.backspace == Backspace::Bs {
        vec![0x08]
    } else {
        data
    }
}

fn display(decoder: &mut dyn Decoder, map: &[Map], hex: bool, data: &[u8], text: &mut String) {
    if hex || map.is_empty() {
        decoder.decode(data, text);
    } else {
        decoder.decode(&map_incoming(map, data), text);
    }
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
    message(out, line_start, &format!("[scat] {msg}"))
}

fn marker(out: &mut impl Write, tty: bool, line_start: &mut bool, msg: &str) -> io::Result<()> {
    if tty {
        message(out, line_start, &format!("--- {msg} ---"))
    } else {
        writeln!(io::stderr(), "--- {msg} ---")
    }
}

fn message(out: &mut impl Write, line_start: &mut bool, msg: &str) -> io::Result<()> {
    if !*line_start {
        out.write_all(b"\r\n")?;
    }
    write!(out, "\r{msg}\r\n")?;
    out.flush()?;
    *line_start = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn command_keys_are_unique() {
        for (index, (key, _, _)) in COMMANDS.iter().enumerate() {
            assert!(!COMMANDS[..index].iter().any(|(other, _, _)| key == other));
        }
    }

    #[test]
    fn maps_incoming_bytes() {
        assert_eq!(map_incoming(&[], b"a\rb"), b"a\rb");
        assert_eq!(map_incoming(&[Map::Icrnl], b"a\rb"), b"a\nb");
        assert_eq!(map_incoming(&[Map::Igncr], b"a\r\nb"), b"a\nb");
        assert_eq!(map_incoming(&[Map::Inlcrnl], b"a\nb"), b"a\r\nb");
        assert_eq!(map_incoming(&[Map::Icrnl, Map::Inlcrnl], b"\r"), b"\r\n");
    }

    #[test]
    fn maps_outgoing_bytes() {
        let cr = Args::parse_from(["scat", "--send-eol", "cr", "--backspace", "del"]);
        let lf = Args::parse_from(["scat", "--send-eol", "lf"]);
        let crlf = Args::parse_from(["scat", "--send-eol", "crlf"]);
        let bs = Args::parse_from(["scat", "--backspace", "bs"]);

        assert_eq!(map_outgoing(&cr, b"\r".to_vec()), b"\r");
        assert_eq!(map_outgoing(&lf, b"\r".to_vec()), b"\n");
        assert_eq!(map_outgoing(&crlf, b"\r".to_vec()), b"\r\n");
        assert_eq!(map_outgoing(&cr, vec![0x7f]), [0x7f]);
        assert_eq!(map_outgoing(&bs, vec![0x7f]), [0x08]);
        assert_eq!(map_outgoing(&cr, b"x".to_vec()), b"x");
    }
}
