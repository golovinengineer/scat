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

use clap::{Parser, Subcommand, ValueEnum};
use regex_lite::Regex;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Parity {
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DataBits {
    #[value(name = "5")]
    Five,
    #[value(name = "6")]
    Six,
    #[value(name = "7")]
    Seven,
    #[value(name = "8")]
    Eight,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StopBits {
    #[value(name = "1")]
    One,
    #[value(name = "2")]
    Two,
}

#[cfg(feature = "defmt")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Decode {
    Auto,
    Text,
    Defmt,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Flow {
    None,
    RtsCts,
    XonXoff,
}

#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Reset {
    DtrPulse,
    RtsPulse,
    Esp32Reset,
    Esp32Bootloader,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Eol {
    Cr,
    Lf,
    Crlf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Map {
    Icrnl,
    Igncr,
    Inlcrnl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Backspace {
    Del,
    Bs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Timestamp {
    Off,
    Abs,
    Rel,
    Delta,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Color {
    Auto,
    Always,
    Never,
}

#[cfg(feature = "rtt")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    One(usize),
    All,
}

#[derive(Parser, Debug)]
#[command(name = "scat")]
#[command(about = "Serial CAT - A cross-platform CLI serial port tool for hardware developers", long_about = None)]
#[command(version)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Serial port path (e.g. /dev/ttyUSB0, COM3), or rtt / rtt:PROBE for RTT through a debug probe; omit to open the picker
    pub port: Option<String>,

    /// Connect to the device with this VID:PID, serial number, or text in its product or manufacturer name
    #[arg(long = "match", value_name = "TEXT", conflicts_with = "port", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    pub matching: Option<String>,

    /// Baud rate
    #[arg(short, long, default_value = "115200")]
    pub baud: u32,

    /// Data bits
    #[arg(long, default_value = "8")]
    pub data_bits: DataBits,

    /// Stop bits
    #[arg(long, default_value = "1")]
    pub stop_bits: StopBits,

    /// Parity
    #[arg(long, default_value = "none", ignore_case = true)]
    pub parity: Parity,

    /// Flow control
    #[arg(long, default_value = "none")]
    pub flow: Flow,

    /// Set DTR when opening the port
    #[arg(long, value_name = "on|off", value_parser = clap::builder::BoolishValueParser::new(), hide_possible_values = true)]
    pub dtr: Option<bool>,

    /// Set RTS when opening the port
    #[arg(long, value_name = "on|off", value_parser = clap::builder::BoolishValueParser::new(), hide_possible_values = true)]
    pub rts: Option<bool>,

    /// Reset sequence for serial ports; RTT resets through the probe
    #[arg(long, default_value = "dtr-pulse")]
    pub reset: Reset,

    /// Reset the device once after connecting: the --reset sequence, or through the probe for RTT
    #[arg(long)]
    pub reset_on_connect: bool,

    /// List serial ports (same as `scat list`)
    #[arg(short, long)]
    pub list: bool,

    /// Show incoming data as a hex dump
    #[arg(long)]
    pub hex: bool,

    /// What the device sends: text, defmt frames (needs --elf), or auto: defmt on RTT channels named defmt, else text
    #[cfg(feature = "defmt")]
    #[arg(long, default_value = "auto", requires_if("defmt", "elf"))]
    pub decode: Decode,

    /// defmt line format: default, oneline or a custom one such as "{t} {L} {s}"; colours in it are ignored
    #[cfg(feature = "defmt")]
    #[arg(long, value_name = "FORMAT", default_value = "default")]
    pub defmt_format: String,

    /// Show where each defmt message was logged; custom formats name the location themselves, as {f}:{l}
    #[cfg(feature = "defmt")]
    #[arg(long)]
    pub defmt_location: bool,

    /// Keep a status line at the bottom of the terminal
    #[arg(long)]
    pub status: bool,

    /// Prefix each line with a timestamp: abs (wall clock), rel (since connect) or delta (since the previous line)
    #[arg(long, default_value = "off")]
    pub timestamp: Timestamp,

    /// Colour log levels and --highlight matches (auto: in a terminal, unless NO_COLOR is set)
    #[arg(long, default_value = "auto")]
    pub color: Color,

    /// Reverse text matching this regex when colour is on; repeat for more patterns
    #[arg(long, value_name = "REGEX", value_parser = Regex::new)]
    pub highlight: Vec<Regex>,

    /// Append the session to this file as plain text (device ANSI escapes removed)
    #[arg(long, value_name = "FILE")]
    pub log: Option<PathBuf>,
    /// Log the device's bytes unchanged; not with --channel all
    #[arg(long, conflicts_with_all = ["log_timestamp", "log_tx"])]
    pub log_raw: bool,
    /// Timestamps in the log; default: follow --timestamp and Ctrl-T t
    #[arg(long)]
    pub log_timestamp: Option<Timestamp>,
    /// Also log what is sent, as lines starting with [TX]
    #[arg(long)]
    pub log_tx: bool,

    /// What Enter sends
    #[arg(long, default_value = "cr")]
    pub send_eol: Eol,

    /// Map incoming bytes, comma-separated: icrnl (CR to LF), igncr (drop CR), inlcrnl (LF without a CR to CR LF)
    #[arg(long, value_delimiter = ',')]
    pub map: Vec<Map>,

    /// Show typed characters locally
    #[arg(long)]
    pub echo: bool,

    /// What Backspace sends
    #[arg(long, default_value = "del")]
    pub backspace: Backspace,

    /// Exit when the device disconnects instead of waiting for it to come back
    #[arg(long)]
    pub no_reconnect: bool,

    /// Exit after this much time without data from the device (e.g. 500ms, 2s, 1m)
    #[arg(long, value_parser = parse_duration)]
    pub timeout: Option<Duration>,

    /// RTT target chip as probe-rs names it (e.g. STM32F411RETx); default: auto-detect
    #[cfg(feature = "rtt")]
    #[arg(long, global = true, value_name = "NAME")]
    pub chip: Option<String>,

    /// Firmware ELF, for defmt decoding and to locate the RTT control block by its _SEGGER_RTT symbol; RTT default: the project's build if its block is in RAM, else scan RAM
    #[cfg(any(feature = "rtt", feature = "defmt"))]
    #[arg(long, global = true, value_name = "FILE")]
    pub elf: Option<PathBuf>,

    /// Debug probe clock in kHz; default: 4000 or 2000, whichever the probe takes, and 400 if attaching fails at it
    #[cfg(feature = "rtt")]
    #[arg(long, global = true, value_name = "KHZ")]
    pub speed: Option<u32>,

    /// Don't attach to debug probes to find RTT targets for the picker and `scat list`:
    /// letting go of a probe halts its target's cores for a moment
    #[cfg(feature = "rtt")]
    #[arg(long, global = true)]
    pub no_rtt_discovery: bool,

    /// How often to poll RTT when there is no data
    #[cfg(feature = "rtt")]
    #[arg(long, value_name = "DURATION", default_value = "10ms", value_parser = parse_duration)]
    pub rtt_poll: Duration,

    /// RTT up channel to show, or all to merge them with a [name] prefix on each line; the down channel with the same number takes input, else down channel 0
    #[cfg(feature = "rtt")]
    #[arg(long, value_name = "N|all", default_value = "0", value_parser = parse_channel)]
    pub channel: Channel,

    /// Attach to the RTT target under reset; for chips without debug access in reset (e.g. nRF54L15), use --reset-on-connect
    #[cfg(feature = "rtt")]
    #[arg(long)]
    pub connect_under_reset: bool,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List serial ports
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// List the chip names probe-rs knows, for --chip
    #[cfg(feature = "rtt")]
    Chips {
        /// Only show names containing this text
        filter: Option<String>,
    },
}

#[cfg(feature = "rtt")]
fn parse_channel(s: &str) -> Result<Channel, String> {
    if s == "all" {
        Ok(Channel::All)
    } else {
        s.parse()
            .map(Channel::One)
            .map_err(|_| format!("invalid channel '{s}': use a channel number or all"))
    }
}

fn parse_duration(s: &str) -> Result<Duration, String> {
    let (number, scale) = if let Some(number) = s.strip_suffix("ms") {
        (number, 0.001)
    } else if let Some(number) = s.strip_suffix('s') {
        (number, 1.0)
    } else if let Some(number) = s.strip_suffix('m') {
        (number, 60.0)
    } else {
        (s, 1.0)
    };
    number
        .parse::<f64>()
        .ok()
        .and_then(|n| Duration::try_from_secs_f64(n * scale).ok())
        .ok_or_else(|| format!("invalid duration '{s}': use e.g. 500ms, 2s or 1m"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "rtt")]
    #[test]
    fn parses_channels() {
        assert_eq!(parse_channel("0"), Ok(Channel::One(0)));
        assert_eq!(parse_channel("12"), Ok(Channel::One(12)));
        assert_eq!(parse_channel("all"), Ok(Channel::All));
        assert!(parse_channel("none").is_err());
    }

    #[test]
    fn parses_durations() {
        for (input, expected) in [
            ("500ms", Duration::from_millis(500)),
            ("2s", Duration::from_secs(2)),
            ("1.5s", Duration::from_millis(1500)),
            ("1m", Duration::from_secs(60)),
            ("3", Duration::from_secs(3)),
        ] {
            assert_eq!(parse_duration(input), Ok(expected));
        }
    }

    #[test]
    fn rejects_invalid_durations() {
        for input in ["abc", "-1s", "2h", ""] {
            assert!(parse_duration(input).is_err(), "accepted {input:?}");
        }
    }
}
