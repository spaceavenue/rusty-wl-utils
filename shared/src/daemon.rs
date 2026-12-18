use wllib::dispatch::{EventHandler, dispatch_once};
use wllib::error::WireError;
use wllib::object::Id;
use wllib::protocols::wl_display::Requests as _;
use wllib::protocols::wl_registry::WlRegistry;
use wllib::registry::{GlobalHandler, crawl};
use wllib::transport::Connection;

use crate::connect_wayland;

/// State driven by [`daemon_runner`].
pub trait Daemon<E>: GlobalHandler + EventHandler {
  /// A fatal error recorded by an event handler.
  ///
  /// Since `EventHandler` can only return `WireError`, `AppError`s are stored in the state and
  /// collected here to stop the daemon.
  fn take_fatal(&mut self) -> Option<E>;

  /// Store the registry's id. Called before any event arrives.
  fn set_registry(&mut self, registry: Id<WlRegistry>);
}

/// Run a [`Daemon`].
// is your daemon running? better go catch it
pub fn daemon_runner<const N: usize, S, F, E>(mut state: S, setup: F) -> Result<(), E>
where
  S: Daemon<E>,
  F: FnOnce(&mut Connection<N>, &mut S) -> Result<(), E>,
  E: From<WireError>,
{
  let mut conn = connect_wayland::<N>()?;
  let registry = {
    let mut cx = conn.split().1;
    cx.display().get_registry(&mut cx)?
  };
  state.set_registry(registry);
  crawl(&mut conn, registry, &mut state)?;
  setup(&mut conn, &mut state)?;

  loop {
    let result = dispatch_once(&mut conn, &mut state);
    if let Some(e) = state.take_fatal() {
      return Err(e);
    }
    match result {
      Ok(()) => {}
      Err(WireError::ConnectionClosed) => break,
      Err(e) => return Err(e.into()),
    }
  }
  Ok(())
}
