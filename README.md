# scat

A serial and RTT terminal for embedded developers. Inspired by
[tio](https://github.com/tio/tio): no menus, sensible defaults, and it
copes with boards that reset and re-enumerate. RTT through
[probe-rs](https://probe.rs) will work the same way as a serial port.

> **Status: early alpha.** Only port listing and argument parsing work
> today. The interactive terminal (milestone M1) is in progress. See
> [DEVELOPMENT_PLAN.md](DEVELOPMENT_PLAN.md) and the
> [milestones](https://github.com/golovinengineer/scat/milestones).

## Planned

- Serial terminal with a `Ctrl-T` command key, local echo, line-ending mapping, hex view
- Auto-reconnect when a USB device resets, matched by USB serial number
- Port picker and board detection (CH340, CP210x, FTDI, ST-Link VCP, ESP32 USB-JTAG, ...)
- Timestamps, log-level colouring, session logging
- RTT via probe-rs (on by default, `--no-default-features` builds serial only)
- defmt decoding over RTT and serial
- Flash, reset and attach in one step (`cargo run` runner)
- MCUmgr/SMP image management for MCUboot apps

## Install

```bash
cargo install scat --version 0.1.0-alpha.1
```

On Linux, install `pkg-config` and `libudev-dev` (Debian/Ubuntu) or
`systemd-devel` (Fedora) first.

## Usage

```bash
scat --list                 # list serial ports
scat /dev/ttyACM0           # connect at 115200 8N1
scat COM3 --baud 921600     # Windows
scat --help
```

## License

Apache License 2.0. See [LICENSE](LICENSE).

## Author

Sergey Golovin <golovinengineer@icloud.com>
