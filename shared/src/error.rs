//! Diagnostic logging and error rendering for applications.

use wllib::error::WireError;

use crate::append;
use crate::fmt_lite::StringOnStack;
use crate::io::write_stderr;

/// Write a wire error to stderr tagged with `prefix`.
pub fn write_wire_diagnostic(prefix: &str, err: WireError) {
  write_stderr(prefix);
  write_stderr(" ");
  match err {
    WireError::Sys(e) => {
      let mut s = StringOnStack::<128>::new();
      append!(
        s,
        "syscall failed: ",
        e.call,
        " (",
        e.errno.raw_os_error(),
        ")\n"
      );
      write_stderr(s);
    }
    WireError::Protocol(e) => {
      let mut s = StringOnStack::<256>::new();
      append!(
        s,
        prefix,
        " wayland protocol error \nobject:",
        e.object_id,
        ", code: ",
        e.code,
        ", message: ",
        e.message()
      );
      write_stderr(s);
    }
    _ => {
      write_stderr(prefix);
      write_stderr(" ");
      write_stderr(WireError::help(err));
    }
  }
}
