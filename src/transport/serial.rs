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
use serialport::{ErrorKind, SerialPort};
use std::io;
use std::time::Duration;

#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;

use super::{Controls, Transport};
use crate::cli::{DataBits, Parity, StopBits};

pub struct SerialTransport {
    builder: serialport::SerialPortBuilder,
    port: Box<dyn SerialPort>,
    description: String,
}

impl SerialTransport {
    pub fn open(
        port_name: &str,
        baud_rate: u32,
        data_bits: DataBits,
        stop_bits: StopBits,
        parity: Parity,
    ) -> Result<Self> {
        #[cfg(target_os = "macos")]
        if let Some(rest) = port_name.strip_prefix("/dev/tty.") {
            eprintln!(
                "warning: {port_name} is a dial-in device that waits for carrier detect; use /dev/cu.{rest} instead"
            );
        }

        let builder = serialport::new(port_name, baud_rate)
            .data_bits(data_bits.into())
            .stop_bits(stop_bits.into())
            .parity(parity.into())
            .flow_control(serialport::FlowControl::None)
            .timeout(Duration::from_millis(10));
        let port = builder
            .clone()
            .open()
            .map_err(|e| open_error(port_name, e))?;

        let _ = port.clear(serialport::ClearBuffer::All);

        let description = format!(
            "{} {} {}{}{}",
            port_name,
            baud_rate,
            u8::from(serialport::DataBits::from(data_bits)),
            match parity {
                Parity::None => 'N',
                Parity::Odd => 'O',
                Parity::Even => 'E',
            },
            u8::from(serialport::StopBits::from(stop_bits))
        );

        Ok(Self {
            builder,
            port,
            description,
        })
    }
}

impl Transport for SerialTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.port.read(buf) {
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(0)
            }
            result => result,
        }
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let mut rest = data;
        while !rest.is_empty() {
            match self.port.write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn describe(&self) -> String {
        self.description.clone()
    }

    fn reconnect(&mut self) -> anyhow::Result<()> {
        self.port = self.builder.clone().open()?;
        Ok(())
    }

    fn controls(&mut self) -> Option<&mut dyn Controls> {
        Some(self)
    }
}

fn open_error(port: &str, e: serialport::Error) -> anyhow::Error {
    let message = match e.kind {
        #[cfg(unix)]
        ErrorKind::Io(io::ErrorKind::NotFound) => not_found_message(port),
        ErrorKind::Io(io::ErrorKind::PermissionDenied) => permission_denied_message(port),
        #[cfg(unix)]
        ErrorKind::NoDevice => busy_message(port),
        #[cfg(windows)]
        ErrorKind::NoDevice if port_exists(port) => busy_message(port),
        #[cfg(windows)]
        ErrorKind::NoDevice => not_found_message(port),
        _ => format!("cannot open {port}: {e}"),
    };

    anyhow!(message)
}

fn available_port_names() -> Vec<String> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|port| port.port_name)
        .collect()
}

fn close_matches(port: &str, names: &[String]) -> Vec<String> {
    let stem = port
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_ascii_lowercase();
    names
        .iter()
        .filter(|name| name.to_ascii_lowercase().starts_with(&stem))
        .cloned()
        .collect()
}

fn not_found_message(port: &str) -> String {
    let names = available_port_names();
    let matches = close_matches(port, &names);
    let mut message = format!("port {port} not found");
    if !matches.is_empty() {
        message.push_str(&format!("\nsimilar ports: {}", matches.join(", ")));
    }
    message.push_str("\nrun 'scat --list' to see available ports");
    message
}

fn permission_denied_message(port: &str) -> String {
    #[cfg(target_os = "linux")]
    {
        let group = std::fs::metadata(port)
            .ok()
            .and_then(|m| {
                group_name(&std::fs::read_to_string("/etc/group").ok()?, m.gid())
                    .filter(|&g| g != "root")
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "dialout".to_owned());
        format!(
            "permission denied opening {port}\nadd yourself to the '{group}' group: sudo usermod -aG {group} $USER\nthen log out and back in (or add a udev rule granting access to the device)"
        )
    }
    #[cfg(not(target_os = "linux"))]
    format!("permission denied opening {port}")
}

fn busy_message(port: &str) -> String {
    let mut message = format!("port {port} is busy");
    if let Some((pid, comm)) = port_holder(port) {
        message.push_str(&format!(" (used by {comm} pid {pid})"));
    }
    message
}

#[cfg(windows)]
fn port_exists(port: &str) -> bool {
    available_port_names()
        .iter()
        .any(|name| name.eq_ignore_ascii_case(port.trim_start_matches(r"\\.\")))
}

#[cfg(target_os = "linux")]
fn group_name(etc_group: &str, gid: u32) -> Option<&str> {
    etc_group.lines().find_map(|line| {
        let fields: Vec<_> = line.splitn(4, ':').collect();
        (fields.len() == 4 && fields[2].parse::<u32>().ok() == Some(gid)).then_some(fields[0])
    })
}

#[cfg(target_os = "linux")]
fn port_holder(port: &str) -> Option<(u32, String)> {
    let target = std::fs::canonicalize(port).ok()?;
    for process in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        for fd in std::fs::read_dir(process.path().join("fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if std::fs::read_link(fd.path()).ok().as_ref() == Some(&target) {
                let comm = std::fs::read_to_string(process.path().join("comm")).unwrap_or_default();
                return Some((pid, comm.trim().to_owned()));
            }
        }
    }
    None
}

#[cfg(all(unix, not(target_os = "linux")))]
fn port_holder(port: &str) -> Option<(u32, String)> {
    let output = std::process::Command::new("lsof")
        .args(["-F", "pc", "--", port])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut pid = None;
    for line in stdout.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse().ok();
        } else if let Some(comm) = line.strip_prefix('c') {
            if let Some(pid) = pid {
                return Some((pid, comm.to_owned()));
            }
        }
    }
    None
}

#[cfg(windows)]
fn port_holder(_port: &str) -> Option<(u32, String)> {
    None
}

impl Controls for SerialTransport {
    fn set_dtr(&mut self, on: bool) -> io::Result<()> {
        self.port
            .write_data_terminal_ready(on)
            .map_err(io::Error::from)
    }

    fn set_rts(&mut self, on: bool) -> io::Result<()> {
        self.port.write_request_to_send(on).map_err(io::Error::from)
    }

    fn set_break(&mut self, on: bool) -> io::Result<()> {
        if on {
            self.port.set_break().map_err(io::Error::from)
        } else {
            self.port.clear_break().map_err(io::Error::from)
        }
    }
}

impl From<DataBits> for serialport::DataBits {
    fn from(data_bits: DataBits) -> Self {
        match data_bits {
            DataBits::Five => serialport::DataBits::Five,
            DataBits::Six => serialport::DataBits::Six,
            DataBits::Seven => serialport::DataBits::Seven,
            DataBits::Eight => serialport::DataBits::Eight,
        }
    }
}

impl From<StopBits> for serialport::StopBits {
    fn from(stop_bits: StopBits) -> Self {
        match stop_bits {
            StopBits::One => serialport::StopBits::One,
            StopBits::Two => serialport::StopBits::Two,
        }
    }
}

impl From<Parity> for serialport::Parity {
    fn from(parity: Parity) -> Self {
        match parity {
            Parity::None => serialport::Parity::None,
            Parity::Odd => serialport::Parity::Odd,
            Parity::Even => serialport::Parity::Even,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_matches_uses_stem() {
        let names = ["/dev/ttyUSB0".to_owned(), "/dev/ttyACM0".to_owned()];
        assert_eq!(close_matches("/dev/ttyUSB1", &names), ["/dev/ttyUSB0"]);
    }

    #[test]
    fn close_matches_is_case_insensitive() {
        let names = ["com3".to_owned()];
        assert_eq!(close_matches("COM7", &names), ["com3"]);
    }

    #[test]
    fn close_matches_returns_empty_without_match() {
        let names = ["/dev/ttyACM0".to_owned()];
        assert!(close_matches("/dev/ttyUSB1", &names).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn group_name_finds_gid() {
        let groups = "root:x:0:\ndialout:x:20:user\nuser:x:1000:";
        assert_eq!(group_name(groups, 20), Some("dialout"));
        assert_eq!(group_name(groups, 42), None);
    }

    #[test]
    fn parity_maps_to_serialport_parity() {
        assert_eq!(
            serialport::Parity::from(Parity::None),
            serialport::Parity::None
        );
        assert_eq!(
            serialport::Parity::from(Parity::Odd),
            serialport::Parity::Odd
        );
        assert_eq!(
            serialport::Parity::from(Parity::Even),
            serialport::Parity::Even
        );
    }

    #[test]
    fn data_bits_maps_to_serialport_data_bits() {
        assert_eq!(
            serialport::DataBits::from(DataBits::Five),
            serialport::DataBits::Five
        );
        assert_eq!(
            serialport::DataBits::from(DataBits::Six),
            serialport::DataBits::Six
        );
        assert_eq!(
            serialport::DataBits::from(DataBits::Seven),
            serialport::DataBits::Seven
        );
        assert_eq!(
            serialport::DataBits::from(DataBits::Eight),
            serialport::DataBits::Eight
        );
    }

    #[test]
    fn stop_bits_maps_to_serialport_stop_bits() {
        assert_eq!(
            serialport::StopBits::from(StopBits::One),
            serialport::StopBits::One
        );
        assert_eq!(
            serialport::StopBits::from(StopBits::Two),
            serialport::StopBits::Two
        );
    }
}
