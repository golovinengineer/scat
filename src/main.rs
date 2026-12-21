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
        Some(Command::List { json }) => return discover::list(json, args),
        #[cfg(feature = "rtt")]
        Some(Command::Chips { ref filter }) => return transport::rtt::chips(filter.as_deref()),
        None if args.list => return discover::list(false, args),
        None => {}
    }

    let port = match (&args.port, &args.matching) {
        (Some(port), _) => port.clone(),
        (None, Some(text)) => discover::find(text)?,
        (None, None) => match discover::pick(args)? {
            Some(port) => port,
            None => return Ok(()),
        },
    };

    if let Some(selector) = rtt_selector(&port) {
        #[cfg(feature = "rtt")]
        {
            if args.log_raw && args.channel == cli::Channel::All {
                anyhow::bail!(
                    "--log-raw can't tell merged channels apart: use --log alone, or --channel N"
                );
            }
            let transport = transport::rtt::RttTransport::open(selector, args)?;
            return session::run(Box::new(transport), transport::rtt::PATH, args);
        }
        #[cfg(not(feature = "rtt"))]
        {
            let _ = selector;
            anyhow::bail!("this scat was built without RTT support");
        }
    }

    let transport = transport::serial::SerialTransport::open(&port, args)?;
    session::run(Box::new(transport), &port, args)
}

/// `rtt` gives Some(None), `rtt:PROBE` Some(Some(PROBE)), a serial port None.
fn rtt_selector(port: &str) -> Option<Option<&str>> {
    match port.strip_prefix("rtt")? {
        "" => Some(None),
        rest => rest.strip_prefix(':').map(Some),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtt_endpoints() {
        assert_eq!(rtt_selector("rtt"), Some(None));
        assert_eq!(rtt_selector("rtt:0483:374b"), Some(Some("0483:374b")));
        assert_eq!(rtt_selector("rttx"), None);
        assert_eq!(rtt_selector("/dev/ttyACM0"), None);
    }
}
