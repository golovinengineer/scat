# scat: development plan

A terminal for talking to the device on your desk. Serial and RTT work
the same way, and the defaults suit an embedded developer, not a modem
user from 1995.

Inspired by [tio](https://github.com/tio/tio) (simple, no menus, it
reconnects on its own) and minicom (does many things), with probe-rs for
RTT and flashing.

---

## 1. Product principles

1. **Zero-config first run.** `scat` with no arguments shows a list of
   ports and probes to pick from. 115200 8N1 is the default. No setup
   menus.
2. **The device will reset and re-enumerate.** Treat that as normal.
   Reconnect on its own, find the device again by USB serial number (the
   path can change), and show a marker in the output instead of exiting.
3. **One UX for every transport.** Serial, RTT and (later) TCP share the
   same keys, logging, timestamps, hex mode and decoders.
4. **Plays well with the shell.** Output stays in the terminal's own
   scrollback, so copy-paste, tmux and `| grep` keep working. When
   stdout is not a TTY, scat drops the UI and streams bytes.
5. **Small core, optional extras.** probe-rs is a large dependency, so
   RTT and flashing go behind a cargo feature. Flashing stays at
   "flash + reset + attach". It is not a debugger.

## 2. Current state (audit, 2026-12-04)

| Area | State |
|---|---|
| CLI (`clap`) | Port, baud, data/stop bits, parity, `--list`. Well covered by `tests/cli_args_tests.rs`. |
| Port listing | Works: prints VID/PID, manufacturer, product. Does not show the USB serial number. |
| Open port | Works, but **`parity` is ignored** (always `Parity::None` in `serial::open_port`). |
| Terminal session | **Placeholder**: `ui::run` enters the alternate screen, sleeps 2 s, exits. No I/O. |
| Alternate screen | Wrong for a serial terminal: everything received is lost when scat exits. Remove it. |
| `tokio` | Declared but unused (compiler warns). probe-rs and serialport are blocking APIs anyway. |
| Misc | `Cargo.toml` repository URL is a placeholder. 11 build warnings. |

In short, scat has argument parsing and port listing, and the core loop
does not exist yet.

## 3. Architecture

```
            ┌──────────── CLI / config / profiles ───────────┐
            │                                                │
   ┌────────▼────────┐   events    ┌──────────────────────┐  │
   │   Transport     │────────────▶│      Session         │  │
   │  (trait)        │◀────────────│  - key handling      │  │
   │  ├ Serial       │   bytes     │  - status line       │  │
   │  ├ Rtt (feat)   │             │  - reconnect logic   │  │
   │  └ Tcp (later)  │             └──────────┬───────────┘  │
   └─────────────────┘                        │              │
                                  ┌───────────▼───────────┐  │
                                  │   Output pipeline     │  │
                                  │ decoder → filters →   │  │
                                  │ sinks (tty, log file) │  │
                                  └───────────────────────┘  │
```

- **`Transport` trait**: `read`, `write`, `reconnect`, `describe`, plus
  optional controls (`set_dtr`, `set_rts`, `send_break`,
  `select_channel`). Serial and RTT each implement it, so everything
  above this layer is shared.
- **Threads + channels, no tokio.** One reader thread per transport, one
  stdin/key thread, and the main thread runs the session loop on a
  `crossbeam-channel` (or `std::sync::mpsc`) select. probe-rs is
  synchronous, so tokio would only add friction. Drop the dependency.
- **Output pipeline**: bytes → decoder (raw text, hex, defmt) →
  line-based filters (timestamps, log-level colouring, search
  highlighting) → sinks (terminal, log file). This is the place to test
  without hardware.
- **UI mode**: inline / tio-style. Raw mode, no alternate screen, an
  optional one-line status bar, and a prefix key (default `Ctrl-T`, like
  tio) for commands. This keeps native scrollback. A full-screen TUI
  (ratatui) can come later as `--tui` for split RTT channel views.
- **Feature flags**: `default = ["rtt", "defmt"]` (decided), `rtt = ["dep:probe-rs"]`,
  `flash = ["rtt"]`, `defmt = ["dep:defmt-decoder", "dep:colored"]`, `smp = [...]`. `cargo install
  scat --no-default-features` gives a small serial-only binary.

Proposed module layout:

```
src/
  main.rs            CLI entry, dispatch
  cli.rs             clap definitions (moved out of main.rs)
  config.rs          TOML config + profiles
  session.rs         event loop, prefix-key commands, reconnect
  term.rs            raw mode guard, status line, colours
  transport/mod.rs   Transport trait, TransportEvent
  transport/serial.rs
  transport/rtt.rs   (feature = "rtt")
  pipeline/          decoder.rs, hex.rs, timestamp.rs, highlight.rs, log.rs
  flash.rs           (feature = "flash")
  discover.rs        port/probe listing, interactive picker, matching
```

### CLI shape

```
scat                              # picker: serial ports and RTT targets; connects if only one
scat /dev/ttyACM0 [-b 921600]     # serial (tio-compatible form)
scat --match 303a:1001            # match by VID:PID / serial / name substring
scat my-board                     # named profile from config
scat rtt [--chip nRF52840_xxAA] [--elf fw.elf] [--channel 0]  # the only probe
scat rtt:0483:374b                # RTT through this probe (VID:PID, serial or name)
scat flash fw.elf [--chip ...] [--then rtt|serial]
scat list [--json]                # ports + probes (keep --list as alias)
```

The positional port and the subcommands can live side by side with clap
`args_conflicts_with_subcommands`. A profile name and a port path are
told apart by checking whether the path exists. `rtt` and `rtt:PROBE`
are endpoints like a port path, not a subcommand, so every terminal
option works the same for both; `rtt` can't be a profile name.

---

## 4. Milestones

Each milestone ends with a release you can use. Order matters: get M1
right before adding features.

### M0: Cleanup (small)

- [ ] Pass `parity` through to `serialport` (bug).
- [ ] Remove the alternate screen and the `tokio` dependency.
- [ ] Move clap definitions to `cli.rs`. Use `clap::ValueEnum` for
      parity, data bits and stop bits (drops the hand-written `FromStr`
      and gives nicer help).
- [ ] Fix the repository URL. Make `cargo clippy -- -D warnings` clean.
- [ ] CI (GitHub Actions): build + test + clippy on Linux, macOS,
      Windows.

### M1: A working serial terminal (the MVP)

- [ ] `Transport` trait + `SerialTransport`.
- [ ] Reader thread → stdout. Key thread → port. RAII guard that always
      restores the terminal (including on panic).
- [ ] Prefix-key commands (`Ctrl-T` then a key): `q` quit, `?` help,
      `c` clear, `e` local echo, `h` hex mode, `t` timestamps, `s`
      stats, `Ctrl-T` sends a literal Ctrl-T.
- [ ] Line endings: map outgoing Enter to CR / LF / CRLF; map incoming
      CR/LF (`--map` like tio: `icrnl`, `onlcrnl`...).
- [ ] Clear error messages: port busy (show which process, if the OS can
      tell), permission denied (Linux: suggest the `dialout` group /
      udev rule), not found (suggest `scat list`).
- [ ] Non-TTY mode: `scat /dev/ttyACM0 > log.txt` and
      `echo cmd | scat ...` work without raw mode.
- [ ] Tests: run the pipeline on byte streams; end-to-end test over a
      pty pair (`socat` / `openpty`) on Unix.

**Done when** you can talk to an ESP32 / STM32 / nRF board every day
instead of using tio.

### M2: Behaviour for embedded devices

- [ ] **Auto-reconnect**: on disconnect, wait for the same device
      (match by USB serial number, then VID:PID+location, then path).
      Print `--- disconnected ---` / `--- reconnected ---` markers.
      On by default; `--no-reconnect` turns it off.
- [ ] **Discovery & picker**: `scat list` shows path, VID:PID, serial
      number, product and a guessed board name (built-in table of common
      chips: CH340, CP210x, FTDI, ESP32-S3 USB-JTAG, ST-Link VCP, J-Link
      CDC, CMSIS-DAP, RP2040...). `scat` with no args opens a fuzzy
      picker. `--match <text>` selects without the picker.
- [ ] **Control lines**: toggle DTR/RTS, send break, and a `reset`
      command with configurable sequences (`esp32-reset`,
      `esp32-bootloader`, plain DTR pulse).
- [ ] **Timestamps**: off / absolute / relative / delta per line.
- [ ] **Log-level highlighting**: colour lines by level for common
      formats (Zephyr `<err>`, ESP-IDF `E (123)`, defmt, `log` crate,
      generic `ERROR|WARN|INFO`). Leave ANSI colours from the device
      unchanged.
- [ ] **Session log**: `--log file` (plain text with timestamps) and
      `Ctrl-T l` to toggle it at runtime.
- [ ] Status line (optional, `--status`): transport, settings, RX/TX
      counts, connection state, log/hex/timestamp indicators.

### M3: RTT via probe-rs (`feature = "rtt"`)

RTT is an endpoint like a serial port, not a separate mode: it shows up
in the same picker and opens with the same terminal options.

- [x] probe-rs behind the `rtt` feature; `scat list` shows debug probes.
- [x] Choosing the chip, in priority order: `--chip`, then the profile,
      then the `probe-rs run --chip X` runner in `.cargo/config.toml`,
      then `Embed.toml`, then ARM auto-detection where probe-rs supports
      it. Otherwise fail with a clear error that names `scat chips
      <filter>`. Auto-discovery depends on this, so it comes first.
- [x] `RttTransport` and the `rtt[:PROBE]` endpoint: open the probe →
      attach **without halting** the target → find the control block →
      stream up-channel 0; down-channel 0 takes keyboard input. The
      control block comes from the `_SEGGER_RTT` symbol in `--elf`,
      otherwise a scan of the chip's RAM ranges. When it isn't there
      yet (the firmware hasn't started), wait for it like serial waits
      for a port. Linux: a udev rules hint when access is denied.
- [x] **Auto-discovery**: with no endpoint given, try each probe in
      parallel with a time limit (attach, find the block, detach; never
      reset). A probe with a target and an RTT block is an endpoint;
      one endpoint in total connects right away, several open the
      picker. A probe's RTT target is listed right after its own serial
      ports (same USB serial number).
      Probes without a known chip, target or RTT block stay out of the
      picker; `scat list` shows them with the reason. An explicit port
      never touches the probes.
- [x] **Multiple channels**: `--channel N|all`, `Ctrl-T 0-9` and `Ctrl-T a` to switch,
      `Ctrl-T i` to list channels, and channel lists on attach; merged output
      has `[name]` prefixes.
- [x] **Reconnect after target reset**: detect a lost or reinitialised
      control block (the address changed or the buffer pointers reset)
      and attach again. Same markers as serial.
- [x] Polling interval setting (`--rtt-poll`). Note the effect on halting/debugging
      and on power-sensitive targets (attaching keeps debug clocks
      running in sleep) in the docs.

**Done when** plain `scat` in a firmware project with one board attached
opens its RTT output as easily as `scat /dev/ttyACM0` opens a port.

### M4: defmt decoding (`feature = "defmt"`)

- [ ] defmt decoder stage (`defmt-decoder` crate) fed by `--elf`. Works
      over **both RTT and serial** (rzcobs-framed defmt over UART is
      common, and few tools decode it).
- [x] Location info (`file:line`) and log levels mapped to the M2
      highlighting.
- [ ] Warn when the ELF does not match the running firmware (compare the
      defmt version/table, or the RTT block address).

### M5: Flash and go (`feature = "flash"`)

Keep it small: **flash + reset + attach**. Nothing more.

- [ ] `scat flash fw.elf|.hex|.bin --chip X [--base-addr 0x...]` with a
      progress bar (probe-rs `flashing::download_file_with_options`).
- [ ] `--then rtt` (re-attach using the same ELF) / `--then serial
      <port>` (wait for the port to re-enumerate, then open it). This
      covers the main daily loop: build → flash → watch logs.
- [ ] Cargo runner use: `runner = "scat flash --then rtt --chip X"` so
      that `cargo run` flashes and opens the monitor.
- [x] `Ctrl-T R` inside an RTT session: reset the target over the probe.
- [ ] `Ctrl-T f`: flash the last ELF again, then re-attach.

### M6: Config & profiles

- [ ] TOML config: global `~/.config/scat/config.toml` + project
      `.scat.toml` (searched upward from the current directory, like
      `.cargo/`).
- [ ] Profiles: name → transport, match rule, baud, line mapping, reset
      sequence, chip, ELF path, decoders, log file. `scat my-board` uses
      a profile.
- [ ] Remember the last device used per project directory, so plain
      `scat` reconnects to it.
- [ ] Key bindings and colours settable in config (prefix key
      included).
- [ ] Macros: `Ctrl-T F1..F12` sends a configured string (escape
      sequences allowed).

### M7: MCUmgr / SMP (`feature = "smp"`)

Useful for any app built with MCUboot (Zephyr, NuttX, Mynewt, RIOT), and
also for MCUboot serial recovery mode.

- [ ] SMP protocol core: serial framing (base64 + CRC16, packet
      start/continuation markers), CBOR, request/response matching, MTU
      handling. Evaluate existing crates first.
- [ ] `scat smp image list|upload|test|confirm|erase` with progress and
      resume. Image hash/version shown before upload.
- [ ] `scat smp os reset|echo|info`, `scat smp settings read|write`.
- [ ] MCUboot serial recovery: wait-for-bootloader flow and clear docs.
- [ ] SMP **inside a terminal session**: on a UART shared by Zephyr
      shell and mcumgr, `Ctrl-T u <file>` pauses output, uploads, and
      resumes.

---

## 5. Backlog (after 1.0, pick when needed)

- **Send file** / XMODEM / YMODEM: old serial file-transfer protocols
  (128-byte packets with checksum and ACK), still used by U-Boot
  `loadx/loady` and some vendor ROM bootloaders.
- SMP over UDP / BLE (after M7 is solid on serial).
- **TCP transport** (`scat tcp://host:port`) for ser2net / ESP-Link /
  remote labs, and a **socket/pty server** so other tools can share the
  same connection (as tio does).
- `scat flash --then serial` without a port argument: use the probe's
  own serial port, paired in M3.
- `--tui` full-screen mode with split panes (several RTT channels, or
  serial + RTT side by side).
- Search in the session (`Ctrl-T /`), filter mode.
- Scripting hooks (on line match → run command / send string), e.g.
  automatic tests that wait for `"PASS"`.
- Shell completions and a man page (`clap_complete`, `clap_mangen`).
- High-baud stress test (≥3 Mbaud, 0 bytes lost) in CI using a
  loopback/pty.

## 6. Explicitly out of scope

- Debugger features (breakpoints, GDB server, memory editing). Use
  probe-rs / VS Code for those.
- Modem dialling, Zmodem, minicom-style menus.
- A plugin ABI.

## 7. Decisions

1. **Inline UI**: decided. Inline (tio-style) by default, which keeps
   native scrollback and pipes. A full-screen `--tui` may come later.
2. **Prefix key `Ctrl-T`**: decided, settable in config. Rejected:
   `Ctrl-A`/`Ctrl-B` (tmux/screen, shell line editing), `Ctrl-S`/`Ctrl-Q`
   (XOFF/XON flow control), `Ctrl-C/D/E/F/U/W/K/L` (used by device shells).
   `Ctrl-T` is unbound in the Zephyr shell, and tio users already know it.
3. **`rtt` is a default feature**: decided. `cargo install scat` includes
   RTT. `--no-default-features` gives a small serial-only build.
4. **RTT is an endpoint, not a subcommand**: decided 2026-12-16. RTT
   targets share the picker with serial ports (`scat rtt[:PROBE]` names
   one), and a probe is listed there only when it has a target with an
   RTT block.

## 8. Testing strategy

- **Unit**: pipeline stages, line-ending mapping, config merging, device
  matching rules, CLI parsing (current suite).
- **Integration (Unix)**: pty pair stands in for a serial device.
  Covers echo, reconnect (close/reopen the pty), non-TTY mode.
- **Hardware (manual, release checklist)**: CH340/CP2102 adapter,
  ESP32-S3 native USB (re-enumerates on reset), STM32 Nucleo (ST-Link
  VCP + RTT), nRF52840-DK (J-Link), RP2040 + debugprobe (CMSIS-DAP).
- **CI**: Linux/macOS/Windows build + unit tests. The RTT feature is
  compiled on every platform even though it is not exercised.
