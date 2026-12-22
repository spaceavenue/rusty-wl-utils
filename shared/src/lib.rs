//! Shared utilities for rusty-wl-utils.

#![no_std]

pub mod cli;
pub mod daemon;
pub mod entry;
pub mod env;
pub mod fmt_lite;
pub mod io;
pub mod registry;
pub mod syscall;

pub use daemon::{Daemon, daemon_runner};
pub use env::connect_wayland;
pub use syscall::{exit, fork, signal};

/// Write a wire error to stderr tagged with `prefix`.
pub fn write_wire_diagnostic(prefix: &str, err: wllib::error::WireError) {
  use core::fmt::Write;
  let mut s = crate::fmt_lite::String::<256>::new();
  let _ = s.write_fmt(format_args!("{}: {}\n", prefix, err));
  crate::io::write_stderr(s);
}
