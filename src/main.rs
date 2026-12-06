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
use clap::Parser;

mod cli;
mod discover;
mod pipeline;
mod session;
mod term;
mod transport;

use cli::Args;

fn main() -> Result<()> {
    let args = Args::parse();

    if args.list {
        discover::list_ports()?;
        return Ok(());
    }

    let port = args.port.ok_or_else(|| {
        anyhow::anyhow!("No port specified. Use 'scat --list' to see available ports or provide port as argument.")
    })?;

    let transport = transport::serial::SerialTransport::open(
        &port,
        args.baud,
        args.data_bits,
        args.stop_bits,
        args.parity,
    )?;
    let decoder: Box<dyn pipeline::Decoder> = if args.hex {
        Box::new(pipeline::hex::Hex::default())
    } else {
        Box::new(pipeline::text::Text::default())
    };
    session::run(Box::new(transport), decoder)?;

    Ok(())
}
