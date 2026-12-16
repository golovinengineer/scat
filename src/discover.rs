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

use anyhow::{bail, Result};
use inquire::{error::InquireError, Select};
#[cfg(feature = "rtt")]
use probe_rs::probe::list::{Accessibility::PermissionDenied, Lister, ProbeListItem};
use serde_json::{json, Value};
use serialport::{SerialPortInfo, SerialPortType, UsbPortInfo};
use std::io::{IsTerminal, Write};

/// Available ports without the ones macOS always has and the /dev/tty.* twins of /dev/cu.*.
pub fn ports() -> Result<Vec<SerialPortInfo>> {
    let mut ports = serialport::available_ports()?;
    ports.retain(|port| {
        !port.port_name.starts_with("/dev/tty.")
            && port.port_name != "/dev/cu.Bluetooth-Incoming-Port"
            && port.port_name != "/dev/cu.debug-console"
    });
    // The kernel makes ttyS0-31 whether or not a UART is there; sysfs gives those type 0.
    #[cfg(target_os = "linux")]
    ports.retain(|port| {
        let name = port.port_name.trim_start_matches("/dev/");
        !std::fs::read_to_string(format!("/sys/class/tty/{name}/type"))
            .is_ok_and(|kind| kind.trim() == "0")
    });
    sort(&mut ports);
    #[cfg(windows)]
    for port in &mut ports {
        if let SerialPortType::UsbPort(usb) = &mut port.port_type {
            // Devices without a serial number get one digit of their instance ID here.
            usb.serial_number = usb.serial_number.take().filter(|s| s.len() > 1);
            // The FTDI driver appends a channel letter.
            if usb.vid == 0x0403 {
                usb.serial_number.as_mut().map(String::pop);
            }
        }
    }
    Ok(ports)
}

fn matches(usb: &UsbPortInfo, text: &str) -> bool {
    let text = text.to_lowercase();
    let contains = |name: &Option<String>| {
        name.as_ref()
            .is_some_and(|name| name.to_lowercase().contains(&text))
    };
    format!("{:04x}:{:04x}", usb.vid, usb.pid) == text
        || usb
            .serial_number
            .as_ref()
            .is_some_and(|serial| serial.to_lowercase() == text)
        || contains(&usb.product)
        || contains(&usb.manufacturer)
}

fn find_in(ports: Vec<SerialPortInfo>, text: &str) -> Result<String> {
    let matching: Vec<_> = ports
        .into_iter()
        .filter(|port| match &port.port_type {
            SerialPortType::UsbPort(usb) => matches(usb, text),
            _ => false,
        })
        .collect();
    match matching.as_slice() {
        [port] => Ok(port.port_name.clone()),
        [] => bail!("no device matches '{text}'\nrun 'scat list' to see available ports"),
        _ => bail!("'{text}' matches more than one port:\n{}", table(&matching)),
    }
}

pub fn find(text: &str) -> Result<String> {
    find_in(ports()?, text)
}

/// The probe `selector` picks, by the same rules as `--match`, or the only one.
#[cfg(feature = "rtt")]
pub fn find_probe(probes: Vec<ProbeListItem>, selector: Option<&str>) -> Result<ProbeListItem> {
    if probes.is_empty() {
        bail!("no debug probe found");
    }
    let mut matching = probes;
    if let Some(text) = selector {
        matching.retain(|probe| {
            let info = &probe.info;
            let usb = UsbPortInfo {
                vid: info.vendor_id,
                pid: info.product_id,
                serial_number: info.serial_number.clone(),
                manufacturer: None,
                product: Some(info.identifier.clone()),
                interface: None,
            };
            matches(&usb, text)
        });
    }
    match (matching.len(), selector) {
        (1, _) => Ok(matching.remove(0)),
        (0, Some(text)) => {
            bail!("no debug probe matches '{text}'\nrun 'scat list' to see available probes")
        }
        (_, Some(text)) => bail!(
            "'{text}' matches more than one probe:\n{}",
            probe_table(&matching)
        ),
        _ => bail!(
            "more than one debug probe found: choose one with rtt:PROBE\n{}",
            probe_table(&matching)
        ),
    }
}

pub fn pick() -> Result<Option<String>> {
    if !std::io::stdin().is_terminal()
        || !std::io::stdout().is_terminal()
        || !std::io::stderr().is_terminal()
    {
        bail!(
            "no port specified\npass a port or --match, or run 'scat list' to see available ports"
        );
    }

    let ports = ports()?;
    match ports.as_slice() {
        [] => bail!("no serial ports found"),
        [port] => return Ok(Some(port.port_name.clone())),
        _ => {}
    }

    let width = ports
        .iter()
        .map(|port| port.port_name.chars().count())
        .max()
        .unwrap_or(0);
    let options: Vec<_> = ports
        .iter()
        .map(|port| {
            let description = match &port.port_type {
                SerialPortType::UsbPort(usb) => cell(board(usb).or(usb.product.as_deref())),
                _ => "-".to_owned(),
            };
            format!("{:<width$}  {description}", port.port_name)
        })
        .collect();
    match Select::new("Port:", options).raw_prompt() {
        Ok(answer) => Ok(Some(ports[answer.index].port_name.clone())),
        Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// By name, with COM3 before COM10.
fn sort(ports: &mut [SerialPortInfo]) {
    ports.sort_by_cached_key(|port| {
        let name = port.port_name.clone();
        let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
        (stem.to_owned(), name.len(), name)
    });
}

/// Guesses the board or USB-serial chip.
pub fn board(usb: &UsbPortInfo) -> Option<&'static str> {
    Some(match (usb.vid, usb.pid) {
        (0x1a86, 0x7522 | 0x7523) => "CH340",
        (0x1a86, 0x5523) => "CH341",
        (0x1a86, 0x55d2) => "CH342",
        (0x1a86, 0x55d3) => "CH343",
        (0x1a86, 0x55d4) => "CH9102",
        (0x10c4, 0xea60 | 0xea61 | 0xea63) => "CP210x",
        (0x10c4, 0xea70) => "CP2105",
        (0x10c4, 0xea71) => "CP2108",
        (0x0403, 0x6001) => "FT232",
        (0x0403, 0x6010) => "FT2232",
        (0x0403, 0x6011) => "FT4232H",
        (0x0403, 0x6014) => "FT232H",
        (0x0403, 0x6015) => "FT230X/FT231X",
        (0x067b, 0x2303 | 0x2304 | 0x23a3 | 0x23b3 | 0x23c3 | 0x23d3 | 0x23e3 | 0x23f3) => "PL2303",
        (0x303a, 0x1001) => "ESP32 USB-Serial-JTAG",
        (0x0483, 0x374b | 0x3752) => "ST-Link V2-1",
        (0x0483, 0x374e | 0x374f | 0x3753 | 0x3754 | 0x3755 | 0x3757) => "ST-Link V3",
        (0x0483, 0x5740) => "STM32 USB CDC",
        (0x1366, _) => "J-Link / Nordic DK",
        (0x2e8a, 0x0004 | 0x000c) => "Raspberry Pi Debug Probe",
        (0x2e8a, 0x0005) => "RP2 MicroPython",
        (0x2e8a, 0x0009 | 0x000a) => "Pico SDK USB",
        (0x0d28, 0x0204) => "DAPLink",
        _ if usb
            .product
            .as_deref()
            .is_some_and(|product| product.contains("CMSIS-DAP")) =>
        {
            "CMSIS-DAP probe"
        }
        _ => return None,
    })
}

pub fn list(json: bool) -> Result<()> {
    let ports = ports()?;
    #[cfg(feature = "rtt")]
    let probes = Lister::new().list_all_with_access();
    let mut output = if json {
        let devices: Vec<_> = ports.iter().map(to_json).collect();
        #[cfg(feature = "rtt")]
        let devices = devices
            .into_iter()
            .chain(probes.iter().map(probe_to_json))
            .collect::<Vec<_>>();
        serde_json::to_string_pretty(&devices)?
    } else {
        let output = if ports.is_empty() {
            "No serial ports found".to_owned()
        } else {
            table(&ports)
        };
        #[cfg(feature = "rtt")]
        let output = if probes.is_empty() {
            output
        } else {
            format!("{output}\n\n{}", probe_table(&probes))
        };
        output
    };
    output.push('\n');
    std::io::stdout().write_all(output.as_bytes())?;
    #[cfg(feature = "rtt")]
    if probes
        .iter()
        .any(|probe| probe.accessibility == PermissionDenied)
    {
        // probe-rs reports PermissionDenied only on Linux.
        eprintln!("some debug probes can't be opened: install the probe-rs udev rules, see https://probe.rs/docs/getting-started/probe-setup/");
    }
    Ok(())
}

fn to_json(port: &SerialPortInfo) -> Value {
    let (kind, usb) = match &port.port_type {
        SerialPortType::UsbPort(usb) => ("usb", Some(usb)),
        SerialPortType::BluetoothPort => ("bluetooth", None),
        // On macOS, serialport calls everything else PCI.
        SerialPortType::PciPort if !cfg!(target_os = "macos") => ("pci", None),
        _ => ("unknown", None),
    };
    json!({
        "path": port.port_name,
        "type": kind,
        "vid": usb.map(|usb| format!("{:04x}", usb.vid)),
        "pid": usb.map(|usb| format!("{:04x}", usb.pid)),
        "serial_number": usb.and_then(|usb| usb.serial_number.as_ref()),
        "manufacturer": usb.and_then(|usb| usb.manufacturer.as_ref()),
        "product": usb.and_then(|usb| usb.product.as_ref()),
        "board": usb.and_then(board),
    })
}

fn table(ports: &[SerialPortInfo]) -> String {
    let header = [
        "PORT",
        "VID:PID",
        "SERIAL",
        "MANUFACTURER",
        "PRODUCT",
        "BOARD",
    ];
    let mut rows = vec![header.map(str::to_owned)];
    rows.extend(ports.iter().map(|port| match &port.port_type {
        SerialPortType::UsbPort(usb) => [
            port.port_name.clone(),
            format!("{:04x}:{:04x}", usb.vid, usb.pid),
            cell(usb.serial_number.as_deref()),
            cell(usb.manufacturer.as_deref()),
            cell(usb.product.as_deref()),
            cell(board(usb)),
        ],
        _ => [&port.port_name, "-", "-", "-", "-", "-"].map(str::to_owned),
    }));
    align(&rows)
}

#[cfg(feature = "rtt")]
fn probe_to_json(probe: &ProbeListItem) -> Value {
    let info = &probe.info;
    json!({
        "path": null,
        "type": "probe",
        "vid": format!("{:04x}", info.vendor_id),
        "pid": format!("{:04x}", info.product_id),
        "serial_number": info.serial_number,
        "manufacturer": null,
        "product": info.identifier,
        "board": null,
        "accessible": probe.accessibility != PermissionDenied,
    })
}

#[cfg(feature = "rtt")]
fn probe_table(probes: &[ProbeListItem]) -> String {
    let mut rows = vec![["PROBE", "VID:PID", "SERIAL"].map(str::to_owned)];
    rows.extend(probes.iter().map(|probe| {
        let info = &probe.info;
        let suffix = if probe.accessibility == PermissionDenied {
            " (no access)"
        } else {
            ""
        };
        [
            cell(Some(&info.identifier)) + suffix,
            format!("{:04x}:{:04x}", info.vendor_id, info.product_id),
            cell(info.serial_number.as_deref()),
        ]
    }));
    align(&rows)
}

fn align<const N: usize>(rows: &[[String; N]]) -> String {
    let mut widths = [0; N];
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = cell.chars().count().max(*width);
        }
    }
    rows.iter()
        .map(|row| {
            let cells = row.iter().zip(widths);
            let line: String = cells.map(|(cell, w)| format!("{cell:w$}  ")).collect();
            line.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Control characters in USB strings would break the table.
fn cell(value: Option<&str>) -> String {
    match value {
        Some(value) if !value.is_empty() => value
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect(),
        _ => "-".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(vid: u16, pid: u16, product: Option<&str>) -> UsbPortInfo {
        UsbPortInfo {
            vid,
            pid,
            serial_number: None,
            manufacturer: None,
            product: product.map(str::to_owned),
            interface: None,
        }
    }

    fn port(name: &str, usb: UsbPortInfo) -> SerialPortInfo {
        SerialPortInfo {
            port_name: name.to_owned(),
            port_type: SerialPortType::UsbPort(usb),
        }
    }

    #[test]
    fn matches_usb_identifiers_and_text() {
        let mut device = usb(0xabcd, 0x12ef, Some("Alpha Bridge"));
        device.serial_number = Some("MadeUpSerial-42".to_owned());
        device.manufacturer = Some("Example Works".to_owned());

        for text in ["abcd:12ef", "ABCD:12EF", "madeupserial-42"] {
            assert!(matches(&device, text), "did not match {text}");
        }
        assert!(!matches(&device, "Serial-42"));
        for text in ["alpha", "BRIDGE", "example", "WORKS"] {
            assert!(matches(&device, text), "did not match {text}");
        }
    }

    #[test]
    fn selects_matching_ports() {
        let device = || port("/dev/made-up-3", usb(0x1234, 0xabcd, Some("Mock Device")));
        assert!(find_in(Vec::new(), "none")
            .unwrap_err()
            .to_string()
            .starts_with("no device matches 'none'\n"));
        assert_eq!(find_in(vec![device()], "mock").unwrap(), "/dev/made-up-3");

        let error = find_in(
            vec![device(), port("/dev/made-up-4", usb(0x1234, 0xabcd, None))],
            "1234:abcd",
        )
        .unwrap_err()
        .to_string();
        assert!(error.starts_with("'1234:abcd' matches more than one port:\nPORT"));
    }

    #[cfg(feature = "rtt")]
    #[test]
    fn selects_probes() {
        use probe_rs::probe::{cmsisdap::CmsisDapFactory, DebugProbeInfo};
        let probe = |name: &str, serial: &str| {
            ProbeListItem::accessible(DebugProbeInfo::new(
                name,
                0x0483,
                0x374b,
                Some(serial.to_owned()),
                &CmsisDapFactory,
                None,
                false,
            ))
        };
        let probes = || {
            vec![
                probe("Alpha Link", "MadeUp1"),
                probe("Beta Link", "MadeUp2"),
            ]
        };
        let error = |result: Result<ProbeListItem>| result.unwrap_err().to_string();

        assert_eq!(error(find_probe(Vec::new(), None)), "no debug probe found");
        assert_eq!(
            find_probe(vec![probe("Alpha Link", "MadeUp1")], None)
                .unwrap()
                .info
                .identifier,
            "Alpha Link"
        );
        assert_eq!(
            find_probe(probes(), Some("beta")).unwrap().info.identifier,
            "Beta Link"
        );
        assert_eq!(
            find_probe(probes(), Some("madeup1"))
                .unwrap()
                .info
                .identifier,
            "Alpha Link"
        );
        assert!(error(find_probe(probes(), Some("gamma")))
            .starts_with("no debug probe matches 'gamma'\n"));
        assert!(error(find_probe(probes(), Some("0483:374b")))
            .starts_with("'0483:374b' matches more than one probe:\nPROBE"));
        assert!(error(find_probe(probes(), None)).starts_with("more than one debug probe found"));
    }

    #[test]
    fn recognizes_boards() {
        assert_eq!(board(&usb(0x1a86, 0x7523, None)), Some("CH340"));
        assert_eq!(
            board(&usb(0x1366, 0xffff, None)),
            Some("J-Link / Nordic DK")
        );
        assert_eq!(
            board(&usb(0x1234, 0x5678, Some("CMSIS-DAP Interface"))),
            Some("CMSIS-DAP probe")
        );
        assert_eq!(board(&usb(0x1234, 0x5678, None)), None);
    }

    #[test]
    fn formats_usb_and_non_usb_ports() {
        let mut usb = self::usb(0x1a86, 0x7523, Some("USB Serial"));
        usb.serial_number = Some("A123".to_owned());
        usb.manufacturer = Some("QinHeng".to_owned());
        let ports = [
            SerialPortInfo {
                port_name: "COM3".to_owned(),
                port_type: SerialPortType::UsbPort(usb),
            },
            SerialPortInfo {
                port_name: "/dev/ttyS0".to_owned(),
                port_type: SerialPortType::PciPort,
            },
        ];
        assert_eq!(
            table(&ports),
            "PORT        VID:PID    SERIAL  MANUFACTURER  PRODUCT     BOARD\nCOM3        1a86:7523  A123    QinHeng       USB Serial  CH340\n/dev/ttyS0  -          -       -             -           -"
        );
    }

    #[test]
    fn sanitizes_usb_strings() {
        let mut usb = self::usb(0x1234, 0x5678, Some("Bad\nProduct"));
        usb.manufacturer = Some("Maker\tName".to_owned());
        let port = SerialPortInfo {
            port_name: "COM1".to_owned(),
            port_type: SerialPortType::UsbPort(usb),
        };
        let output = table(&[port]);
        assert!(output.contains("Maker Name"));
        assert!(output.contains("Bad Product"));
        assert_eq!(output.lines().count(), 2);
    }

    #[test]
    fn sorts_port_numbers() {
        let mut ports =
            ["COM10", "COM3", "/dev/ttyUSB0", "/dev/ttyACM1"].map(|name| SerialPortInfo {
                port_name: name.to_owned(),
                port_type: SerialPortType::Unknown,
            });
        sort(&mut ports);
        let names = ports.each_ref().map(|port| port.port_name.as_str());
        assert_eq!(names, ["/dev/ttyACM1", "/dev/ttyUSB0", "COM3", "COM10"]);
    }

    #[test]
    fn json_has_usb_fields() {
        let port = SerialPortInfo {
            port_name: "COM3".to_owned(),
            port_type: SerialPortType::UsbPort(usb(0x0403, 0x6001, Some("UART"))),
        };
        assert_eq!(
            to_json(&port),
            json!({
                "path": "COM3",
                "type": "usb",
                "vid": "0403",
                "pid": "6001",
                "serial_number": null,
                "manufacturer": null,
                "product": "UART",
                "board": "FT232",
            })
        );
    }
}
