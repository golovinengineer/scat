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
