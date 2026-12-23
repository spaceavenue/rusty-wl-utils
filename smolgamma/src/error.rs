use shared::io::write_stderr;
use shared::write_wire_diagnostic;
use wllib::error::WireError;

#[derive(Clone, Copy)]
pub enum AppError {
  Wire(WireError),
  // The compositor sent zwlr_gamma_control_v1::failed for one of our outputs.
  GammaControlFailed,
  // zwlr_gamma_control_manager_v1 was not advertised.
  MissingGlobal,
}

impl AppError {
  pub fn write_diagnostic(self) {
    match self {
      AppError::MissingGlobal => {
        write_stderr("[smolgamma] compositor does not support wlr-gamma-control\n");
      }
      AppError::Wire(e) => write_wire_diagnostic("[smolgamma]", e),
      AppError::GammaControlFailed => {
        write_stderr("[smolgamma] gamma control failed (is another gamma client already running?)\n");
      }
    }
  }
}

impl From<WireError> for AppError {
  fn from(e: WireError) -> Self {
    Self::Wire(e)
  }
}
