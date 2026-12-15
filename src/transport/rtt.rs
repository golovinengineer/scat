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

use anyhow::{anyhow, bail, Context, Result};
use probe_rs::config::{Registry, RegistryError};
use probe_rs::probe::list::{Accessibility::PermissionDenied, Lister};
use probe_rs::rtt::{self, Rtt, ScanRegion};
use probe_rs::{Error, Permissions, Session};
use regex_lite::Regex;
use std::io::{self, Write};
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::Transport;
use crate::cli::Args;
use crate::discover;

/// How often to look for a control block that isn't there yet.
const ATTACH_INTERVAL: Duration = Duration::from_millis(500);
/// How long a write waits for the target to drain a full down channel before dropping the rest.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Stands in for a port path in the session (status line, log file name).
pub const PATH: &str = "rtt";

pub struct RttTransport {
    session: Option<Session>,
    rtt: Option<Rtt>,
    attach_tried: Option<Instant>,
    region: ScanRegion,
    selector: Option<String>,
    chip: Option<String>,
    under_reset: bool,
    poll: Duration,
    description: String,
}

impl RttTransport {
    pub fn open(selector: Option<&str>, args: &Args) -> Result<Self> {
        let region = match &args.elf {
            Some(path) => {
                let elf =
                    std::fs::read(path).with_context(|| format!("--elf {}", path.display()))?;
                let address = rtt::find_rtt_control_block_in_raw_file(&elf)
                    .with_context(|| format!("--elf {}", path.display()))?
                    .ok_or_else(|| anyhow!("{} has no _SEGGER_RTT symbol", path.display()))?;
                ScanRegion::Exact(address)
            }
            None => ScanRegion::Ram,
        };
        let mut transport = Self {
            session: None,
            rtt: None,
            attach_tried: None,
            region,
            selector: selector.map(str::to_owned),
            chip: args.chip.clone().or_else(project_chip),
            under_reset: args.connect_under_reset,
            poll: args.rtt_poll,
            description: String::new(),
        };
        transport.attach()?;
        Ok(transport)
    }

    fn attach(&mut self) -> Result<()> {
        // A probe is opened exclusively: the old session would block the new one.
        self.session = None;
        self.rtt = None;
        self.attach_tried = None;
        let probe = discover::find_probe(
            Lister::new().list_all_with_access(),
            self.selector.as_deref(),
        )?;
        let info = &probe.info;
        let opened = info.open().map_err(|e| {
            let hint = if probe.accessibility == PermissionDenied {
                "\ninstall the probe-rs udev rules, see https://probe.rs/docs/getting-started/probe-setup/"
            } else {
                ""
            };
            anyhow!("cannot open {}: {e}{hint}", info.identifier)
        })?;
        let chip = self.chip.as_deref();
        let attached = if self.under_reset {
            opened.attach_under_reset(chip, Permissions::default())
        } else {
            opened.attach(chip, Permissions::default())
        };
        let mut session = attached.map_err(|e| match e {
            Error::ChipNotFound(RegistryError::ChipAutodetectFailed) => {
                anyhow!("{e}\nname the chip with --chip NAME; 'scat chips FILTER' lists the names")
            }
            e => anyhow!("cannot attach to the target: {e}"),
        })?;
        // Attaching under reset leaves ARM cores halted at the reset vector.
        if self.under_reset {
            let mut core = session.core(0)?;
            if core.core_halted()? {
                core.run()?;
            }
        }
        // Fail early on a block scat can't use; a missing one may still appear.
        self.rtt = match Rtt::attach_region(&mut session.core(0)?, &self.region) {
            Ok(rtt) => Some(rtt),
            Err(rtt::Error::ControlBlockNotFound) => None,
            Err(e @ rtt::Error::MultipleControlBlocksFound(_)) => {
                bail!(
                    "{e}
pass --elf to pick the running firmware's block"
                )
            }
            Err(e) => return Err(e.into()),
        };
        self.attach_tried = Some(Instant::now());
        self.description = format!("{PATH} {} {}", info.identifier, session.target().name);
        self.session = Some(session);
        Ok(())
    }
}

/// `--chip X` in a `runner = ...` line, string or array form.
const RUNNER_CHIP: &str = r#"(?m)^[ \t]*runner[ \t]*=.*?--chip[ \t"',=]+([\w.+-]+)"#;
const EMBED_CHIP: &str = r#"(?m)^[ \t]*chip[ \t]*=[ \t]*"([^"]+)""#;

fn capture(pattern: &str, text: &str) -> Option<String> {
    let regex = Regex::new(pattern).expect("valid regex");
    regex.captures(text).map(|captures| captures[1].to_owned())
}

/// The chip in the nearest of these files, from the current directory up, as cargo searches.
fn chip_in(names: &[&str], pattern: &str) -> Option<String> {
    let current = std::env::current_dir().ok()?;
    current
        .ancestors()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .find_map(|text| capture(pattern, &text))
}

fn project_chip() -> Option<String> {
    chip_in(&[".cargo/config.toml", ".cargo/config"], RUNNER_CHIP)
        .or_else(|| chip_in(&["Embed.local.toml", "Embed.toml"], EMBED_CHIP))
}

pub fn chips(filter: Option<&str>) -> Result<()> {
    let registry = Registry::from_builtin_families();
    let lowercase = filter.unwrap_or_default().to_lowercase();
    let mut names: Vec<_> = registry
        .families()
        .iter()
        .flat_map(|family| &family.variants)
        .flat_map(|chip| chip.package_variants())
        .map(String::as_str)
        .filter(|name| name.to_lowercase().contains(&lowercase))
        .collect();
    if names.is_empty() {
        bail!("no chip matches '{}'", filter.unwrap_or_default());
    }
    names.sort_unstable();
    let output = names.join("\n") + "\n";
    io::stdout().write_all(output.as_bytes())?;
    Ok(())
}

impl Transport for RttTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "probe disconnected"))?;
        let mut core = session.core(0).map_err(io::Error::other)?;
        if self.rtt.is_none()
            && self
                .attach_tried
                .is_none_or(|tried| tried.elapsed() >= ATTACH_INTERVAL)
        {
            // The firmware may not have set up the control block yet: wait for it.
            match Rtt::attach_region(&mut core, &self.region) {
                Ok(rtt) => self.rtt = Some(rtt),
                Err(rtt::Error::ControlBlockNotFound) => {}
                Err(e) => return Err(io::Error::other(e)),
            }
            // From the end of the scan, which can take seconds on a large RAM.
            self.attach_tried = Some(Instant::now());
        }
        let n = match self.rtt.as_mut().and_then(|rtt| rtt.up_channel(0)) {
            Some(channel) => channel.read(&mut core, buf).map_err(io::Error::other)?,
            None => 0,
        };
        if n == 0 {
            sleep(self.poll);
        }
        Ok(n)
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "probe disconnected"))?;
        // Without a down channel input is dropped: an error would read as a lost device.
        let Some(channel) = self.rtt.as_mut().and_then(|rtt| rtt.down_channel(0)) else {
            return Ok(());
        };
        let mut core = session.core(0).map_err(io::Error::other)?;
        let deadline = Instant::now() + WRITE_TIMEOUT;
        let mut rest = data;
        // Firmware that never reads its down channel isn't a lost device: drop the rest.
        while !rest.is_empty() && Instant::now() < deadline {
            let n = channel.write(&mut core, rest).map_err(io::Error::other)?;
            rest = &rest[n..];
            if n == 0 {
                sleep(self.poll);
            }
        }
        Ok(())
    }

    fn describe(&self) -> String {
        self.description.clone()
    }

    fn reconnect(&mut self) -> Result<String> {
        // Reset only on the first connect, like --reset-on-connect.
        self.under_reset = false;
        self.attach()?;
        Ok(PATH.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_runner_chip() {
        for (config, chip) in [
            (
                r#"runner = "probe-rs run --chip nRF52840_xxAA""#,
                Some("nRF52840_xxAA"),
            ),
            (
                r#"runner = "probe-rs run --chip=STM32F411RETx --protocol swd""#,
                Some("STM32F411RETx"),
            ),
            (
                r#"runner = ["probe-rs", "run", "--chip", "RP2040"]"#,
                Some("RP2040"),
            ),
            (r#"# runner = "probe-rs run --chip nRF52840_xxAA""#, None),
            (r#"runner = "probe-rs run""#, None),
            (
                "[target.thumbv7em-none-eabihf]\nrunner = \"probe-rs run --chip nRF54L15\"\n",
                Some("nRF54L15"),
            ),
        ] {
            assert_eq!(capture(RUNNER_CHIP, config).as_deref(), chip, "{config}");
        }
    }

    #[test]
    fn finds_embed_chip() {
        let embed = "[default.general]\n  chip = \"nRF52840_xxAA\"\n";
        assert_eq!(capture(EMBED_CHIP, embed).as_deref(), Some("nRF52840_xxAA"));
        assert_eq!(capture(EMBED_CHIP, r#"# chip = "nRF52840_xxAA""#), None);
    }
}
