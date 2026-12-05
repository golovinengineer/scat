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

pub mod serial;

use std::io;

#[allow(dead_code)] // used by the session loop (#7)
pub trait Transport: Send {
    /// A timeout returns Ok(0).
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&mut self, data: &[u8]) -> io::Result<()>;
    /// Short description for the status line.
    fn describe(&self) -> String;
    fn reconnect(&mut self) -> anyhow::Result<()>;
    fn controls(&mut self) -> Option<&mut dyn Controls> {
        None
    }
}

#[allow(dead_code)] // used by the session loop (#7)
pub trait Controls {
    fn set_dtr(&mut self, on: bool) -> io::Result<()>;
    fn set_rts(&mut self, on: bool) -> io::Result<()>;
    fn set_break(&mut self, on: bool) -> io::Result<()>;
}

#[allow(dead_code)] // used by the session loop (#7)
pub enum TransportEvent {
    Data(Vec<u8>),
    Disconnected,
    Reconnected,
    Error(io::Error),
}
