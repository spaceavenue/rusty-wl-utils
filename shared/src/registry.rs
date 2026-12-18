//! Registry events that arrive after the initial crawl (hotplug and unplug).

use wllib::error::WireError;
use wllib::object::Id;
use wllib::protocols::wl_registry::{Event, WlRegistry};
use wllib::registry::GlobalHandler;
use wllib::transport::Ctx;
use wllib::wire::Message;

pub enum RegistryEvent {
  /// A new global was announced and has been passed to [`GlobalHandler::on_global`].
  Added,
  /// The global with this name is gone.
  Removed(u32),
}

/// Handle `msg` if it is addressed to `registry`, returns `None` otherwise.
pub fn handle_registry_event<H: GlobalHandler>(
  handler: &mut H,
  registry: Option<Id<WlRegistry>>,
  cx: &mut Ctx<'_>,
  msg: &Message<'_>,
) -> Result<Option<RegistryEvent>, WireError> {
  if registry.map(Id::raw) != Some(msg.header.object_id) {
    return Ok(None);
  }
  match Event::parse(msg, cx)? {
    Some(Event::Global {
      name,
      interface,
      version,
    }) => {
      handler.on_global(cx, name, interface, version)?;
      Ok(Some(RegistryEvent::Added))
    }
    Some(Event::GlobalRemove { name }) => Ok(Some(RegistryEvent::Removed(name))),
    None => Ok(None),
  }
}
