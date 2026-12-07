# scat

A serial terminal for embedded developers, for Linux, macOS and Windows.
Inspired by [tio](https://github.com/tio/tio): no menus and sensible defaults.

Reconnecting to boards that reset and RTT through [probe-rs](https://probe.rs)
come next: see [Planned](#planned) and the
[milestones](https://github.com/golovinengineer/scat/milestones).

## Features

- Interactive serial terminal that keeps your scrollback, with a `Ctrl-T` command key
- Hex view, local echo, line-ending and backspace mapping
- Works in pipes and redirects, with `--timeout` for scripts
- Clear errors for missing, busy and permission-denied ports

## Planned

- Auto-reconnect when a USB device resets, matched by USB serial number
- Port picker and board detection (CH340, CP210x, FTDI, ST-Link VCP, ESP32 USB-JTAG, ...)
- Timestamps, log-level colouring, session logging
- RTT via probe-rs (on by default, `--no-default-features` builds serial only)
- defmt decoding over RTT and serial
- Flash, reset and attach in one step (`cargo run` runner)
- MCUmgr/SMP image management for MCUboot apps

## Install

```bash
# macOS and Linux, with Homebrew
brew install golovinengineer/tap/scat

# Windows, with Scoop
scoop bucket add golovinengineer https://github.com/golovinengineer/scoop-bucket
scoop install scat

# With Rust
cargo install scat --locked
```

On Debian and Ubuntu, use the [APT repository](https://github.com/golovinengineer/apt).
For a plain binary, see the
[latest release](https://github.com/golovinengineer/scat/releases/latest).

To build with Rust on Linux, install `pkg-config` and `libudev-dev` (Debian/Ubuntu) or
`systemd-devel` (Fedora) first. The released Linux binaries need neither.

## Usage

```bash
scat --list                  # list serial ports
scat /dev/ttyACM0            # connect at 115200 8N1
scat COM3 --baud 921600      # Windows
scat /dev/ttyACM0 --hex      # hex dump
scat /dev/ttyACM0 > log.txt  # capture to a file
echo help | scat /dev/ttyACM0 --timeout 2s  # send, print the answer, exit
scat --help
```

In a session, press `Ctrl-T`, then:

| Key | Action |
| --- | --- |
| `q` | quit |
| `?` | show help |
| `c` | clear the screen |
| `e` | toggle local echo |
| `h` | toggle hex view |
| `s` | show RX/TX bytes and uptime |
| `Ctrl-T` | send a literal Ctrl-T |

## License

Apache License 2.0. See [LICENSE](LICENSE).

## Author

Sergey Golovin <golovinengineer@icloud.com>
