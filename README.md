# scat

A serial terminal for embedded developers, for Linux, macOS and Windows.
Inspired by [tio](https://github.com/tio/tio): simple, with sensible defaults.

Flashing through [probe-rs](https://probe.rs) comes next: see [Planned](#planned) and the
[milestones](https://github.com/golovinengineer/scat/milestones).

## Features

- Interactive serial terminal that keeps your scrollback, with a `Ctrl-T` command key
- Auto-reconnect when a USB device resets (even if its path changes), or RTT after a target reset or probe replug
- Port list with USB serial numbers and a guess at the board or chip, also as JSON
- Interactive port picker and matching by VID:PID, serial, product or manufacturer
- Line timestamps (wall clock, since connect, or since the previous line)
- Log levels coloured (Zephyr, ESP-IDF, `log`-style), plus `--highlight` for your own patterns
- Session logging to a file as plain text or raw bytes, optionally with what you sent
- Optional status line with port, connection state, RX/TX and modes
- Hex view that fills rows as bytes arrive, local echo, line-ending and backspace mapping
- DTR/RTS control, break, flow control and reset sequences (ESP32 auto-reset included)
- RTT through a debug probe with probe-rs (`--no-default-features` builds serial only)
- defmt decoding with the firmware's ELF, coloured by level, optionally with file and line; over RTT it turns on by itself, also next to plain-text channels
- Works in pipes and redirects, with `--timeout` for scripts
- Clear errors for missing, busy and permission-denied ports

## Planned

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
scat                         # pick a serial port or RTT target; connects if there is one
scat --match 303a:1001       # match a VID:PID, serial, product or manufacturer; then debug probes
scat list                    # list serial ports and debug probes, with RTT targets or why not
scat list --json             # the same as JSON; probes have "type": "probe"
scat chips nrf54             # chip names for --chip
scat /dev/ttyACM0            # connect at 115200 8N1
scat COM3 --baud 921600      # Windows
scat /dev/ttyACM0 --hex      # hex dump
scat /dev/ttyACM0 --status   # status line: port, RX/TX, modes
scat /dev/ttyACM0 --log session.log  # also append the session to a file (plain text)
scat /dev/ttyACM0 --timestamp rel  # prefix lines with seconds since connect
scat /dev/ttyACM0 --highlight 'fail|timeout'  # mark matches; log levels are coloured too
scat /dev/ttyACM0 > log.txt  # capture to a file
scat /dev/ttyUSB0 --reset esp32-reset --reset-on-connect  # reset an ESP32 on connect
echo help | scat /dev/ttyACM0 --timeout 2s  # send, print the answer, exit
scat rtt --reset-on-connect  # reset the target and show its output from boot
scat rtt --elf target/thumbv7em-none-eabihf/debug/app  # RTT through the only debug probe
scat rtt:0483:374b --chip STM32F411RETx  # RTT through the probe matching 0483:374b, scanning RAM
scat rtt --channel all  # merge all RTT up channels, each line starting with its [channel name]
scat /dev/ttyACM0 --decode defmt --elf target/thumbv7em-none-eabihf/debug/app  # decode defmt frames
scat --help
```

Without `--chip`, scat takes the chip from the `probe-rs run --chip` runner in `.cargo/config.toml` or from `Embed.toml`, else lets probe-rs detect it.

RTT firmware often ends lines with LF alone. On a terminal scat adds the missing CR; logs, files and pipes stay without it.

scat decodes an RTT channel named `defmt` by itself when `--elf` is given or the project's own build is running; with `--channel all` the other channels stay text. `--decode defmt` decodes everything, on serial ports too, and needs `--elf`; `--decode text` turns decoding off. `--defmt-format` takes `default`, `oneline` or a [custom format](https://defmt.ferrous-systems.com/custom-log-output), whose colours are ignored: scat colours lines by level. `--defmt-location` adds the file and line, which need `debug = 2` in the firmware's cargo profile. `--map` doesn't apply to defmt.

While scat shows a `defmt` channel, it makes the firmware wait when the RTT buffer is full, as messages would be lost otherwise, and sets the channel back on exit. If scat is killed or the probe is unplugged it can't, and the firmware stops at a full buffer whenever scat isn't connected, until the target is reset.

With no port given, scat attaches to each debug probe for a moment, without resetting the target, and offers the ones whose firmware has an RTT control block next to that board's serial ports; `scat list` shows why the others aren't offered. Letting go of a probe halts its target's cores for a moment, as probe-rs clears breakpoints: for firmware that can't take that (a BLE stack, say), pass `--no-rtt-discovery`.

RTT has no way to announce new data, so scat keeps reading the target's RAM through the probe, on Arm chips without halting the core. When there is nothing new it waits `--rtt-poll` (10 ms by default) before the next read. A shorter wait helps when bursts overflow a small RTT buffer; a longer one puts less load on the probe and the target's memory bus. To measure sleep current, quit scat, and power-cycle the board if the current stays high: an attached probe can keep the chip's debug logic and clocks running in sleep, however rarely scat polls. A debugger can't use the probe while scat has it open.

`--status` keeps the bottom row with a scroll region, so output still reaches scrollback. It is off in tmux and screen, which keep history only for full-screen scrolling. Some terminals, such as Rex, push the screen into scrollback when a pane with a status line gets shorter, so shrinking a mostly empty pane can move its content and blank lines there.

In a session, press `Ctrl-T`, then:

| Key | Action |
| --- | --- |
| `q` | quit |
| `?` | show help |
| `c` | clear the screen |
| `e` | toggle local echo |
| `h` | toggle hex view |
| `t` | cycle timestamps (off, abs, rel, delta) |
| `l` | toggle logging (to --log, or scat-<port>-<time>.log) |
| `s` | show RX/TX bytes and uptime |
| `i` | list RTT channels |
| `0`–`9` | show RTT up channel 0–9 |
| `a` | show all RTT up channels merged, as `--channel all` |
| `d` | toggle DTR |
| `r` | toggle RTS |
| `b` | send a break |
| `R` | reset the device (`--reset` sequence, or the probe for RTT) |
| `Ctrl-T` | send a literal Ctrl-T |

## License

Apache License 2.0. See [LICENSE](LICENSE).

## Author

Sergey Golovin <golovinengineer@icloud.com>
