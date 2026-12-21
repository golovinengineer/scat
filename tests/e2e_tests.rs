#![cfg(unix)]

use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use nix::pty::openpty;
use nix::sys::termios::{tcgetattr, LocalFlags};
use nix::unistd::ttyname;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Tests run one at a time: a concurrent spawn briefly inherits the other tests' pipes,
/// and creating ptys in parallel can fail on macOS.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pty() -> (File, OwnedFd) {
    let pair = openpty(None, None).unwrap();
    // The clone is close-on-exec; if scat inherited the master, dropping it here
    // would not hang up the port.
    let master = pair.master.try_clone().unwrap();
    (File::from(master), pair.slave)
}

struct Scat(Child);

impl Drop for Scat {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(port: &Path, args: &[&str], stdin: Stdio, stdout: Stdio, stderr: Stdio) -> Scat {
    let mut command = Command::new(env!("CARGO_BIN_EXE_scat"));
    command.arg(port).args(args);
    // serialport's baud ioctl fails on macOS ptys; 0 skips it.
    #[cfg(target_os = "macos")]
    command.args(["--baud", "0"]);
    Scat(
        command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap(),
    )
}

fn read_until<R: Read + AsFd>(mut fd: R, end: &[u8]) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut collected = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let poll_fd = PollFd::new(fd.as_fd(), PollFlags::POLLIN);
        if poll(&mut [poll_fd], PollTimeout::try_from(remaining).unwrap()).unwrap() == 0 {
            panic!("timeout after reading {collected:?}");
        }
        let n = fd
            .read(&mut buf)
            .unwrap_or_else(|e| panic!("read failed after {collected:?}: {e}"));
        if n == 0 {
            panic!("EOF after reading {collected:?}");
        }
        collected.extend_from_slice(&buf[..n]);
        if collected.ends_with(end) {
            return collected;
        }
    }
}

fn wait_exit(scat: &mut Scat) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = scat.0.try_wait().unwrap() {
            return status;
        }
        assert!(Instant::now() < deadline, "scat did not exit");
        thread::sleep(Duration::from_millis(10));
    }
}

fn output_case(args: &[&str], input: &[u8], expected: &[u8]) {
    let _serial = serial();
    let (mut master, slave) = pty();
    let mut scat = spawn(
        &ttyname(&slave).unwrap(),
        args,
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    );
    read_until(scat.0.stderr.take().unwrap(), b"to quit.\n");
    master.write_all(input).unwrap();
    assert!(wait_exit(&mut scat).success());
    let mut output = Vec::new();
    scat.0
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut output)
        .unwrap();
    assert_eq!(output, expected);
}

#[test]
fn reconnects_after_disconnect() {
    let _serial = serial();
    let (master1, slave1) = pty();
    let (mut master2, slave2) = pty();
    let link = Path::new(env!("CARGO_TARGET_TMPDIR")).join("scat-reconnect-pty");
    let _ = std::fs::remove_file(&link);
    symlink(ttyname(&slave1).unwrap(), &link).unwrap();
    let mut scat = spawn(&link, &[], Stdio::null(), Stdio::piped(), Stdio::piped());
    let mut stderr = scat.0.stderr.take().unwrap();
    read_until(&mut stderr, b"to quit.\n");
    drop(master1);
    read_until(&mut stderr, b"--- disconnected ---\n");
    std::fs::remove_file(&link).unwrap();
    symlink(ttyname(&slave2).unwrap(), &link).unwrap();
    read_until(
        &mut stderr,
        format!("--- reconnected ({}) ---\n", link.display()).as_bytes(),
    );
    master2.write_all(b"reconnected\n").unwrap();
    assert_eq!(
        read_until(scat.0.stdout.take().unwrap(), b"reconnected\n"),
        b"reconnected\n"
    );
    let _ = std::fs::remove_file(&link);
}

#[test]
fn no_reconnect_exits_with_error() {
    let _serial = serial();
    let (master, slave) = pty();
    let mut scat = spawn(
        &ttyname(&slave).unwrap(),
        &["--no-reconnect"],
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    );
    let mut stderr = scat.0.stderr.take().unwrap();
    read_until(&mut stderr, b"to quit.\n");
    drop(master);
    let mut remaining = Vec::new();
    stderr.read_to_end(&mut remaining).unwrap();
    assert!(!wait_exit(&mut scat).success());
    assert!(String::from_utf8_lossy(&remaining).contains("device disconnected"));
}

#[test]
fn device_output_reaches_stdout() {
    output_case(
        &["--timeout", "2s"],
        "hello €\r\n".as_bytes(),
        "hello €\r\n".as_bytes(),
    );
}

#[cfg(feature = "defmt")]
#[test]
fn defmt_output_reaches_stdout() {
    output_case(
        &[
            "--timeout",
            "2s",
            "--decode",
            "defmt",
            "--elf",
            "tests/fixtures/defmt/app.elf",
        ],
        b"\x00\x01\xdc\x05\x022okg\x00",
        b"1.500 INFO  boot ok\n",
    );
}

#[test]
fn device_output_reaches_log() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("scat-log-test.log");
    let _ = std::fs::remove_file(&path);
    output_case(
        &["--timeout", "2s", "--log", path.to_str().unwrap()],
        b"a\x1b[31mb\r\n",
        b"a\x1b[31mb\r\n",
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"ab\r\n");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn maps_incoming_line_endings() {
    output_case(
        &["--timeout", "2s", "--map", "icrnl,inlcrnl"],
        b"a\rb\nc",
        b"a\r\nb\r\nc",
    );
}

#[test]
fn piped_stdin_reaches_device_unchanged() {
    let _serial = serial();
    let (mut master, slave) = pty();
    let mut scat = spawn(
        &ttyname(&slave).unwrap(),
        &["--send-eol", "crlf"],
        Stdio::piped(),
        Stdio::piped(),
        Stdio::piped(),
    );
    read_until(scat.0.stderr.take().unwrap(), b"to quit.\n");
    let sent = b"a\r\nb\n\x03\x14q\xffend";
    let mut stdin = scat.0.stdin.take().unwrap();
    stdin.write_all(sent).unwrap();
    drop(stdin);
    assert_eq!(read_until(&master, sent), sent);
    master.write_all(b"ok\n").unwrap();
    assert_eq!(read_until(scat.0.stdout.take().unwrap(), b"ok\n"), b"ok\n");
}

#[test]
fn closed_stdout_is_a_clean_exit() {
    let _serial = serial();
    let (mut master, slave) = pty();
    let mut scat = spawn(
        &ttyname(&slave).unwrap(),
        &[],
        Stdio::null(),
        Stdio::piped(),
        Stdio::piped(),
    );
    read_until(scat.0.stderr.take().unwrap(), b"to quit.\n");
    drop(scat.0.stdout.take());
    master.write_all(b"x").unwrap();
    assert!(wait_exit(&mut scat).success());
}

#[test]
fn terminal_session() {
    let _serial = serial();
    let (mut master, slave) = pty();
    let (mut terminal, terminal_slave) = pty();
    let mut scat = spawn(
        &ttyname(&slave).unwrap(),
        &["--send-eol", "crlf", "--backspace", "bs"],
        terminal_slave.try_clone().unwrap().into(),
        terminal_slave.try_clone().unwrap().into(),
        terminal_slave.try_clone().unwrap().into(),
    );
    read_until(&terminal, b"to quit.\r\n");
    // Raw mode is switched on after the banner.
    let deadline = Instant::now() + Duration::from_secs(10);
    while tcgetattr(terminal_slave.as_fd())
        .unwrap()
        .local_flags
        .contains(LocalFlags::ICANON)
    {
        assert!(Instant::now() < deadline, "terminal did not enter raw mode");
        thread::sleep(Duration::from_millis(10));
    }
    terminal.write_all(b"hi\r\x7f\x03").unwrap();
    assert_eq!(read_until(&master, b"hi\r\n\x08\x03"), b"hi\r\n\x08\x03");
    master.write_all(b"pong\r\n").unwrap();
    let frame = b"\x1b[?2026hpong\r\n\x1b[?2026l";
    assert_eq!(read_until(&terminal, frame), frame);
    terminal.write_all(b"\x14q").unwrap();
    assert!(wait_exit(&mut scat).success());
    let flags = tcgetattr(terminal_slave.as_fd()).unwrap().local_flags;
    assert!(flags.contains(LocalFlags::ICANON | LocalFlags::ECHO));
}
