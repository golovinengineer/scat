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

use cli::{Args, Command};

fn run(args: &Args) -> Result<()> {
    match args.command {
        Some(Command::List { json }) => return discover::list(json),
        None if args.list => return discover::list(false),
        None => {}
    }

    let port = match (&args.port, &args.matching) {
        (Some(port), _) => port.clone(),
        (None, Some(text)) => discover::find(text)?,
        (None, None) => match discover::pick()? {
            Some(port) => port,
            None => return Ok(()),
        },
    };

    let transport = transport::serial::SerialTransport::open(
        &port,
        args.baud,
        args.data_bits,
        args.stop_bits,
        args.parity,
    )?;
    session::run(Box::new(transport), args)
}

fn main() -> Result<()> {
    let args = Args::parse();
    match run(&args) {
        // A closed stdout pipe (`scat port | head`) is a normal end.
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        result => result,
    }
}
