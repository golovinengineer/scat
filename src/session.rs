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

use crate::pipeline::Decoder;
use crate::term::{key_to_bytes, RawMode};
use crate::transport::{Transport, TransportEvent};

enum Event {
    Device(TransportEvent),
    Input(crossterm::event::Event),
    Quit,
}

pub fn run(mut transport: Box<dyn Transport>, mut decoder: Box<dyn Decoder>) -> Result<()> {
    const IDLE: Duration = Duration::from_millis(50);
    println!(
        "Connected to {}. Press Ctrl-T q to quit.",
        transport.describe()
    );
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

    let mut prefix = false;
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
                show(&mut stdout, &mut text)?;
                flush_at = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };

        match ev {
            Event::Device(TransportEvent::Data(data)) => {
                decoder.decode(&data, &mut text);
                show(&mut stdout, &mut text)?;
                flush_at = Some(Instant::now() + IDLE);
            }
            Event::Device(TransportEvent::Error(e)) => break Err(e.into()),
            Event::Device(_) => {}
            Event::Quit => break Ok(()),
            Event::Input(crossterm::event::Event::Key(key)) => {
                let Some(data) = key_to_bytes(key) else {
                    continue;
                };
                if prefix {
                    prefix = false;
                    if data == b"q" {
                        break Ok(());
                    }
                    if data == [0x14] {
                        let _ = out_tx.send(data);
                    }
                } else if data == [0x14] {
                    prefix = true;
                } else {
                    let _ = out_tx.send(data);
                }
            }
            Event::Input(_) => {}
        }
    };
    decoder.flush(&mut text);
    show(&mut stdout, &mut text)?;
    result
}

fn show(out: &mut impl Write, text: &mut String) -> io::Result<()> {
    out.write_all(text.as_bytes())?;
    text.clear();
    out.flush()
}
