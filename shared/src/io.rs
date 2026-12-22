//! File-descriptor write helpers.

use rustix::fd::AsFd;
use rustix::io::{retry_on_intr, write};
use rustix::stdio;
use wllib::error::SysError;

/// Writes `msg` to the file descriptor. Retries on partial write and `EINTR` until all bytes have
/// been written or a real error occurs.
pub fn write_fd<Fd: AsFd>(fd: Fd, msg: impl AsRef<[u8]>) -> Result<(), SysError> {
  let mut msg = msg.as_ref();
  while !msg.is_empty() {
    let res =
      retry_on_intr(|| write(fd.as_fd(), msg)).map_err(|e| SysError::from_errno("write", e))?;
    if res == 0 {
      break;
    }
    msg = &msg[res..];
  }
  Ok(())
}

/// Writes the buffer to stderr.
pub fn write_stderr(msg: impl AsRef<[u8]>) {
  let fd = unsafe { stdio::stderr() };
  let _ = write_fd(fd, msg);
}

/// Writes the buffer to stdout.
pub fn write_stdout(msg: impl AsRef<[u8]>) {
  let fd = unsafe { stdio::stdout() };
  let _ = write_fd(fd, msg);
}
