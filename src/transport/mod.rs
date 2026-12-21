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

#[cfg(feature = "rtt")]
pub mod rtt;
pub mod serial;

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The RTT up channel that data came from.
#[derive(Clone)]
pub struct Source {
    pub number: usize,
    pub name: String,
    /// Shown together with other channels.
    pub merged: bool,
}

pub trait Transport: Send {
    /// A timeout returns Ok(0). ConnectionReset means the target was reset but the link still works.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
    /// Resets the target through the debug probe.
    fn reset(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no debug probe on this transport",
        ))
    }
    /// Short description for the status line.
    fn describe(&self) -> String;
    /// Tries once to find and reopen the device; returns its current path.
    fn reconnect(&mut self) -> anyhow::Result<String>;
    /// Silence from the device that ends a burst, so the burst is drawn as one frame.
    fn quiet(&self) -> Duration;
    /// Whether devices commonly end lines with a bare LF, which a raw terminal draws as a staircase.
    fn bare_lf(&self) -> bool {
        false
    }
    /// The channel of the last read.
    fn source(&self) -> Option<Source> {
        None
    }
    /// The running firmware's ELF, None if unknown; given each time its control block is found.
    fn elf(&mut self) -> Option<Option<PathBuf>> {
        None
    }
    /// A message for the user, taken once.
    fn notice(&mut self) -> Option<String> {
        None
    }
    /// Shows one up channel, or all of them merged for None.
    fn select_channel(&mut self, _channel: Option<usize>) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no channels on this transport",
        ))
    }
    /// Queues a notice per channel.
    fn list_channels(&mut self) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no channels on this transport",
        ))
    }
    /// VID:PID of the USB device behind the transport.
    fn usb_id(&self) -> Option<(u16, u16)> {
        None
    }
    fn controls(&mut self) -> Option<&mut dyn Controls> {
        None
    }
}

pub trait Controls {
    fn set_dtr(&mut self, on: bool) -> io::Result<()>;
    fn set_rts(&mut self, on: bool) -> io::Result<()>;
    fn set_break(&mut self, on: bool) -> io::Result<()>;
}

pub enum TransportEvent {
    /// Bytes and when they were read.
    Data(Vec<u8>, Instant, Option<Source>),
    Disconnected(io::Error),
    Reconnected(String),
}
