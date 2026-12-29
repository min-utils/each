use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::io::{AsRawFd, RawFd};

use colored::Colorize;

use super::signal::is_interrupted;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Confirm {
    Yes,
    No,
    Abort,
}

fn parse_confirm_byte(b: u8) -> Confirm {
    match b {
        0x03 => Confirm::Abort,
        b'\n' | b'\r' | b'y' | b'Y' => Confirm::Yes,
        _ => Confirm::No,
    }
}

/// Puts a terminal file descriptor into raw mode and restores the original
/// attributes on drop, including during panics or early returns.
struct TtyRawGuard {
    fd: RawFd,
    original: libc::termios,
}

impl TtyRawGuard {
    fn new(fd: RawFd) -> io::Result<Self> {
        let mut original: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut raw = original;
        unsafe { libc::cfmakeraw(&mut raw) };
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, original })
    }
}

impl Drop for TtyRawGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
        }
    }
}

pub(crate) fn confirm(cmd: &str) -> Confirm {
    eprint!(
        "\n{}\n{} [{}/{}] ",
        format!("$ {cmd}").yellow(),
        "Accept?".bold(),
        "Y".green(),
        "n".red()
    );
    let _ = io::stderr().flush();

    let Ok(tty) = OpenOptions::new().read(true).write(true).open("/dev/tty") else {
        eprintln!("{}", "each: cannot open /dev/tty; skipping command".red());
        return Confirm::No;
    };
    let fd = tty.as_raw_fd();

    let guard = match TtyRawGuard::new(fd) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{}", format!("each: cannot configure terminal: {e}").red());
            return Confirm::No;
        }
    };

    let mut buf = [0u8; 1];
    let ok = loop {
        if is_interrupted() {
            break false;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 50) };
        if ready == 0 {
            continue;
        }
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break false;
        }
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, 1) };
        if n == 1 {
            break true;
        }
        if n == 0 {
            break false;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            break false;
        }
    };

    drop(guard);
    drop(tty);
    eprintln!();

    if is_interrupted() {
        return Confirm::Abort;
    }
    if !ok {
        return Confirm::No;
    }
    parse_confirm_byte(buf[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ux_5_parse_confirm_byte() {
        assert_eq!(parse_confirm_byte(b'y'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'Y'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'\n'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'\r'), Confirm::Yes);
        assert_eq!(parse_confirm_byte(b'n'), Confirm::No);
        assert_eq!(parse_confirm_byte(b'N'), Confirm::No);
        assert_eq!(parse_confirm_byte(b'x'), Confirm::No);
        assert_eq!(parse_confirm_byte(b' '), Confirm::No);
        assert_eq!(parse_confirm_byte(0x03), Confirm::Abort);
    }
}
