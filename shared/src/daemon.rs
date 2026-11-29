use wllib::dispatch::{EventHandler, dispatch_once};
use wllib::error::WireError;
use wllib::registry::{GlobalHandler, crawl};
use wllib::transport::Connection;

use crate::connect_wayland;

/// State driven by [`daemon_runner`].
pub trait Daemon<E>: GlobalHandler + EventHandler {
  /// A fatal error recorded by an event handler. `EventHandler` can only return `WireError` so
  /// application errors are stored in the state and collected here, ends the daemon.
  fn take_fatal(&mut self) -> Option<E>;
}

/// Run a [`Daemon`].
pub fn daemon_runner<S, F, E>(mut state: S, setup: F) -> Result<(), E>
where
  S: Daemon<E>,
  F: FnOnce(&mut Connection, &mut S) -> Result<(), E>,
  E: From<WireError>,
{
  let mut conn = connect_wayland()?;
  crawl(&mut conn, &mut state)?;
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
