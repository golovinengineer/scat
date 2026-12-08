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
use serde_json::{json, Value};
use serialport::{SerialPortInfo, SerialPortType, UsbPortInfo};
use std::io::Write;

/// Available ports without the ones macOS always has and the /dev/tty.* twins of /dev/cu.*.
pub fn ports() -> Result<Vec<SerialPortInfo>> {
    let mut ports = serialport::available_ports()?;
    ports.retain(|port| {
        !port.port_name.starts_with("/dev/tty.")
            && port.port_name != "/dev/cu.Bluetooth-Incoming-Port"
            && port.port_name != "/dev/cu.debug-console"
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
    let mut output = if json {
        serde_json::to_string_pretty(&ports.iter().map(to_json).collect::<Vec<_>>())?
    } else if ports.is_empty() {
        "No serial ports found".to_owned()
    } else {
        table(&ports)
    };
    output.push('\n');
    std::io::stdout().write_all(output.as_bytes())?;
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

    let mut widths = [0; 6];
    for row in &rows {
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
