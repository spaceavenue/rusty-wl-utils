use shared::write_wire_diagnostic;
use shared::io;
use wllib::error::WireError;

// Application-level errors.
#[derive(Clone, Copy)]
pub enum AppError {
  // A failure from the wayland transport/protocol layer.
  Wire(WireError),
  // The image command produced fewer bytes than the expected (width * height * 4).
  ImageDecodeError,
  // wl_compositor, wl_shm or zwlr_layer_shell_v1 was not advertised.
  MissingGlobal,
  // Monitor width/height are invalid.
  InvalidOutputDimension,
  // The command once expanded doesn't fit the buffer.
  CommandTooLong,
}

impl AppError {
  pub fn write_diagnostic(self) {
    match self {
      AppError::MissingGlobal => {
        io::write_stderr("[rustbg] compositor lacks wl_compositor, wl_shm or wlr-layer-shell\n");
      }
      AppError::Wire(e) => write_wire_diagnostic("[rustbg]", e),
      AppError::ImageDecodeError => io::write_stderr(
        "[rustbg] image decode error: the image command produced fewer bytes than expected\n",
      ),
      AppError::CommandTooLong => {
        io::write_stderr("[rustbg] command is too long (max 1023 bytes once expanded)\n")
      }
      AppError::InvalidOutputDimension => {
        io::write_stderr(
          "[rustbg] invalid monitor dimensions: width and/or height are zero, or size is too big\n",
        );
      }
    }
  }
}

impl From<WireError> for AppError {
  fn from(e: WireError) -> Self {
    AppError::Wire(e)
  }
}
