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
use serialport::{ErrorKind, SerialPort, SerialPortInfo, SerialPortType, UsbPortInfo};
use std::io;
use std::time::Duration;

#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;

use super::{Controls, Transport};
use crate::cli::{Args, DataBits, Flow, Parity, StopBits};

pub struct SerialTransport {
    builder: serialport::SerialPortBuilder,
    port: Option<Box<dyn SerialPort>>,
    original: String,
    path: String,
    settings: String,
    usb: Option<UsbPortInfo>,
    location: Option<String>,
    dtr: Option<bool>,
    rts: Option<bool>,
    quiet: Duration,
}

/// Four characters of 10 bits: gaps inside a burst are shorter.
const QUIET_BITS: u64 = 40;
/// USB serial adapters deliver data in 1 ms frames, whatever the baud rate.
const MIN_QUIET: Duration = Duration::from_millis(5);
/// FTDI chips send a part-filled packet only when their 16 ms latency timer expires.
const FTDI_QUIET: Duration = Duration::from_millis(20);
const FTDI_VID: u16 = 0x0403;

impl SerialTransport {
    pub fn open(port_name: &str, args: &Args) -> Result<Self> {
        #[cfg(target_os = "macos")]
        if let Some(rest) = port_name.strip_prefix("/dev/tty.") {
            eprintln!(
                "warning: {port_name} is a dial-in device that waits for carrier detect; use /dev/cu.{rest} instead"
            );
        }

        let builder = serialport::new(port_name, args.baud)
            .data_bits(args.data_bits.into())
            .stop_bits(args.stop_bits.into())
            .parity(args.parity.into())
            .flow_control(args.flow.into())
            .timeout(Duration::from_millis(10));
        let mut port = builder
            .clone()
            .open()
            .map_err(|e| open_error(port_name, e))?;

        let _ = port.clear(serialport::ClearBuffer::All);
        apply_lines(port.as_mut(), args.dtr, args.rts);

        let settings = format!(
            "{} {}{}{}",
            args.baud,
            u8::from(serialport::DataBits::from(args.data_bits)),
            match args.parity {
                Parity::None => 'N',
                Parity::Odd => 'O',
                Parity::Even => 'E',
            },
            u8::from(serialport::StopBits::from(args.stop_bits))
        );

        // The path can be a symlink such as /dev/serial/by-id/...
        #[cfg(unix)]
        let name = std::fs::canonicalize(port_name)
            .map_or_else(|_| port_name.into(), |p| p.to_string_lossy().into_owned());
        #[cfg(windows)]
        let name = port_name.trim_start_matches(r"\\.\").to_ascii_uppercase();
        let ports = serialport::available_ports().unwrap_or_default();
        let mut usb = ports.iter().find_map(|info| match &info.port_type {
            SerialPortType::UsbPort(usb) if info.port_name == name => Some(usb.clone()),
            _ => None,
        });
        if let Some(usb) = &mut usb {
            // Cheap adapters share serial numbers such as "0001", which then identify nothing.
            if ports.iter().any(|info| {
                info.port_name != name
                    && same_side(&info.port_name, &name)
                    && matches!(&info.port_type, SerialPortType::UsbPort(other) if same_serial(usb, other))
            }) {
                usb.serial_number = None;
            }
        }
        let location = usb_location(&name);
        let min_quiet = if usb.as_ref().is_some_and(|usb| usb.vid == FTDI_VID) {
            FTDI_QUIET
        } else {
            MIN_QUIET
        };

        Ok(Self {
            builder,
            port: Some(port),
            original: port_name.to_owned(),
            path: port_name.to_owned(),
            settings,
            usb,
            location,
            dtr: args.dtr,
            rts: args.rts,
            // Baud 0 (pseudo-terminals on macOS) has no character time.
            quiet: (1_000_000 * QUIET_BITS)
                .checked_div(args.baud.into())
                .map_or(min_quiet, |micros| {
                    min_quiet.max(Duration::from_micros(micros))
                }),
        })
    }

    fn port(&mut self) -> io::Result<&mut (dyn SerialPort + 'static)> {
        self.port
            .as_deref_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "port disconnected"))
    }
}

/// Pseudo-terminals reject line control, so failures are ignored.
fn apply_lines(port: &mut dyn SerialPort, dtr: Option<bool>, rts: Option<bool>) {
    if let Some(on) = dtr {
        let _ = port.write_data_terminal_ready(on);
    }
    if let Some(on) = rts {
        let _ = port.write_request_to_send(on);
    }
}

/// macOS lists every device twice, as /dev/cu.X and /dev/tty.X.
fn same_side(a: &str, b: &str) -> bool {
    a.starts_with("/dev/tty.") == b.starts_with("/dev/tty.")
}

/// The product ID may differ: it can change between bootloader and application.
fn same_serial(a: &UsbPortInfo, b: &UsbPortInfo) -> bool {
    a.serial_number.as_deref().is_some_and(|serial| {
        // Windows devices without a serial number get one digit of their instance ID here.
        serial.len() > 1
            && b.serial_number.as_deref() == Some(serial)
            && a.vid == b.vid
            && a.interface == b.interface
    })
}

/// Finds the device by serial number, then by VID:PID and USB location.
fn pick_port(
    original: &str,
    usb: &UsbPortInfo,
    location: Option<&str>,
    ports: &[SerialPortInfo],
    location_of: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let find = |matches: &dyn Fn(&str, &UsbPortInfo) -> bool| {
        ports.iter().find_map(|info| match &info.port_type {
            SerialPortType::UsbPort(other)
                if same_side(&info.port_name, original) && matches(&info.port_name, other) =>
            {
                Some(info.port_name.clone())
            }
            _ => None,
        })
    };
    find(&|_, other| same_serial(usb, other)).or_else(|| {
        find(&|name, other| {
            location.is_some()
                && (other.vid, other.pid) == (usb.vid, usb.pid)
                && location_of(name).as_deref() == location
        })
    })
}

/// USB port and interface, e.g. "1-2:1.0".
#[cfg(target_os = "linux")]
fn usb_location(port_name: &str) -> Option<String> {
    let tty = port_name.strip_prefix("/dev/")?;
    let device = std::fs::canonicalize(format!("/sys/class/tty/{tty}/device")).ok()?;
    // ttyACM links to the USB interface, ttyUSB to a child of it.
    device
        .iter()
        .rev()
        .filter_map(|part| part.to_str())
        .find(|part| part.contains(':'))
        .map(str::to_owned)
}

/// Without a serial number, macOS and Windows tie the port name to the USB location,
/// so the original path covers this.
#[cfg(not(target_os = "linux"))]
fn usb_location(_port_name: &str) -> Option<String> {
    None
}

impl Transport for SerialTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.port()?.read(buf);
        match result {
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "port disconnected",
            )),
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
        let port = self.port()?;
        let mut rest = data;
        while !rest.is_empty() {
            match port.write(rest) {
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
        format!("{} {}", self.path, self.settings)
    }

    fn quiet(&self) -> Duration {
        self.quiet
    }

    fn reconnect(&mut self) -> anyhow::Result<String> {
        // Ports are opened exclusively: the old handle would block the new one.
        self.port = None;
        let path = self
            .usb
            .as_ref()
            .and_then(|usb| {
                pick_port(
                    &self.original,
                    usb,
                    self.location.as_deref(),
                    &serialport::available_ports().ok()?,
                    usb_location,
                )
            })
            .unwrap_or_else(|| self.original.clone());
        let mut port = self.builder.clone().path(&path).open()?;
        apply_lines(port.as_mut(), self.dtr, self.rts);
        self.port = Some(port);
        self.path = path.clone();
        Ok(path)
    }

    fn usb_id(&self) -> Option<(u16, u16)> {
        self.usb.as_ref().map(|usb| (usb.vid, usb.pid))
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
    message.push_str("\nrun 'scat list' to see available ports");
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
        self.dtr = Some(on);
        self.port()?
            .write_data_terminal_ready(on)
            .map_err(io::Error::from)
    }

    fn set_rts(&mut self, on: bool) -> io::Result<()> {
        self.rts = Some(on);
        let dtr = self.dtr.unwrap_or(false);
        let port = self.port()?;
        port.write_request_to_send(on)?;
        // usbser.sys only sends the line state to the device when DTR is written (as in esptool).
        if cfg!(windows) {
            port.write_data_terminal_ready(dtr)?;
        }
        Ok(())
    }

    fn set_break(&mut self, on: bool) -> io::Result<()> {
        if on {
            self.port()?.set_break().map_err(io::Error::from)
        } else {
            self.port()?.clear_break().map_err(io::Error::from)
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

impl From<Flow> for serialport::FlowControl {
    fn from(flow: Flow) -> Self {
        match flow {
            Flow::None => serialport::FlowControl::None,
            Flow::RtsCts => serialport::FlowControl::Hardware,
            Flow::XonXoff => serialport::FlowControl::Software,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(serial: Option<&str>, interface: u8) -> UsbPortInfo {
        UsbPortInfo {
            vid: 0x1234,
            pid: 0x5678,
            serial_number: serial.map(str::to_owned),
            manufacturer: None,
            product: None,
            interface: Some(interface),
        }
    }

    fn pick(device: UsbPortInfo, ports: &[(&str, UsbPortInfo)]) -> Option<String> {
        let ports: Vec<_> = ports
            .iter()
            .map(|(name, usb)| SerialPortInfo {
                port_name: name.to_string(),
                port_type: SerialPortType::UsbPort(usb.clone()),
            })
            .collect();
        // Fake locations: each port's is its own name; the device was at "/dev/ttyUSB1".
        pick_port(
            "/dev/ttyUSB0",
            &device,
            Some("/dev/ttyUSB1"),
            &ports,
            |name| Some(name.to_owned()),
        )
    }

    #[test]
    fn finds_device_by_serial_before_location() {
        let ports = [
            ("/dev/ttyUSB1", usb(Some("other"), 0)),
            ("/dev/ttyUSB2", usb(Some("abc"), 0)),
        ];
        assert_eq!(
            pick(usb(Some("abc"), 0), &ports).as_deref(),
            Some("/dev/ttyUSB2")
        );
    }

    #[test]
    fn finds_the_same_interface_of_a_device() {
        let ports = [
            ("/dev/ttyUSB2", usb(Some("abc"), 0)),
            ("/dev/ttyUSB3", usb(Some("abc"), 1)),
        ];
        assert_eq!(
            pick(usb(Some("abc"), 1), &ports).as_deref(),
            Some("/dev/ttyUSB3")
        );
    }

    #[test]
    fn finds_device_without_serial_by_location() {
        let ports = [
            ("/dev/ttyUSB2", usb(None, 0)),
            ("/dev/ttyUSB1", usb(None, 0)),
        ];
        assert_eq!(pick(usb(None, 0), &ports).as_deref(), Some("/dev/ttyUSB1"));
    }

    #[test]
    fn ignores_other_devices() {
        let mut other = usb(None, 0);
        other.pid = 1;
        let ports = [
            ("/dev/ttyUSB1", other),
            ("/dev/ttyUSB2", usb(Some("xyz"), 0)),
        ];
        assert_eq!(pick(usb(Some("abc"), 0), &ports), None);
    }

    #[test]
    fn keeps_to_callout_or_dial_in_names() {
        let ports = [
            ("/dev/tty.usbmodem1", usb(Some("abc"), 0)),
            ("/dev/cu.usbmodem1", usb(Some("abc"), 0)),
        ];
        assert_eq!(
            pick(usb(Some("abc"), 0), &ports).as_deref(),
            Some("/dev/cu.usbmodem1")
        );
    }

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

    #[test]
    fn flow_maps_to_serialport_flow_control() {
        assert_eq!(
            serialport::FlowControl::from(Flow::None),
            serialport::FlowControl::None
        );
        assert_eq!(
            serialport::FlowControl::from(Flow::RtsCts),
            serialport::FlowControl::Hardware
        );
        assert_eq!(
            serialport::FlowControl::from(Flow::XonXoff),
            serialport::FlowControl::Software
        );
    }
}
