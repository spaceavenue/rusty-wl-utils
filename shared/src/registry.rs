//! Registry events that arrive after the initial crawl (hotplug and unplug).

use wllib::error::WireError;
use wllib::protocols::wl_registry::{self, REGISTRY_ID};
use wllib::registry::GlobalHandler;
use wllib::transport::Ctx;
use wllib::wire::Message;

pub enum RegistryEvent {
  /// A new global was announced and has been passed to [`GlobalHandler::on_global`].
  Added,
  /// The global with this name is gone.
  Removed(u32),
}

/// Handle `msg` if it is addressed to `wl_registry`, returns `None` otherwise.
pub fn handle_registry_event<H: GlobalHandler>(
  handler: &mut H,
  cx: &mut Ctx<'_>,
  msg: &Message<'_>,
) -> Result<Option<RegistryEvent>, WireError> {
  if msg.header.object_id != REGISTRY_ID {
    return Ok(None);
  }
  let mut r = msg.args();
  match msg.header.opcode {
    wl_registry::event::GLOBAL => {
      let name = r.u32()?;
      let interface = r.str()?;
      let version = r.u32()?;
      handler.on_global(cx, name, interface, version)?;
      Ok(Some(RegistryEvent::Added))
    }
    wl_registry::event::GLOBAL_REMOVE => Ok(Some(RegistryEvent::Removed(r.u32()?))),
    _ => Ok(None),
  }
}
