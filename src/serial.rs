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
use serialport::SerialPort;
use std::time::Duration;

use crate::cli::{DataBits, Parity, StopBits};

/// List all available serial ports
pub fn list_ports() -> Result<()> {
    let ports = serialport::available_ports()?;

    if ports.is_empty() {
        println!("No serial ports found");
        return Ok(());
    }

    println!("Available serial ports:");
    for port in ports {
        match port.port_type {
            serialport::SerialPortType::UsbPort(info) => {
                println!(
                    "  {} - USB (VID: {:04X}, PID: {:04X})",
                    port.port_name, info.vid, info.pid
                );
                if let Some(manufacturer) = info.manufacturer {
                    println!("    Manufacturer: {}", manufacturer);
                }
                if let Some(product) = info.product {
                    println!("    Product: {}", product);
                }
            }
            serialport::SerialPortType::PciPort => {
                println!("  {} - PCI", port.port_name);
            }
            serialport::SerialPortType::BluetoothPort => {
                println!("  {} - Bluetooth", port.port_name);
            }
            _ => {
                println!("  {}", port.port_name);
            }
        }
    }

    Ok(())
}

/// Open a serial port with specified parameters
pub fn open_port(
    port_name: &str,
    baud_rate: u32,
    data_bits: DataBits,
    stop_bits: StopBits,
    parity: Parity,
) -> Result<Box<dyn SerialPort>> {
    let port = serialport::new(port_name, baud_rate)
        .data_bits(data_bits.into())
        .stop_bits(stop_bits.into())
        .parity(parity.into())
        .flow_control(serialport::FlowControl::None)
        .timeout(Duration::from_millis(100))
        .open()?;

    // Clear any pending data
    let _ = port.clear(serialport::ClearBuffer::All);

    Ok(port)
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
