use shared::error::{write_sys_diagnostic, write_wire_diagnostic};
use shared::io::write_stderr;
use wllib::error::{SysError, WireError};

pub enum AppError {
  // A failure from the wayland transport/protocol layer.
  Wire(WireError),
  // A syscall outside the wayland socket failed (memfd_create, mmap, pipe2, fork, ...).
  Sys(SysError),
  // wl_seat or ext-idle-notify was not advertised.
  MissingGlobal,
  // A `timeout <s> ...` config line parsed a value of 0 seconds.
  InvalidTimeout,
  // A timeout in seconds does not fit in the protocol's milliseconds.
  TimeoutTooLarge,
  // The config file does not fit in `CONFIG_BUF_SIZE`.
  ConfigTooLarge,
  // The config file has more than `MAX_ENTRIES` entries.
  TooManyEntries,
}

impl AppError {
  pub fn write_diagnostic(&self) {
    match self {
      AppError::Wire(e) => write_wire_diagnostic("[rustidle]", e),
      AppError::Sys(e) => write_sys_diagnostic("[rustidle]", e),
      AppError::MissingGlobal => {
        write_stderr("[rustidle] compositor lacks wl_seat or ext-idle-notify\n");
      }
      AppError::InvalidTimeout => write_stderr("Timeout must be at least 1s\n"),
      AppError::TimeoutTooLarge => write_stderr("Timeout must be at most 4294967s\n"),
      AppError::ConfigTooLarge => {
        write_stderr("[rustidle] config file too large (max 4095 bytes)\n");
      }
      AppError::TooManyEntries => write_stderr("[rustidle] too many config entries (max 16)\n"),
    }
  }
}

impl From<WireError> for AppError {
  fn from(e: WireError) -> Self {
    AppError::Wire(e)
  }
}

impl From<wllib::wire::MessageError> for AppError {
  fn from(e: wllib::wire::MessageError) -> Self {
    AppError::Wire(WireError::Parse(e))
  }
}

impl From<SysError> for AppError {
  fn from(e: SysError) -> Self {
    AppError::Sys(e)
  }
}
