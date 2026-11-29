use shared::error::{write_sys_diagnostic, write_wire_diagnostic};
use shared::io;
use wllib::error::{SysError, WireError};
use wllib::wire::MessageError;

// Application-level errors.
//
// Wraps [`wllib::WireError`] for anything related to the wayland connection/protocol. Each
// variant carries enough context to render a real diagnostic via `write_diagnostic`.
pub enum AppError {
  // A failure from the wayland transport/protocol layer.
  Wire(WireError),
  // A syscall outside the wayland socket failed.
  Sys(SysError),
  // The image command produced fewer bytes than the expected (width * height * 4).
  ImageDecodeError,
  // wl_compositor, wl_shm or zwlr_layer_shell_v1 was not advertised.
  MissingGlobal,
  // Monitor width/height are invalid.
  InvalidOutputDimension,
}

impl AppError {
  pub fn write_diagnostic(&self) {
    match self {
      AppError::MissingGlobal => {
        io::write_stderr("[rustbg] compositor lacks wl_compositor, wl_shm or wlr-layer-shell\n");
      }
      AppError::Wire(e) => write_wire_diagnostic("[rustbg]", e),
      AppError::Sys(e) => write_sys_diagnostic("[rustbg]", e),
      AppError::ImageDecodeError => io::write_stderr(
        "[rustbg] image decode error: the image command produced fewer bytes than expected\n",
      ),
      AppError::InvalidOutputDimension => {
        io::write_stderr("[rustbg] invalid monitor dimensions: width and/or height are zero\n");
      }
    }
  }
}

impl From<WireError> for AppError {
  fn from(e: WireError) -> Self {
    AppError::Wire(e)
  }
}

impl From<MessageError> for AppError {
  fn from(e: MessageError) -> Self {
    AppError::Wire(WireError::Parse(e))
  }
}
