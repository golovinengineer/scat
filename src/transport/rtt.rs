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
use probe_rs::config::{MemoryRegion, Registry, RegistryError};
use probe_rs::probe::list::{Accessibility::PermissionDenied, Lister, ProbeListItem};
use probe_rs::rtt::{self, ChannelMode, DownChannel, Rtt, UpChannel};
use probe_rs::{Core, Error, MemoryInterface, Permissions, Session};
use regex_lite::Regex;
use std::cmp::Reverse;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{Source, Transport};
use crate::cli::{Args, Channel};
use crate::discover;

/// How often to look for a control block that isn't there yet.
const ATTACH_INTERVAL: Duration = Duration::from_millis(500);
/// How long a reset target has to set up its control block where it was, before RAM is scanned:
/// a scan may find a bootloader's block first.
const REBOOT_TIME: Duration = Duration::from_secs(2);
const HALT_TIMEOUT: Duration = Duration::from_millis(500);
/// RAM read per scan step: an early block is found fast, and output flows during the scan.
const SCAN_CHUNK: u64 = 4096;
/// How long a write waits for the target to drain a full down channel before dropping the rest.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Probe clocks tried in turn: most probes start at 400 to 1800 kHz, which makes RAM reads slow.
const FAST_KHZ: [u32; 2] = [4000, 2000];
/// The fallback clock, which every probe takes; ST-Link V3 keeps the last clock set, so it's set explicitly.
const SAFE_KHZ: u32 = 400;
/// How long the picker and `scat list` wait for the probes to find their RTT control blocks.
const PROBE_TIME: Duration = Duration::from_secs(2);
/// Stands in for a port path in the session (status line, log file name).
pub const PATH: &str = "rtt";

pub struct RttTransport {
    session: Option<Session>,
    rtt: Option<Rtt>,
    elf: Option<PathBuf>,
    /// Where the control block was before a reset.
    block: Option<u64>,
    /// The control block was lost, but the probe still works.
    reset: bool,
    /// The control block's address from `--elf`; without it RAM is scanned.
    elf_block: Option<u64>,
    /// Control block addresses and ELFs from the project's builds, newest first.
    project_blocks: Vec<(u64, PathBuf)>,
    scan: Option<Scan>,
    next_attach: Option<Instant>,
    notices: VecDeque<String>,
    /// The channels were listed for this control block.
    listed: bool,
    channel: Channel,
    /// Input the target hasn't taken yet, and when to drop it.
    input: Vec<u8>,
    input_until: Instant,
    /// Where merged reads go on, so that a busy channel can't hold up the others.
    next_channel: usize,
    source: Option<Source>,
    /// The running firmware's ELF, if known, until `elf` takes it.
    found_elf: Option<Option<PathBuf>>,
    /// The defmt channel's own mode, kept over a reconnect to set it back on exit.
    restore: Option<ChannelMode>,
    selector: Option<String>,
    chip: Option<String>,
    under_reset: bool,
    speed: Option<u32>,
    /// Retry at SAFE_KHZ when attaching fails.
    fallback: bool,
    poll: Duration,
    description: String,
}

impl RttTransport {
    pub fn open(selector: Option<&str>, args: &Args) -> Result<Self> {
        let mut transport = Self::new(selector, args)?;
        transport.attach()?;
        Ok(transport)
    }

    fn new(selector: Option<&str>, args: &Args) -> Result<Self> {
        let elf_block = args.elf.as_deref().map(elf_block).transpose()?;
        Ok(Self {
            session: None,
            rtt: None,
            elf: args.elf.clone(),
            block: None,
            reset: false,
            elf_block,
            project_blocks: Vec::new(),
            scan: None,
            next_attach: None,
            notices: VecDeque::new(),
            listed: false,
            channel: args.channel,
            input: Vec::new(),
            input_until: Instant::now(),
            next_channel: 0,
            source: None,
            found_elf: None,
            restore: None,
            selector: selector.map(str::to_owned),
            chip: args.chip.clone().or_else(project_chip),
            under_reset: args.connect_under_reset,
            speed: args.speed,
            fallback: true,
            poll: args.rtt_poll,
            description: String::new(),
        })
    }

    fn attach(&mut self) -> Result<()> {
        // A probe is opened exclusively: the old session would block the new one.
        self.session = None;
        self.release();
        let probe = discover::find_probe(
            Lister::new().list_all_with_access(),
            self.selector.as_deref(),
        )?;
        let info = &probe.info;
        let attach = |fast: bool| -> Result<Result<Session, Error>> {
            let mut opened = info.open().map_err(|e| {
                let hint = if probe.accessibility == PermissionDenied {
                    "\ninstall the probe-rs udev rules, see https://probe.rs/docs/getting-started/probe-setup/"
                } else {
                    ""
                };
                anyhow!("cannot open {}: {e}{hint}", info.identifier)
            })?;
            match self.speed {
                Some(khz) => {
                    opened
                        .set_speed(khz)
                        .with_context(|| format!("--speed {khz}"))?;
                }
                // WCH-Link starts above these: it's left alone.
                None if fast => {
                    _ = FAST_KHZ
                        .iter()
                        .any(|&khz| opened.speed_khz() >= khz || opened.set_speed(khz).is_ok())
                }
                None => _ = opened.set_speed(SAFE_KHZ),
            }
            let chip = self.chip.as_deref();
            Ok(if self.under_reset {
                opened.attach_under_reset(chip, Permissions::default())
            } else {
                opened.attach(chip, Permissions::default())
            })
        };
        let attached = match attach(true)? {
            // Long or noisy wires may work only at a low clock.
            Err(e)
                if self.fallback
                    && self.speed.is_none()
                    && !matches!(e, Error::ChipNotFound(_)) =>
            {
                attach(false)?
            }
            attached => attached,
        };
        // As the cause, so `targets` can tell an unknown chip from a missing target.
        let mut session = attached.map_err(|e| {
            let context = match e {
                Error::ChipNotFound(RegistryError::ChipAutodetectFailed) => {
                    "name the chip with --chip NAME; 'scat chips FILTER' lists the names"
                }
                // The nRF54L15's debug port, for one, doesn't answer in reset.
                _ if self.under_reset && !matches!(e, Error::ChipNotFound(_)) => {
                    "cannot attach under reset; try --reset-on-connect instead, which resets the target after attaching"
                }
                _ => "cannot attach to the target",
            };
            anyhow::Error::new(e).context(context)
        })?;
        // Attaching under reset leaves ARM cores halted at the reset vector.
        if self.under_reset {
            let mut core = session.core(0)?;
            if core.core_halted()? {
                core.run()?;
            }
        }
        match self.elf_block {
            // A wrong --elf fails here, not as a disconnect; a block not set up yet is waited for.
            // As the cause, so `targets` counts it as no block.
            Some(address) => {
                let mut core = session.core(0)?;
                let found = if in_ram(&core, address) {
                    Rtt::attach_at(&mut core, address)
                } else {
                    // A register outside RAM may change when read.
                    Err(rtt::Error::ControlBlockNotFound).context(format!(
                        "{address:#x} from --elf is outside the target's RAM"
                    ))?
                };
                match found {
                    Ok(rtt) => self.rtt = Some(rtt),
                    Err(rtt::Error::ControlBlockNotFound) => {}
                    Err(e) => Err(e)
                        .context(format!("no RTT control block at {address:#x} from --elf"))?,
                }
            }
            // An address outside RAM, from another chip's build, may be a register that reading changes.
            None => {
                let ram = ram(&session.core(0)?);
                self.project_blocks = project_blocks()
                    .into_iter()
                    .filter(|(address, _)| ram.iter().any(|range| range.contains(address)))
                    .collect();
            }
        }
        self.description = format!("{PATH} {} {}", info.identifier, session.target().name);
        self.session = Some(session);
        Ok(())
    }

    fn queue_channels(&mut self) -> Result<(), rtt::Error> {
        let mut core = core(&mut self.session)?;
        let Some(rtt) = &mut self.rtt else {
            self.notices.push_back("no RTT control block yet".into());
            return Ok(());
        };
        let input = input(rtt, self.channel).map(|down| down.number());
        for up in rtt.up_channels().iter() {
            let n = up.number();
            let mode = up
                .mode(&mut core)
                .map_or_else(|_| "?".into(), |mode| format!("{mode:?}"));
            let shown = [Channel::All, Channel::One(n)].contains(&self.channel);
            self.notices.push_back(format!(
                "up {n}: {}, {} B, {mode}{}",
                label(up.name(), n),
                up.buffer_size(),
                if shown { " (shown)" } else { "" }
            ));
        }
        for down in rtt.down_channels().iter() {
            let n = down.number();
            self.notices.push_back(format!(
                "down {n}: {}, {} B{}",
                label(down.name(), n),
                down.buffer_size(),
                if Some(n) == input { " (input)" } else { "" }
            ));
        }
        if let Channel::One(n) = self.channel {
            if up(rtt, n).is_none() {
                self.notices.push_back(format!("no RTT up channel {n}"));
            }
        }
        Ok(())
    }
}

/// probe-rs leaves out channels the firmware didn't set up, so a channel's index may not be its number.
fn up(rtt: &mut Rtt, n: usize) -> Option<&mut UpChannel> {
    rtt.up_channels().iter_mut().find(|up| up.number() == n)
}

/// The down channel that takes input: the shown channel's, else 0.
fn input(rtt: &mut Rtt, channel: Channel) -> Option<&mut DownChannel> {
    let n = match channel {
        Channel::One(n) => n,
        Channel::All => 0,
    };
    let downs = rtt.down_channels();
    let i = [n, 0]
        .into_iter()
        .find_map(|n| downs.iter().position(|down| down.number() == n))?;
    Some(&mut downs[i])
}

/// The channel's name from the control block, else its number.
fn label(name: Option<&str>, number: usize) -> String {
    name.filter(|name| !name.is_empty())
        .map_or_else(|| number.to_string(), str::to_owned)
}

fn elf_block(path: &Path) -> Result<u64> {
    let elf = std::fs::read(path).with_context(|| format!("--elf {}", path.display()))?;
    rtt::find_rtt_control_block_in_raw_file(&elf)
        .with_context(|| format!("--elf {}", path.display()))?
        .ok_or_else(|| anyhow!("{} has no _SEGGER_RTT symbol", path.display()))
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
}

/// Control block addresses in the firmware builds from the current directory up, newest first:
/// Zephyr's `build/zephyr/zephyr.elf` (or `build/<app>/...` with sysbuild)
/// and cargo's `target/<triple>/{debug,release}/<bin>`.
fn project_blocks() -> Vec<(u64, PathBuf)> {
    let Ok(current) = std::env::current_dir() else {
        return Vec::new();
    };
    let mut builds: Vec<_> = current
        .ancestors()
        .flat_map(|dir| {
            let cargo = entries(&dir.join("target"))
                .flat_map(|triple| [triple.join("debug"), triple.join("release")])
                .flat_map(|profile| entries(&profile))
                .filter(|path| path.extension().is_none());
            let build = dir.join("build");
            let zephyr = entries(&build)
                .chain([build])
                .map(|app| app.join("zephyr/zephyr.elf"));
            zephyr.chain(cargo)
        })
        .filter_map(|path| {
            let meta = path.metadata().ok().filter(|meta| meta.is_file())?;
            let mut magic = [0; 4];
            File::open(&path)
                .and_then(|mut file| file.read_exact(&mut magic))
                .ok()?;
            // Only ELF files are read whole: target/ also holds big non-ELF artifacts.
            (magic == *b"\x7fELF").then_some(())?;
            let modified = meta.modified().ok()?;
            let elf = std::fs::read(&path).ok()?;
            let address = rtt::find_rtt_control_block_in_raw_file(&elf).ok()??;
            Some((Reverse(modified), address, path))
        })
        .collect();
    builds.sort_unstable_by_key(|(modified, _, _)| *modified);
    builds
        .into_iter()
        .map(|(_, address, path)| (address, path))
        .collect()
}

/// The target's name if the probe's target has an RTT control block, else why not.
pub type Target = Result<String, &'static str>;

/// The probe's serial number, else its name.
fn selector(probe: &ProbeListItem) -> &str {
    let info = &probe.info;
    info.serial_number.as_deref().unwrap_or(&info.identifier)
}

/// The endpoint that opens `probe`.
pub fn endpoint(probe: &ProbeListItem) -> String {
    format!("{PATH}:{}", selector(probe))
}

/// Tries all probes at once, without resetting targets or reading their RTT channels.
/// Detaching halts each core for a moment: probe-rs clears breakpoints on every detach.
pub fn targets(probes: &[ProbeListItem], args: &Args) -> Result<Vec<Target>> {
    if args.no_rtt_discovery {
        return Ok(Vec::new());
    }
    // A bad --elf fails here, not as a missing block on every probe.
    RttTransport::new(None, args)?;
    let deadline = Instant::now() + PROBE_TIME;
    Ok(std::thread::scope(|scope| {
        let threads: Vec<_> = probes
            .iter()
            .map(|probe| {
                // A selector that matches several probes would open any of them.
                let unique = discover::find_probe(probes.to_vec(), Some(selector(probe)))
                    .is_ok_and(|found| found.info == probe.info);
                scope.spawn(move || {
                    if unique {
                        target(probe, args, deadline)
                    } else {
                        Err("no unique name")
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap_or(Err("probe-rs failed")))
            .collect()
    }))
}

fn target(probe: &ProbeListItem, args: &Args, deadline: Instant) -> Target {
    if probe.accessibility == PermissionDenied {
        return Err("no access");
    }
    let mut transport = RttTransport::new(Some(selector(probe)), args).map_err(|_| "bad --elf")?;
    transport.under_reset = false;
    // Slow and rarely needed: the picker would wait for it on every probe without a target.
    transport.fallback = false;
    // --chip or the project's chip may be another board's: it's used only if detection fails.
    let chip = transport.chip.take();
    let mut attached = transport.attach();
    if let (Err(e), Some(_)) = (&attached, &chip) {
        if matches!(e.downcast_ref::<Error>(), Some(Error::ChipNotFound(_))) {
            transport.chip = chip;
            attached = transport.attach();
        }
    }
    if let Err(e) = attached {
        return Err(
            match (e.downcast_ref::<Error>(), e.downcast_ref::<rtt::Error>()) {
                (Some(Error::ChipNotFound(_)), _) => "unknown chip",
                (Some(_), _) => "no target",
                (_, Some(_)) => "no RTT block",
                _ => "cannot open",
            },
        );
    }
    // One look at each candidate: `next_attach` is set once all of them were tried.
    while transport.rtt.is_none() && transport.next_attach.is_none() && Instant::now() < deadline {
        transport.seek().map_err(|_| "no target")?;
    }
    match (&transport.rtt, &transport.session) {
        (Some(_), Some(session)) => Ok(session.target().name.clone()),
        _ => Err("no RTT block"),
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

fn in_ram(core: &Core, address: u64) -> bool {
    ram(core).iter().any(|range| range.contains(&address))
}

fn ram(core: &Core) -> Vec<Range<u64>> {
    core.memory_regions()
        .filter_map(MemoryRegion::as_ram_region)
        .filter(|region| !region.is_alias)
        .map(|region| region.range.clone())
        .collect()
}

/// Finds control blocks a RAM chunk at a time, so the first is used without reading the rest.
struct Scan(Vec<Range<u64>>);

impl Scan {
    fn new(core: &Core) -> Self {
        let mut ranges = ram(core);
        // Taken from the end: lowest address first.
        ranges.sort_by_key(|range| Reverse(range.start));
        Self(ranges)
    }

    /// The valid control blocks that start in the next chunk.
    fn step(&mut self, core: &mut Core) -> Vec<Rtt> {
        let Some(range) = self.0.last_mut() else {
            return Vec::new();
        };
        let start = range.start;
        let end = range.end.min(start + SCAN_CHUNK);
        let id_len = Rtt::RTT_ID.len() as u64;
        // Past the chunk's end, to find an ID that crosses it.
        let mut mem = vec![0; (range.end.min(end + id_len - 1) - start) as usize];
        range.start = end;
        if range.is_empty() {
            self.0.pop();
        }
        // Clock-gated or unpowered RAM faults; probe-rs's own scan skips it too.
        if core.read(start, &mut mem).is_err() {
            return Vec::new();
        }
        mem.windows(Rtt::RTT_ID.len())
            .enumerate()
            .filter(|(_, window)| *window == Rtt::RTT_ID)
            // The ID bytes alone, such as a copy in a buffer, aren't a block.
            .filter_map(|(offset, _)| Rtt::attach_at(core, start + offset as u64).ok())
            .collect()
    }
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

/// Makes defmt firmware wait when its buffer is full, which otherwise overwrites unread output.
/// Only while the channel is shown: nothing else empties the buffer.
fn block(
    core: &mut Core,
    rtt: &mut Rtt,
    shown: Option<Channel>,
    restore: &mut Option<ChannelMode>,
) -> Result<(), rtt::Error> {
    let Some(channel) = rtt
        .up_channels()
        .iter_mut()
        .find(|up| up.name() == Some("defmt"))
    else {
        return Ok(());
    };
    let shown = shown.is_some_and(|shown| {
        shown == Channel::All || matches!(shown, Channel::One(n) if n == channel.number())
    });
    if shown {
        let Ok(mode) = channel.mode(core) else {
            return Ok(());
        };
        if mode != ChannelMode::BlockIfFull {
            *restore = Some(mode);
            channel.set_mode(core, ChannelMode::BlockIfFull)?;
        }
    } else if let Some(mode) = restore.take() {
        channel.set_mode(core, mode)?;
        // A write already waiting doesn't look at the mode again: it needs the space.
        let mut unread = vec![0; channel.buffer_size()];
        channel.read(core, &mut unread)?;
    }
    Ok(())
}

fn core(session: &mut Option<Session>) -> Result<Core<'_>, rtt::Error> {
    let session = session
        .as_mut()
        .ok_or_else(|| rtt::Error::Probe(Error::Other("probe disconnected".into())))?;
    session.core(0).map_err(rtt::Error::Probe)
}

/// None if there is no valid block: the firmware may be setting it up, or its RAM may be off.
fn attach_at(core: &mut Core, address: u64) -> Result<Option<Rtt>, rtt::Error> {
    // An address from another chip's build may be a register that reading changes.
    let found = in_ram(core, address)
        .then(|| Rtt::attach_at(core, address).ok())
        .flatten();
    if found.is_none() {
        // Fails if it's the probe that is lost.
        core.core_halted()?;
    }
    Ok(found)
}

impl RttTransport {
    /// Drops the control block, to look for it again.
    fn release(&mut self) {
        if let Some(rtt) = self.rtt.take() {
            self.block = Some(rtt.ptr());
        }
        self.scan = None;
        self.listed = false;
        self.input.clear();
        self.next_attach = self.block.map(|_| Instant::now() + REBOOT_TIME);
    }

    fn check<T>(&mut self, result: Result<T, rtt::Error>) -> io::Result<T> {
        match result {
            Ok(value) => Ok(value),
            Err(rtt::Error::Probe(error)) => Err(io::Error::other(error)),
            Err(error) => {
                self.release();
                self.reset = true;
                Err(io::Error::new(io::ErrorKind::ConnectionReset, error))
            }
        }
    }

    /// Takes a step looking for the control block, or for other blocks once it's found.
    fn seek(&mut self) -> Result<(), rtt::Error> {
        let mut core = core(&mut self.session)?;
        let now = Instant::now();
        if let Some(rtt) = &mut self.rtt {
            if self.next_attach.is_none_or(|next| next <= now) {
                // A cleared or overwritten block may read as an idle one.
                let mut found =
                    attach_at(&mut core, rtt.ptr())?.ok_or(rtt::Error::ControlBlockNotFound)?;
                // The firmware may set up more channels after the block itself.
                if found.up_channels().len() != rtt.up_channels().len()
                    || found.down_channels().len() != rtt.down_channels().len()
                {
                    *rtt = found;
                    self.listed = false;
                }
                block(&mut core, rtt, Some(self.channel), &mut self.restore)?;
                self.next_attach = Some(now + ATTACH_INTERVAL);
            }
        } else {
            // The ELF may be newer than the running firmware, so the old address counts too.
            for address in self.block.into_iter().chain(self.elf_block) {
                self.rtt = attach_at(&mut core, address)?;
                if self.rtt.is_some() {
                    self.scan = None;
                    break;
                }
            }
        }
        // The firmware may not have set up the control block yet: wait for it.
        if self.rtt.is_none()
            && self.scan.is_none()
            && self.next_attach.is_none_or(|next| next <= Instant::now())
        {
            match &self.elf {
                Some(path) => {
                    // A rebuild may move the block; during a build the file may be unreadable.
                    if let Ok(address) = elf_block(path) {
                        self.elf_block = Some(address);
                    }
                    self.next_attach = Some(Instant::now() + ATTACH_INTERVAL);
                }
                // A project build counts only if its block is in RAM: it may be stale.
                None => {
                    self.rtt = self
                        .project_blocks
                        .iter()
                        .find_map(|(address, _)| Rtt::attach_at(&mut core, *address).ok());
                    if self.rtt.is_none() {
                        // Scanning skips read errors, so a lost probe shows only here.
                        core.core_halted()?;
                        self.scan = Some(Scan::new(&core));
                    }
                }
            }
        }
        // Scanning goes on after the first block, to tell about the others.
        if let Some(scan) = &mut self.scan {
            for block in scan.step(&mut core) {
                match &self.rtt {
                    None => self.rtt = Some(block),
                    Some(rtt) => {
                        self.notices.push_back(format!(
                            "RTT control blocks at {:#x} and {:#x}; showing the first, pass --elf to pick the running firmware's",
                            rtt.ptr(),
                            block.ptr()
                        ));
                    }
                }
            }
            if scan.0.is_empty() {
                self.scan = None;
                self.next_attach = Some(Instant::now() + ATTACH_INTERVAL);
            }
        }
        Ok(())
    }

    fn set_mode(&mut self, shown: Option<Channel>) -> Result<(), rtt::Error> {
        match &mut self.rtt {
            Some(rtt) => block(&mut core(&mut self.session)?, rtt, shown, &mut self.restore),
            None => Ok(()),
        }
    }

    fn receive(&mut self, buf: &mut [u8]) -> Result<usize, rtt::Error> {
        self.seek()?;
        if !self.listed && self.rtt.is_some() {
            self.listed = true;
            let block = self.rtt.as_ref().map(Rtt::ptr);
            self.found_elf = Some(self.elf.clone().or_else(|| {
                let mut builds = self.project_blocks.iter();
                let (_, path) = builds.find(|(address, _)| Some(*address) == block)?;
                Some(path.clone())
            }));
            self.set_mode(Some(self.channel))?;
            self.queue_channels()?;
        }
        self.transmit()?;
        self.source = None;
        let mut core = core(&mut self.session)?;
        let n = match (self.channel, &mut self.rtt) {
            (_, None) => 0,
            (Channel::One(number), Some(rtt)) => match up(rtt, number) {
                Some(up) => {
                    let read = up.read(&mut core, buf)?;
                    if read > 0 {
                        self.source = Some(Source {
                            number,
                            name: label(up.name(), number),
                            merged: false,
                        });
                    }
                    read
                }
                None => 0,
            },
            (Channel::All, Some(rtt)) => {
                let mut read = 0;
                let len = rtt.up_channels().len();
                for offset in 0..len {
                    let index = (self.next_channel + offset) % len;
                    let up = &mut rtt.up_channels()[index];
                    let n = up.read(&mut core, buf)?;
                    if n > 0 {
                        let number = up.number();
                        self.source = Some(Source {
                            number,
                            name: label(up.name(), number),
                            merged: true,
                        });
                        self.next_channel = (index + 1) % len;
                        read = n;
                        break;
                    }
                }
                read
            }
        };
        if n == 0 && self.scan.is_none() {
            sleep(self.poll);
        }
        Ok(n)
    }

    /// Writes what fits: waiting for more space without reading could block the firmware that makes it.
    fn transmit(&mut self) -> Result<(), rtt::Error> {
        if self.input.is_empty() {
            return Ok(());
        }
        let mut core = core(&mut self.session)?;
        // Without a down channel input is dropped: an error would read as a lost device.
        let Some(channel) = self.rtt.as_mut().and_then(|rtt| input(rtt, self.channel)) else {
            self.input.clear();
            return Ok(());
        };
        let n = channel.write(&mut core, &self.input)?;
        self.input.drain(..n);
        if n > 0 {
            self.input_until = Instant::now() + WRITE_TIMEOUT;
        } else if Instant::now() >= self.input_until {
            // Firmware that never reads its down channel isn't a lost device.
            self.input.clear();
        }
        Ok(())
    }

    fn reset_target(&mut self) -> Result<(), rtt::Error> {
        // Found before the reset, the block is cleared by it and quickly found again after it.
        while self.rtt.is_none() {
            self.seek()?;
            if self.next_attach.is_some() {
                break;
            }
        }
        let mut core = core(&mut self.session)?;
        let cleared = core
            .reset_and_halt(HALT_TIMEOUT)
            .and_then(|_| match &self.rtt {
                // RAM survives a reset: the old block would be taken for the new one.
                Some(rtt) => core.write_8(rtt.ptr(), &[0; Rtt::RTT_ID.len()]),
                None => Ok(()),
            });
        // Also after an error, or the target stays halted.
        let running = core.run();
        cleared?;
        Ok(running?)
    }
}

impl Transport for RttTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.receive(buf);
        self.check(result)
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if self.input.is_empty() {
            self.input_until = Instant::now() + WRITE_TIMEOUT;
        }
        self.input.extend_from_slice(data);
        Ok(())
    }

    fn reset(&mut self) -> io::Result<()> {
        let result = self.reset_target();
        self.release();
        result.map_err(io::Error::other)
    }

    fn describe(&self) -> String {
        self.description.clone()
    }

    fn quiet(&self) -> Duration {
        // A read can catch the firmware mid-burst; the rest comes a poll later.
        self.poll * 2
    }

    fn bare_lf(&self) -> bool {
        true
    }

    fn source(&self) -> Option<Source> {
        self.source.clone()
    }

    fn elf(&mut self) -> Option<Option<PathBuf>> {
        self.found_elf.take()
    }

    fn notice(&mut self) -> Option<String> {
        self.notices.pop_front()
    }

    fn select_channel(&mut self, channel: Option<usize>) -> io::Result<()> {
        let Some(n) = channel else {
            self.channel = Channel::All;
            self.notices.push_back("showing all up channels".into());
            return self.set_mode(Some(self.channel)).map_err(io::Error::other);
        };
        let name = match &mut self.rtt {
            Some(rtt) => {
                let up = up(rtt, n).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, format!("no RTT up channel {n}"))
                })?;
                label(up.name(), n)
            }
            None => n.to_string(),
        };
        self.channel = Channel::One(n);
        self.notices.push_back(format!("showing up {n}: {name}"));
        self.set_mode(Some(self.channel)).map_err(io::Error::other)
    }

    fn list_channels(&mut self) -> io::Result<()> {
        self.queue_channels().map_err(io::Error::other)
    }

    fn reconnect(&mut self) -> Result<String> {
        // Reset only on the first connect, like --reset-on-connect.
        self.under_reset = false;
        if let Some(path) = &self.elf {
            if let Ok(address) = elf_block(path) {
                self.elf_block = Some(address);
            }
        }
        if !std::mem::take(&mut self.reset) {
            self.attach()?;
        }
        Ok(PATH.to_owned())
    }
}

impl Drop for RttTransport {
    fn drop(&mut self) {
        _ = self.set_mode(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_target_reset_separately_from_probe_errors() {
        let args = clap::Parser::parse_from(["scat"]);
        let mut transport = RttTransport::new(None, &args).unwrap();
        let error = transport
            .check::<()>(Err(rtt::Error::ReadPointerChanged))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        assert!(transport.reset);

        transport.reset = false;
        let error = transport
            .check::<()>(Err(rtt::Error::Probe(Error::Timeout)))
            .unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::ConnectionReset);
        assert!(!transport.reset);
    }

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
