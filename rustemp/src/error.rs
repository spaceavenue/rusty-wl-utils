use shared::error::write_wire_diagnostic;
use shared::io::write_stderr;
use wllib::error::WireError;
use wllib::wire::MessageError;

pub enum AppError {
  Wire(WireError),
  // The compositor sent zwlr_gamma_control_v1::failed for one of our outputs.
  GammaControlFailed,
  // zwlr_gamma_control_manager_v1 was not advertised.
  MissingGlobal,
}

impl AppError {
  pub fn write_diagnostic(&self) {
    match self {
      AppError::MissingGlobal => {
        write_stderr("[rustemp] compositor does not support wlr-gamma-control\n");
      }
      AppError::Wire(e) => write_wire_diagnostic("[rustemp]", e),
      AppError::GammaControlFailed => {
        write_stderr("[rustemp] gamma control failed (is another gamma client already running?)\n");
      }
    }
  }
}

impl From<WireError> for AppError {
  fn from(e: WireError) -> Self {
    Self::Wire(e)
  }
}
impl From<MessageError> for AppError {
  fn from(e: MessageError) -> Self {
    Self::Wire(WireError::Parse(e))
  }
}
