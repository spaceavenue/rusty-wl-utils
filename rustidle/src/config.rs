// config file parser for the daemon
//
// file format:
//
//   timeout <s> <command...>   -> run <command> after <s> seconds of idle
//   resume  <s> <command...>   -> run <command> when input resumes, for the entry whose
//                                 timeout matches <s>
//
// lines starting with `#` (after optional leading whitespace) are comments and blank lines are
// ignored. <command> is passed verbatim to `sh -c`.
//
// a `timeout` and a `resume` line sharing the same `<s>` value are folded into a single entry,
// since that's exactly how `ext_idle_notifier_v1` models it too: one `ext_idle_notification_v1`
// object per timeout, sending both `idled` and `resumed` events on that same object.
// this is not the same for multiple `timeout` lines sharing the same `<s>`, which get their own
// entries.
//
// command tokens are stored as *offsets* into the raw file buffer, not raw pointers.

use core::ffi::CStr;

use rustix::fs::{Mode, OFlags, open};
use rustix::io::read;
use shared::signal::{SIGCHLD, sigdfl};
use shared::syscall::{Fork, exec_sh, fork};
use shared::{exit, write_wire_diagnostic};
use wllib::error::SysResultExt;

use crate::error::AppError;

pub const MAX_ENTRIES: usize = 16;
pub const CONFIG_BUF_SIZE: usize = 4096;

#[derive(Clone, Copy, Default)]
pub struct Entry {
  pub timeout_ms: u32,
  pub idle_cmd: Option<usize>,
  pub resume_cmd: Option<usize>,
}

impl Entry {
  fn new(timeout_ms: u32) -> Self {
    Self {
      timeout_ms,
      ..Default::default()
    }
  }
}

pub struct Config {
  // Reserves its last byte as a guaranteed-zero sentinel (see `read_file`), so the final token
  // in the file is always NUL-terminated even without a trailing newline.
  raw: [u8; CONFIG_BUF_SIZE],
  pub entries: [Option<Entry>; MAX_ENTRIES],
}

impl Config {
  // read and parse config file at `path`
  pub fn load(path: &str) -> Result<Self, AppError> {
    let mut raw = [0u8; CONFIG_BUF_SIZE];
    let len = read_file(path, &mut raw)?;

    let mut config = Config {
      raw,
      entries: [None; MAX_ENTRIES],
    };
    config.parse(len)?;
    Ok(config)
  }

  // fork and exec the command described by `offsets`. `SIGCHLD` is set to `SIG_IGN` at startup, so
  // the kernel reaps the child automatically.
  pub fn spawn(&self, offset: usize) -> Result<(), AppError> {
    let fork_res = fork().syserr("fork")?;
    match fork_res {
      Fork::Child => {
        // an ignored SIGCHLD survives exec and would break commands that wait on children
        sigdfl(SIGCHLD).syserr("sigaction").map_err(|e| {
          write_wire_diagnostic("[rustidle]", e);
          exit::exit(1);
        });

        let _ = exec_sh(CStr::from_bytes_until_nul(&self.raw[offset..]).unwrap_or(c""));
        // only reached if execve fails
        exit::exit(1);
      }
      Fork::Parent(_) => {}
    }
    Ok(())
  }

  fn parse(&mut self, len: usize) -> Result<(), AppError> {
    let mut pos = 0;
    while pos < len {
      let line_start = pos;
      let rel_end = self.raw[line_start..len]
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(len - line_start);
      let line_end = line_start + rel_end;
      pos = (line_end + 1).min(len);
      // null terminate
      if line_end < len {
        self.raw[line_end] = 0
      }
      let Some((is_timeout, timeout_s, rel_cmd)) = parse_line(&self.raw[line_start..line_end])
      else {
        continue;
      };
      if timeout_s == 0 {
        AppError::InvalidTimeout.write_diagnostic();
        continue;
      }
      let Some(timeout_ms) = timeout_s.checked_mul(1000) else {
        AppError::TimeoutTooLarge.write_diagnostic();
        continue;
      };
      let Some(entry) = self.create(timeout_ms, is_timeout) else {
        return Err(AppError::TooManyEntries);
      };
      let cmd_offset = line_start + rel_cmd;
      if is_timeout {
        entry.idle_cmd = Some(cmd_offset);
      } else {
        entry.resume_cmd = Some(cmd_offset);
      }
    }
    Ok(())
  }

  fn create(&mut self, timeout_ms: u32, is_timeout: bool) -> Option<&mut Entry> {
    // find matching entries for the given timeout, but only if it's a resume entry. prevents
    // rolling multiple timeout entries with the same timeout into one.
    if !is_timeout
      && let Some(idx) = self
        .entries
        .iter()
        .position(|e| e.is_some_and(|e| e.timeout_ms == timeout_ms))
    {
      return self.entries[idx].as_mut();
    }

    let slot = self.entries.iter_mut().find(|e| e.is_none())?;
    Some(slot.insert(Entry::new(timeout_ms)))
  }
}

fn next_token(line: &[u8], start: usize) -> Option<(&[u8], usize)> {
  let tok_start = start
    + line[start..]
      .iter()
      .position(|b| !b.is_ascii_whitespace())?;
  let tok_len = line[tok_start..]
    .iter()
    .position(u8::is_ascii_whitespace)
    .unwrap_or(line.len() - tok_start);
  Some((&line[tok_start..tok_start + tok_len], tok_start + tok_len))
}

fn parse_line(line: &[u8]) -> Option<(bool, u32, usize)> {
  let (kw, next) = next_token(line, 0)?;
  let is_timeout = match kw {
    b"timeout" => true,
    b"resume" => false,
    _ => return None,
  };
  let (secs, next) = next_token(line, next)?;
  let timeout_s = core::str::from_utf8(secs).ok()?.parse::<u32>().ok()?;
  let cmd_start = next + line[next..].iter().position(|b| !b.is_ascii_whitespace())?;
  Some((is_timeout, timeout_s, cmd_start))
}

fn read_file(path: &str, buf: &mut [u8]) -> Result<usize, AppError> {
  let fd = open(path, OFlags::RDONLY, Mode::empty()).syserr("open")?;
  let mut offset = 0usize;
  // Reserve the last byte of `buf` as a guaranteed-zero sentinel, so the final token in the
  // file is NUL-terminated even if the file has no trailing newline.
  let read_cap = buf.len() - 1;
  while offset < read_cap {
    let remaining = read(&fd, &mut buf[offset..read_cap]).syserr("read")?;
    if remaining == 0 {
      break;
    }
    offset += remaining;
  }
  // a full buffer is only fine if the file ends right there
  if offset == read_cap && read(&fd, &mut [0u8; 1]).syserr("read")? != 0 {
    return Err(AppError::ConfigTooLarge);
  }
  Ok(offset)
}
