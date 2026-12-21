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

use anyhow::{anyhow, Context, Result};
use clap::ValueEnum;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "defmt")]
use crate::cli::Decode;
use crate::cli::{Args, Backspace, Color, Eol, Flow, Map, Reset, Timestamp};
use crate::pipeline::channels::Channels;
use crate::pipeline::lines::Lines;
use crate::pipeline::log::{strip, Escape, Log};
use crate::pipeline::text::Text;
#[cfg(feature = "defmt")]
use crate::pipeline::Firmware;
use crate::pipeline::{self, Decoder};
use crate::term::{key_to_bytes, RawMode, StatusLine};
use crate::transport::{Transport, TransportEvent};

enum Command {
    Quit,
    Help,
    Clear,
    Hex,
    Timestamp,
    Log,
    Echo,
    Stats,
    Channels,
    AllChannels,
    Dtr,
    Rts,
    Break,
    Reset,
    SendPrefix,
}

#[derive(Debug, PartialEq, Eq)]
enum Out {
    Data(Vec<u8>),
    Dtr(bool),
    Rts(bool),
    Break(bool),
    /// None shows all channels.
    Channel(Option<usize>),
    Channels,
    Reset,
    Wait(Duration),
}

const PREFIX: u8 = 0x14; // Ctrl-T
const PULSE: Duration = Duration::from_millis(100);
const BREAK: Duration = Duration::from_millis(250);
/// Espressif's built-in USB-Serial-JTAG, which maps DTR/RTS to its own reset logic.
const ESP_USB_JTAG: (u16, u16) = (0x303a, 0x1001);

const COMMANDS: &[(u8, Command, &str)] = &[
    (b'q', Command::Quit, "quit"),
    (b'?', Command::Help, "show this help"),
    (b'c', Command::Clear, "clear the screen"),
    (b'e', Command::Echo, "toggle local echo"),
    (b'h', Command::Hex, "toggle hex view"),
    (b't', Command::Timestamp, "cycle timestamps"),
    (b'l', Command::Log, "toggle logging"),
    (b's', Command::Stats, "show RX/TX bytes and uptime"),
    (b'i', Command::Channels, "list RTT channels"),
    (
        b'a',
        Command::AllChannels,
        "show all RTT up channels merged",
    ),
    (b'd', Command::Dtr, "toggle DTR"),
    (b'r', Command::Rts, "toggle RTS"),
    (b'b', Command::Break, "send a break"),
    (
        b'R',
        Command::Reset,
        "reset the device (--reset sequence, or the probe for RTT)",
    ),
    (PREFIX, Command::SendPrefix, "send a literal Ctrl-T"),
];

enum Event {
    Device(TransportEvent),
    Input(crossterm::event::Event),
    Stdin(Vec<u8>),
    Notice(String),
    Elf(Option<PathBuf>),
    Quit,
}

pub fn run(mut transport: Box<dyn Transport>, port: &str, args: &Args) -> Result<()> {
    const STATUS_EVERY: Duration = Duration::from_millis(200);
    let started = Instant::now();
    #[cfg(feature = "defmt")]
    let load = |elf: &Path| -> Result<Option<&'static Firmware>> {
        let firmware = Firmware::load(elf, &args.defmt_format, args.defmt_location)?;
        Ok(firmware.map(|firmware| &*Box::leak(Box::new(firmware))))
    };
    #[cfg(feature = "defmt")]
    let mut firmware = match &args.elf {
        Some(elf) if args.decode != Decode::Text => {
            let firmware = load(elf)?;
            if firmware.is_none() && args.decode == Decode::Defmt {
                anyhow::bail!("{} has no defmt messages", elf.display());
            }
            firmware
        }
        _ => None,
    };
    #[cfg(not(feature = "defmt"))]
    let firmware: Option<&'static pipeline::Firmware> = None;
    #[cfg(feature = "defmt")]
    let mut last_elf = args.elf.clone();
    let mut channels = Channels::default();
    let mut hex = args.hex;
    let mut echo = args.echo;
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    let color = match args.color {
        Color::Always => true,
        Color::Never => false,
        // Only raw mode turns on ANSI support in the Windows console.
        Color::Auto => tty && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()),
    };
    let mut lines = Lines::new(args.timestamp, hex, color, args.highlight.clone(), started);
    let open_log = |path: &Path, timestamp: Timestamp| {
        Log::open(
            path,
            args.log_raw,
            Lines::new(
                args.log_timestamp.unwrap_or(timestamp),
                false,
                false,
                Vec::new(),
                started,
            ),
        )
    };
    let mut log = args
        .log
        .as_deref()
        .map(|path| {
            open_log(path, lines.timestamp).with_context(|| format!("--log {}", path.display()))
        })
        .transpose()?;
    let mut device = transport.describe();
    // describe() leads with the path, which a reconnect may change.
    let settings = device
        .strip_prefix(port)
        .expect("describe() starts with the port")
        .to_owned();
    if tty {
        println!("Connected to {device}. Ctrl-T ? for help, Ctrl-T q to quit.");
    } else {
        eprintln!("Connected to {device}. Ctrl-C to quit.");
    }
    let _raw = tty.then(RawMode::enable).transpose()?;
    let (tx, rx) = mpsc::channel::<Event>();

    let quit_tx = tx.clone();
    ctrlc::set_handler(move || {
        let _ = quit_tx.send(Event::Quit);
    })?;

    // Unix asserts both lines on open; Windows clears them unless RTS/CTS drives RTS.
    let mut dtr = args.dtr.unwrap_or(cfg!(unix));
    let mut rts = args
        .rts
        .unwrap_or(cfg!(unix) || matches!(args.flow, Flow::RtsCts));
    let usb_jtag = transport.usb_id() == Some(ESP_USB_JTAG);
    let (out_tx, out_rx) = mpsc::channel::<Out>();
    let has_lines = transport.controls().is_some();
    let reset_steps = |dtr, rts| {
        if has_lines {
            steps(args.reset, dtr, rts, usb_jtag)
        } else {
            vec![Out::Reset]
        }
    };
    if args.reset_on_connect {
        send(&out_tx, reset_steps(dtr, rts), &mut dtr, &mut rts);
    }
    let quiet = transport.quiet();
    #[cfg(feature = "defmt")]
    let add_cr = tty && (args.decode == Decode::Defmt || transport.bare_lf());
    #[cfg(not(feature = "defmt"))]
    let add_cr = tty && transport.bare_lf();
    let io_tx = tx.clone();
    let no_reconnect = args.no_reconnect;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let io = thread::spawn(move || {
        let mut buf = [0; 4096];
        while !stopped.load(Ordering::Relaxed) {
            let result = out_rx
                .try_iter()
                .try_for_each(|out| match out {
                    Out::Data(data) => transport.write(&data),
                    Out::Reset => {
                        if let Err(error) = transport.reset() {
                            let _ = io_tx.send(Event::Notice(format!("reset: {error}")));
                        }
                        Ok(())
                    }
                    out @ (Out::Channel(_) | Out::Channels) => {
                        let result = match out {
                            Out::Channel(n) => transport.select_channel(n),
                            _ => transport.list_channels(),
                        };
                        if let Err(error) = result {
                            let _ = io_tx.send(Event::Notice(error.to_string()));
                        }
                        Ok(())
                    }
                    Out::Wait(duration) => {
                        thread::sleep(duration);
                        Ok(())
                    }
                    control => {
                        let result = match transport.controls() {
                            Some(controls) => match control {
                                Out::Dtr(on) => controls.set_dtr(on),
                                Out::Rts(on) => controls.set_rts(on),
                                Out::Break(on) => controls.set_break(on),
                                Out::Data(_)
                                | Out::Channel(_)
                                | Out::Channels
                                | Out::Reset
                                | Out::Wait(_) => unreachable!(),
                            },
                            None => Err(io::Error::new(
                                io::ErrorKind::Unsupported,
                                "not supported by this transport",
                            )),
                        };
                        if let Err(error) = result {
                            let _ = io_tx.send(Event::Notice(format!("control lines: {error}")));
                        }
                        Ok(())
                    }
                })
                .and_then(|()| transport.read(&mut buf));
            while let Some(msg) = transport.notice() {
                let _ = io_tx.send(Event::Notice(msg));
            }
            let source = transport.source();
            if let Some(elf) = transport.elf() {
                let _ = io_tx.send(Event::Elf(elf));
            }
            let event = match result {
                Ok(0) => continue,
                Ok(n) => TransportEvent::Data(buf[..n].to_vec(), Instant::now(), source),
                Err(e) => {
                    // The target's boot output soon overflows its RTT buffer.
                    let mut immediate = e.kind() == io::ErrorKind::ConnectionReset;
                    let sent = io_tx.send(Event::Device(TransportEvent::Disconnected(e)));
                    if sent.is_err() || no_reconnect {
                        return;
                    }
                    loop {
                        if !immediate {
                            thread::sleep(Duration::from_millis(250));
                        }
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Ok(path) = transport.reconnect() {
                            break TransportEvent::Reconnected(path);
                        }
                        immediate = false;
                    }
                }
            };
            if io_tx.send(Event::Device(event)).is_err() {
                return;
            }
        }
    });
    let _io = IoThread(stop, Some(io));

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
        let input_tx = tx.clone();
        thread::spawn(move || {
            let mut stdin = io::stdin().lock();
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = stdin.read(&mut buf) {
                if input_tx.send(Event::Stdin(buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        });
    }

    let mut last_rx = started;
    let mut rx_bytes: u64 = 0;
    let mut tx_bytes: u64 = 0;
    let mut prefix = false;
    let mut line_start = true;
    let mut stdout = Screen {
        out: io::stdout().lock(),
        line: Vec::new(),
        extra: Vec::new(),
        tty,
        add_cr,
        last: 0,
        pending: Vec::new(),
        since: None,
    };
    let mut status = if tty && args.status {
        let multiplexor = std::env::var_os("TMUX").is_some()
            || std::env::var_os("STY").is_some()
            || std::env::var("TERM")
                .is_ok_and(|term| term.starts_with("screen") || term.starts_with("tmux"));
        if multiplexor {
            notice(
                &mut stdout,
                line_start,
                "status line: off in tmux/screen, where it breaks scrollback",
            )?;
            None
        } else {
            let (cols, rows) = crossterm::terminal::size()?;
            (rows >= 2)
                .then(|| StatusLine::new(&mut stdout, cols, rows))
                .transpose()?
        }
    } else {
        None
    };
    let mut redraw = true;
    let mut drawn = Instant::now();
    let mut text = String::new();
    let mut elf_asked = false;
    let mut last = 0;
    let mut flush_at: Option<Instant> = None;
    let mut lost: Option<io::Error> = None;
    let result = loop {
        if let Some(status) = &status {
            if redraw || drawn.elapsed() >= STATUS_EVERY {
                let state = if lost.is_some() {
                    "disconnected"
                } else {
                    "connected"
                };
                let modes: Vec<_> = [
                    (hex, "HEX"),
                    (log.is_some(), "LOG"),
                    (lines.timestamp != Timestamp::Off, "TS"),
                    (echo, "ECHO"),
                ]
                .into_iter()
                .filter_map(|(on, mode)| on.then_some(mode))
                .collect();
                status.draw(
                    &mut stdout,
                    &format!(
                        " {device} | {state} | RX {rx_bytes} TX {tx_bytes} | {}",
                        modes.join(" ")
                    ),
                )?;
                drawn = Instant::now();
                redraw = false;
            }
        }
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
                // At MAX_BATCH mid-burst, a partial line waits for the rest.
                let idle = Instant::now() >= last_rx + quiet;
                if idle {
                    channels.with(&mut text, |decoder, text| decoder.flush(text));
                }
                show(
                    &mut stdout,
                    &mut text,
                    &mut line_start,
                    &mut lines,
                    &mut log,
                    Instant::now(),
                    idle,
                )?;
                if tty {
                    preview(&mut stdout, &channels)?;
                }
                flush_at = (!idle).then(|| last_rx + quiet);
                redraw |= idle;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };
        redraw |= !matches!(ev, Event::Device(TransportEvent::Data(..)));

        match ev {
            Event::Device(TransportEvent::Data(data, now, source)) => {
                if let Some(log) = &mut log {
                    log.rx(&data)?;
                }
                last_rx = now;
                rx_bytes += data.len() as u64;
                #[cfg(feature = "defmt")]
                let defmt = match args.decode {
                    Decode::Defmt => true,
                    Decode::Auto => source.as_ref().is_some_and(|source| source.name == "defmt"),
                    Decode::Text => false,
                };
                #[cfg(not(feature = "defmt"))]
                let defmt = false;
                if defmt && !hex && firmware.is_none() && !elf_asked {
                    elf_asked = true;
                    tell(
                        &mut stdout,
                        line_start,
                        "channel defmt isn't decoded: pass the running firmware's ELF with --elf",
                    )?;
                }
                channels.select(source, &mut text, || {
                    pipeline::decoder(hex, firmware.filter(|_| defmt))
                });
                // --map would change defmt frames.
                let map: &[Map] = if defmt { &[] } else { &args.map };
                channels.with(&mut text, |decoder, text| {
                    display(decoder, map, &mut last, hex, &data, text)
                });
                render(
                    &mut stdout,
                    &mut text,
                    &mut line_start,
                    &mut lines,
                    &mut log,
                    now,
                    false,
                )?;
                flush_at = Some(stdout.due(now, quiet));
            }
            Event::Device(TransportEvent::Disconnected(e)) => {
                channels.with(&mut text, |decoder, text| decoder.flush(text));
                show(
                    &mut stdout,
                    &mut text,
                    &mut line_start,
                    &mut lines,
                    &mut log,
                    Instant::now(),
                    true,
                )?;
                flush_at = None;
                if args.no_reconnect {
                    // Not an io::Error: main takes BrokenPipe for a closed stdout.
                    break Err(anyhow!("device disconnected: {e}"));
                }
                if let Some(log) = &mut log {
                    log.message("--- disconnected ---", Instant::now())?;
                }
                marker(&mut stdout, tty, line_start, "disconnected")?;
                lost = Some(e);
            }
            Event::Device(TransportEvent::Reconnected(path)) => {
                lost = None;
                if !hex {
                    channels.clear();
                }
                device = format!("{path}{settings}");
                if let Some(log) = &mut log {
                    log.message(&format!("--- reconnected ({path}) ---"), Instant::now())?;
                }
                marker(
                    &mut stdout,
                    tty,
                    line_start,
                    &format!("reconnected ({path})"),
                )?;
            }
            Event::Stdin(data) => {
                if args.log_tx {
                    if let Some(log) = &mut log {
                        log.tx(&data, Instant::now())?;
                    }
                }
                let _ = out_tx.send(Out::Data(data));
            }
            Event::Notice(msg) => tell(&mut stdout, line_start, &msg)?,
            Event::Elf(path) => {
                #[cfg(feature = "defmt")]
                if args.decode == Decode::Auto && last_elf != path {
                    firmware = match path.as_deref().map(load).transpose() {
                        Ok(firmware) => firmware.flatten(),
                        Err(error) => {
                            elf_asked = true;
                            tell(&mut stdout, line_start, &format!("{error:#}"))?;
                            None
                        }
                    };
                    last_elf = path;
                    if !hex {
                        channels.clear();
                    }
                }
                #[cfg(not(feature = "defmt"))]
                let _ = path;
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
                        if args.log_tx {
                            if let Some(log) = &mut log {
                                log.tx(&data, Instant::now())?;
                            }
                        }
                        if echo {
                            if hex {
                                channels.select(None, &mut text, || pipeline::decoder(true, None));
                                channels.with(&mut text, |decoder, text| {
                                    display(decoder, &args.map, &mut last, true, &data, text)
                                });
                            } else {
                                // Typed text isn't part of the device's stream, such as a defmt frame.
                                display(
                                    &mut Text::default(),
                                    &args.map,
                                    &mut last,
                                    false,
                                    &data,
                                    &mut text,
                                );
                            }
                            let now = Instant::now();
                            render(
                                &mut stdout,
                                &mut text,
                                &mut line_start,
                                &mut lines,
                                &mut log,
                                now,
                                false,
                            )?;
                            flush_at = Some(stdout.due(now, quiet));
                        }
                        let _ = out_tx.send(Out::Data(data));
                    }
                } else {
                    prefix = false;
                    if let [digit @ b'0'..=b'9'] = data.as_slice() {
                        let _ = out_tx.send(Out::Channel(Some(usize::from(digit - b'0'))));
                        continue;
                    }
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
                                    line_start,
                                    &format!("Ctrl-T {key_name:<6}  {desc}"),
                                )?;
                            }
                            notice(
                                &mut stdout,
                                line_start,
                                "Ctrl-T 0-9     show RTT up channel 0-9",
                            )?;
                        }
                        Command::Clear => {
                            // `replay` redraws the line with the waiting output in it.
                            stdout.draw()?;
                            stdout.write_all(b"\x1b[2J\x1b[H")?;
                            stdout.replay()?;
                            stdout.flush()?;
                        }
                        Command::Hex => {
                            channels.with(&mut text, |decoder, text| decoder.finish(text));
                            show(
                                &mut stdout,
                                &mut text,
                                &mut line_start,
                                &mut lines,
                                &mut log,
                                Instant::now(),
                                true,
                            )?;
                            hex = !hex;
                            lines.hex = hex;
                            channels.clear();
                            notice(
                                &mut stdout,
                                line_start,
                                if hex { "hex view: on" } else { "hex view: off" },
                            )?;
                        }
                        Command::Timestamp => {
                            lines.timestamp = match lines.timestamp {
                                Timestamp::Off => Timestamp::Abs,
                                Timestamp::Abs => Timestamp::Rel,
                                Timestamp::Rel => Timestamp::Delta,
                                Timestamp::Delta => Timestamp::Off,
                            };
                            if args.log_timestamp.is_none() {
                                if let Some(log) = &mut log {
                                    log.lines.timestamp = lines.timestamp;
                                }
                            }
                            let value = lines.timestamp.to_possible_value().unwrap();
                            notice(
                                &mut stdout,
                                line_start,
                                &format!("timestamps: {}", value.get_name()),
                            )?;
                        }
                        Command::Log => {
                            let now = Instant::now();
                            if let Some(current) = log.take() {
                                current.finish(now)?;
                                notice(&mut stdout, line_start, "logging: off")?;
                            } else {
                                let path = args.log.clone().unwrap_or_else(|| {
                                    let name = port.rsplit(['/', '\\']).next().unwrap_or(port);
                                    PathBuf::from(format!(
                                        "scat-{}-{}.log",
                                        name,
                                        jiff::ZonedDateTime::now().strftime("%Y%m%d-%H%M%S")
                                    ))
                                });
                                match open_log(&path, lines.timestamp) {
                                    Ok(opened) => {
                                        log = Some(opened);
                                        notice(
                                            &mut stdout,
                                            line_start,
                                            &format!("logging to {}", path.display()),
                                        )?;
                                    }
                                    Err(error) => notice(
                                        &mut stdout,
                                        line_start,
                                        &format!("log {}: {error}", path.display()),
                                    )?,
                                }
                            }
                        }
                        Command::Echo => {
                            echo = !echo;
                            notice(
                                &mut stdout,
                                line_start,
                                if echo {
                                    "local echo: on"
                                } else {
                                    "local echo: off"
                                },
                            )?;
                        }
                        Command::Channels => {
                            let _ = out_tx.send(Out::Channels);
                        }
                        Command::AllChannels => {
                            if args.log_raw {
                                notice(
                                    &mut stdout,
                                    line_start,
                                    "all channels: not with --log-raw, which can't tell them apart",
                                )?;
                                continue;
                            }
                            let _ = out_tx.send(Out::Channel(None));
                        }
                        Command::Stats => {
                            let s = started.elapsed().as_secs();
                            notice(
                                &mut stdout,
                                line_start,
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
                                if args.log_tx {
                                    if let Some(log) = &mut log {
                                        log.tx(&data, Instant::now())?;
                                    }
                                }
                                let _ = out_tx.send(Out::Data(data));
                            }
                        }
                        Command::Dtr => {
                            let on = !dtr;
                            send(&out_tx, [Out::Dtr(on)], &mut dtr, &mut rts);
                            notice(
                                &mut stdout,
                                line_start,
                                if on { "DTR: on" } else { "DTR: off" },
                            )?;
                        }
                        Command::Rts => {
                            let on = !rts;
                            send(&out_tx, [Out::Rts(on)], &mut dtr, &mut rts);
                            notice(
                                &mut stdout,
                                line_start,
                                if on { "RTS: on" } else { "RTS: off" },
                            )?;
                        }
                        Command::Break => {
                            if lost.is_some() {
                                continue;
                            }
                            send(
                                &out_tx,
                                [Out::Break(true), Out::Wait(BREAK), Out::Break(false)],
                                &mut dtr,
                                &mut rts,
                            );
                            notice(&mut stdout, line_start, "break sent")?;
                        }
                        Command::Reset => {
                            if lost.is_some() {
                                continue;
                            }
                            send(&out_tx, reset_steps(dtr, rts), &mut dtr, &mut rts);
                            let value = args.reset.to_possible_value().unwrap();
                            let name = if has_lines { value.get_name() } else { "probe" };
                            notice(&mut stdout, line_start, &format!("reset: {name}"))?;
                        }
                    }
                }
            }
            Event::Input(crossterm::event::Event::Resize(cols, rows)) => {
                if let Some(status) = &mut status {
                    status.resize(&mut stdout, cols, rows)?;
                }
            }
            Event::Input(_) => {}
        }
    };
    channels.with(&mut text, |decoder, text| decoder.finish(text));
    show(
        &mut stdout,
        &mut text,
        &mut line_start,
        &mut lines,
        &mut log,
        Instant::now(),
        true,
    )?;
    // Else the shell prompt goes on the device's unfinished line.
    if tty && !line_start {
        stdout.write_all(b"\r\n")?;
        stdout.flush()?;
    }
    if let Some(log) = log {
        log.finish(Instant::now())?;
    }
    result
}

/// Stops the I/O thread on every return from `run`, so the transport is dropped:
/// an RTT probe session takes the target out of debug mode on drop.
struct IoThread(Arc<AtomicBool>, Option<thread::JoinHandle<()>>);

impl Drop for IoThread {
    fn drop(&mut self) {
        // A RAM scan for the RTT block can take a while; don't hang on exit.
        const WAIT: Duration = Duration::from_secs(2);
        self.0.store(true, Ordering::Relaxed);
        let deadline = Instant::now() + WAIT;
        while self.1.as_ref().is_some_and(|io| !io.is_finished()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn send(
    out_tx: &mpsc::Sender<Out>,
    steps: impl IntoIterator<Item = Out>,
    dtr: &mut bool,
    rts: &mut bool,
) {
    for out in steps {
        match &out {
            Out::Dtr(on) => *dtr = *on,
            Out::Rts(on) => *rts = *on,
            _ => {}
        }
        let _ = out_tx.send(out);
    }
}

fn steps(reset: Reset, dtr: bool, rts: bool, usb_jtag: bool) -> Vec<Out> {
    match reset {
        Reset::DtrPulse => vec![Out::Dtr(!dtr), Out::Wait(PULSE), Out::Dtr(dtr)],
        Reset::RtsPulse => vec![Out::Rts(!rts), Out::Wait(PULSE), Out::Rts(rts)],
        Reset::Esp32Reset => vec![
            Out::Dtr(false),
            Out::Rts(true),
            Out::Wait(PULSE),
            Out::Rts(false),
        ],
        // esptool's USBJTAGSerialReset.
        Reset::Esp32Bootloader if usb_jtag => vec![
            Out::Rts(false),
            Out::Dtr(false),
            Out::Wait(PULSE),
            Out::Dtr(true),
            Out::Rts(false),
            Out::Wait(PULSE),
            Out::Rts(true),
            Out::Dtr(false),
            Out::Wait(PULSE),
            Out::Dtr(false),
            Out::Rts(false),
        ],
        Reset::Esp32Bootloader => vec![
            Out::Dtr(false),
            Out::Rts(true),
            Out::Wait(PULSE),
            Out::Dtr(true),
            Out::Rts(false),
            Out::Wait(Duration::from_millis(50)),
            Out::Dtr(false),
        ],
    }
}

/// Adds a CR to each LF without one; `last` is the byte before `data`.
fn lf_to_crlf(data: &[u8], last: &mut u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &byte in data {
        if byte == b'\n' && *last != b'\r' {
            out.push(b'\r');
        }
        out.push(byte);
        *last = byte;
    }
    out
}

/// Applies the incoming `--map` rules to device bytes (text view only).
fn map_incoming(map: &[Map], data: &[u8], last: &mut u8) -> Vec<u8> {
    let mut mapped = Vec::with_capacity(data.len());
    for &byte in data {
        if byte == b'\r' && map.contains(&Map::Igncr) {
            continue;
        }
        mapped.push(if byte == b'\r' && map.contains(&Map::Icrnl) {
            b'\n'
        } else {
            byte
        });
    }
    if map.contains(&Map::Inlcrnl) {
        mapped = lf_to_crlf(&mapped, last);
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

/// The longest device output waits to be drawn while the device keeps sending.
const MAX_BATCH: Duration = Duration::from_millis(50);

/// Stdout that keeps the unfinished line as printed, so a message can move it below itself.
struct Screen<'a> {
    out: io::StdoutLock<'a>,
    line: Vec<u8>,
    /// The decoder's latest preview, drawn after `line`.
    extra: Vec<u8>,
    tty: bool,
    /// Add the CR a bare LF lacks; not to `text`, which the log also takes.
    add_cr: bool,
    /// The last byte rendered.
    last: u8,
    /// Rendered output not drawn yet: a shell's redraw (erase the prompt, print a log line,
    /// print the prompt) arrives in pieces, and drawn at once it doesn't blink.
    pending: Vec<u8>,
    since: Option<Instant>,
}

impl Screen<'_> {
    fn replay(&mut self) -> io::Result<()> {
        let line = [self.line.as_slice(), &self.extra].concat();
        self.out.write_all(&line)
    }

    /// When to draw: once the device is quiet, or MAX_BATCH after output began to wait.
    fn due(&self, now: Instant, quiet: Duration) -> Instant {
        (now + quiet).min(self.since.unwrap_or(now) + MAX_BATCH)
    }

    fn draw(&mut self) -> io::Result<()> {
        self.since = None;
        let pending = std::mem::take(&mut self.pending);
        if self.tty && !pending.is_empty() {
            // Synchronized output: terminals that know it draw the batch as one frame.
            self.out
                .write_all(&[b"\x1b[?2026h", pending.as_slice(), b"\x1b[?2026l"].concat())?;
        } else {
            self.out.write_all(&pending)?;
        }
        self.out.flush()
    }
}

impl Write for Screen<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.out.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn preview(out: &mut Screen, channels: &Channels) -> io::Result<()> {
    let mut extra = String::new();
    channels.preview(&mut extra);
    out.write_all(extra.as_bytes())?;
    out.extra = extra.into_bytes();
    out.flush()
}

fn display(
    decoder: &mut dyn Decoder,
    map: &[Map],
    last: &mut u8,
    hex: bool,
    data: &[u8],
    text: &mut String,
) {
    if hex || map.is_empty() {
        decoder.decode(data, text);
    } else {
        decoder.decode(&map_incoming(map, data, last), text);
    }
}

/// Renders and draws `text`, with what was waiting.
fn show(
    out: &mut Screen,
    text: &mut String,
    line_start: &mut bool,
    lines: &mut Lines,
    log: &mut Option<Log>,
    now: Instant,
    flush: bool,
) -> io::Result<()> {
    render(out, text, line_start, lines, log, now, flush)?;
    out.draw()
}

/// Logs and stamps `text` as it arrives, but leaves drawing it to `Screen::draw`.
fn render(
    out: &mut Screen,
    text: &mut String,
    line_start: &mut bool,
    lines: &mut Lines,
    log: &mut Option<Log>,
    now: Instant,
    flush: bool,
) -> io::Result<()> {
    if let Some(log) = log {
        log.text(&text[log.logged..], now)?;
    }
    let mut shown = Vec::new();
    lines.write(&mut shown, text, line_start, now, flush)?;
    if let Some(log) = log {
        log.logged = text.len();
    }
    if out.add_cr {
        shown = lf_to_crlf(&shown, &mut out.last);
    }
    // Only a terminal replays the line; a CR restarts what it shows.
    match shown
        .iter()
        .rposition(|&byte| byte == b'\n' || byte == b'\r')
    {
        _ if !out.tty => {}
        Some(end) if shown[end] == b'\n' => {
            out.line = shown[end + 1..].to_vec();
            out.extra.clear();
        }
        Some(end) => out.line = shown[end..].to_vec(),
        None => out.line.extend_from_slice(&shown),
    }
    if !shown.is_empty() {
        out.since.get_or_insert(now);
        out.pending.extend_from_slice(&shown);
    }
    Ok(())
}

fn notice(out: &mut Screen, line_start: bool, msg: &str) -> io::Result<()> {
    message(out, line_start, &format!("[scat] {msg}"))
}

/// A notice that stays out of redirected output.
fn tell(out: &mut Screen, line_start: bool, msg: &str) -> io::Result<()> {
    if out.tty {
        return notice(out, line_start, msg);
    }
    eprintln!("[scat] {msg}");
    Ok(())
}

fn marker(out: &mut Screen, tty: bool, line_start: bool, msg: &str) -> io::Result<()> {
    if tty {
        message(out, line_start, &format!("--- {msg} ---"))
    } else {
        writeln!(io::stderr(), "--- {msg} ---")
    }
}

/// Prints `msg` on lines of its own, moving the unfinished line below it.
fn message(out: &mut Screen, line_start: bool, msg: &str) -> io::Result<()> {
    // `line` and `line_start` already count the waiting output.
    out.draw()?;
    if !line_start {
        let cols = crossterm::terminal::size().map_or(usize::MAX, |(cols, _)| cols.max(1).into());
        let line = String::from_utf8_lossy(&out.line);
        // Overestimating would erase earlier output; underestimating leaves a remnant.
        let (mut col, mut width) = (0usize, 0);
        for c in strip(&mut Escape::None, &line).chars() {
            match c {
                '\r' => col = 0,
                '\x08' => col = col.saturating_sub(1),
                c if !c.is_control() => {
                    col += 1;
                    width = width.max(col);
                }
                _ => {}
            }
        }
        // The cursor ends the text; a preview may wrap below it.
        let up = width.saturating_sub(1) / cols;
        write!(out, "{}\r\x1b[J", "\x1b[A".repeat(up))?;
    }
    write!(out, "\r{msg}\r\n")?;
    out.replay()?;
    out.flush()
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
        for (map, data, expected) in [
            (&[][..], &b"a\rb"[..], &b"a\rb"[..]),
            (&[Map::Icrnl], b"a\rb", b"a\nb"),
            (&[Map::Igncr], b"a\r\nb", b"a\nb"),
            (&[Map::Inlcrnl], b"a\nb\r\n\n", b"a\r\nb\r\n\r\n"),
            (&[Map::Icrnl, Map::Inlcrnl], b"\r", b"\r\n"),
        ] {
            assert_eq!(map_incoming(map, data, &mut 0), expected);
        }
    }

    #[test]
    fn keeps_crlf_split_between_reads() {
        let mut last = 0;
        assert_eq!(lf_to_crlf(b"a\r", &mut last), b"a\r");
        assert_eq!(lf_to_crlf(b"\nb", &mut last), b"\nb");
        assert_eq!(lf_to_crlf(b"\n", &mut last), b"\r\n");
    }

    #[test]
    fn reset_pulses_restore_state() {
        for dtr in [false, true] {
            let result = steps(Reset::DtrPulse, dtr, false, false);
            assert_eq!(result[0], Out::Dtr(!dtr));
            assert_eq!(result[2], Out::Dtr(dtr));
        }
        for rts in [false, true] {
            let result = steps(Reset::RtsPulse, false, rts, false);
            assert_eq!(result[0], Out::Rts(!rts));
            assert_eq!(result[2], Out::Rts(rts));
        }
    }

    #[test]
    fn esp32_bootloader_ends_with_lines_off() {
        let result = steps(Reset::Esp32Bootloader, true, true, false);
        assert!(result.ends_with(&[
            Out::Rts(false),
            Out::Wait(Duration::from_millis(50)),
            Out::Dtr(false)
        ]));
        let result = steps(Reset::Esp32Bootloader, true, true, true);
        assert!(result.ends_with(&[Out::Dtr(false), Out::Rts(false)]));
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
