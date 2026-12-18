use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::object::{Id, Interface};
use wllib::protocols::ext_idle_notification_v1::{Event, ExtIdleNotificationV1, Requests as _};
use wllib::protocols::ext_idle_notifier_v1::{ExtIdleNotifierV1, Requests as _};
use wllib::protocols::wl_registry::WlRegistry;
use wllib::protocols::wl_seat::WlSeat;
use wllib::registry::{GlobalHandler, bind_typed};
use wllib::transport::{Connection, Ctx};
use wllib::wire::Message;

use crate::config::{Config, Entry, MAX_ENTRIES};
use crate::error::AppError;

// tracks registered object ids
#[derive(Default)]
pub struct Global {
  // the registry globals are bound through, set before the crawl
  pub registry: Option<Id<WlRegistry>>,
  // wl_seat global id
  pub seat: Option<Id<WlSeat>>,
  // ext_idle_notifier global id
  pub idle_notifier: Option<Id<ExtIdleNotifierV1>>,
}

pub struct Notification {
  pub id: Option<Id<ExtIdleNotificationV1>>,
  pub entry: Entry,
}

pub struct State {
  pub global: Global,
  pub config: Config,
  // one slot per config entry, `None` where the config has none.
  pub notifications: [Option<Notification>; MAX_ENTRIES],
}

impl State {
  #[must_use]
  pub fn init(config: Config) -> Self {
    let notifications = config
      .entries
      .map(|entry| entry.map(|entry| Notification { id: None, entry }));

    Self {
      global: Global::default(),
      config,
      notifications,
    }
  }

  /// Check that needed globals were found after crawl.
  pub fn require_globals(&self) -> Result<(), AppError> {
    let g = &self.global;
    if g.seat.is_none() || g.idle_notifier.is_none() {
      return Err(AppError::MissingGlobal);
    }

    Ok(())
  }

  /// Request idle notification objects for configured entries.
  pub fn create_notifications<const N: usize>(
    &mut self,
    conn: &mut Connection<N>,
  ) -> Result<(), AppError> {
    let (_, mut cx) = conn.split();
    let Some(notifier) = self.global.idle_notifier else {
      return Ok(());
    };
    let Some(seat) = self.global.seat else {
      return Ok(());
    };
    for notif in self.notifications.iter_mut().flatten() {
      notif.id = Some(notifier.get_idle_notification(&mut cx, notif.entry.timeout_ms, seat)?);
    }
    Ok(())
  }

  /// Destroy active idle notification objects.
  pub fn destroy_notifications<const N: usize>(
    &mut self,
    conn: &mut Connection<N>,
  ) -> Result<(), AppError> {
    let (_, mut cx) = conn.split();
    for notif in self.notifications.iter_mut().flatten() {
      if let Some(notif_id) = notif.id.take() {
        notif_id.destroy(&mut cx)?;
      }
    }
    Ok(())
  }
}

impl GlobalHandler for State {
  // bind globals matching interfaces we want. we bind to the minimum of the client's wanted
  // version and the server's advertised version
  fn on_global(
    &mut self,
    cx: &mut Ctx<'_>,
    name: u32,
    interface: &str,
    version: u32,
  ) -> Result<(), WireError> {
    let Some(registry) = self.global.registry else {
      return Ok(());
    };
    match interface {
      "wl_seat" => {
        if self.global.seat.is_some() {
          return Ok(());
        }
        self.global.seat = Some(bind_typed(cx, registry, name, version, WlSeat::VERSION)?.0);
      }
      "ext_idle_notifier_v1" => {
        self.global.idle_notifier =
          Some(bind_typed(cx, registry, name, version, ExtIdleNotifierV1::VERSION)?.0);
      }
      _ => {}
    }
    Ok(())
  }
}

impl EventHandler for State {
  fn handle_event(&mut self, cx: &mut Ctx<'_>, msg: Message<'_>) -> Result<(), WireError> {
    for notif in self.notifications.iter().flatten() {
      if notif.id.map(Id::raw) != Some(msg.header.object_id) {
        continue;
      }
      let Some(event) = Event::parse(&msg, cx)? else {
        return Ok(());
      };
      match event {
        Event::Idled => {
          if let Some(argv) = notif.entry.idle_argv
            && let Err(e) = self.config.spawn(argv)
          {
            e.write_diagnostic();
          }
          return Ok(());
        }
        Event::Resumed => {
          if let Some(argv) = notif.entry.resume_argv
            && let Err(e) = self.config.spawn(argv)
          {
            e.write_diagnostic();
          }
          return Ok(());
        }
      }
    }
    Ok(())
  }
}
