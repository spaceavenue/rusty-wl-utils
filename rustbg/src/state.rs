use rustix::fd::AsFd;
use shared::Daemon;
use shared::io::write_stderr;
use shared::registry::{RegistryEvent, handle_registry_event};
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::object::{Id, Interface};
use wllib::protocols::wl_buffer::{Requests as _, WlBuffer};
use wllib::protocols::wl_compositor::{Requests as _, WlCompositor};
use wllib::protocols::wl_output::{Requests as _, WlOutput};
use wllib::protocols::wl_registry::WlRegistry;
use wllib::protocols::wl_shm::{Format, Requests as _, WlShm};
use wllib::protocols::wl_shm_pool::Requests as _;
use wllib::protocols::wl_surface::{Requests as _, WlSurface};
use wllib::protocols::zwlr_layer_shell_v1::{Layer, Requests as _, ZwlrLayerShellV1};
use wllib::protocols::zwlr_layer_surface_v1::{Anchor, Event, Requests as _, ZwlrLayerSurfaceV1};
use wllib::registry::{GlobalHandler, bind_typed};
use wllib::transport::{Connection, Ctx};
use wllib::wire::Message;

use crate::error::AppError;
use crate::image;

const MAX_OUTPUTS: usize = 8;

// tracks registered object ids
#[derive(Default)]
pub struct Global {
  // the registry globals are bound through, set before the crawl
  pub registry: Option<Id<WlRegistry>>,
  // wl_compositor global id
  pub compositor: Option<Id<WlCompositor>>,
  // wl_shm global id
  pub shm: Option<Id<WlShm>>,
  // zwlr_layer_shell_v1 global id
  pub layer_shell: Option<Id<ZwlrLayerShellV1>>,
}

// what is drawn on an output
pub struct Surface {
  pub wl_surface: Id<WlSurface>,
  pub layer_surface: Id<ZwlrLayerSurfaceV1>,
  pub buffer: Option<Id<WlBuffer>>,
  // size of the attached buffer, (0, 0) until the first configure
  pub size: (u32, u32),
}

// abstration around wl_output
pub struct Output {
  pub name: u32,
  pub id: Id<WlOutput>,
  pub version: u32,
  pub surface: Option<Surface>,
}

// config
pub struct Config {
  pub image_path: &'static str,
  pub command: &'static str,
  pub namespace: &'static str,
  pub fill: bool,
}

// default config
impl Default for Config {
  fn default() -> Self {
    Self {
      image_path: "",
      command: "",
      namespace: "wallpaper",
      fill: false,
    }
  }
}

pub struct State {
  pub global: Global,
  // `None` marks a free slot
  pub outputs: [Option<Output>; MAX_OUTPUTS],
  pub config: Config,
  pub fatal: Option<AppError>,
}

impl State {
  #[must_use]
  pub fn init(config: Config) -> Self {
    Self {
      global: Global::default(),
      outputs: core::array::from_fn(|_| None),
      config,
      fatal: None,
    }
  }

  /// Setup layer surfaces for all discovered outputs.
  pub fn setup_outputs<const N: usize>(
    &mut self,
    conn: &mut Connection<N>,
  ) -> Result<(), AppError> {
    let g = &self.global;
    if g.compositor.is_none() || g.shm.is_none() || g.layer_shell.is_none() {
      return Err(AppError::MissingGlobal);
    }
    self.create_missing_surfaces(&mut conn.split().1)?;
    Ok(())
  }

  // gives each bound output a layer surface if it doesnt have one.
  fn create_missing_surfaces(&mut self, cx: &mut Ctx<'_>) -> Result<(), WireError> {
    let (Some(compositor), Some(layer_shell)) = (self.global.compositor, self.global.layer_shell)
    else {
      return Ok(());
    };
    for out in self.outputs.iter_mut().flatten() {
      if out.surface.is_some() {
        continue;
      }

      let surface = compositor.create_surface(cx)?;
      let layer = layer_shell.get_layer_surface(
        cx,
        surface,
        Some(out.id),
        Layer::Background,
        self.config.namespace,
      )?;

      layer.set_anchor(cx, Anchor::all())?;
      layer.set_exclusive_zone(cx, -1)?;

      surface.attach(cx, None, 0, 0)?;
      surface.commit(cx)?;

      out.surface = Some(Surface {
        wl_surface: surface,
        layer_surface: layer,
        buffer: None,
        size: (0, 0),
      });
    }
    Ok(())
  }

  // destroys everything drawn on an output, keeping the output itself bound
  fn destroy_surface(cx: &mut Ctx<'_>, out: &mut Output) -> Result<(), WireError> {
    let Some(surface) = out.surface.take() else {
      return Ok(());
    };
    // the layer surface has to go before its wl_surface
    surface.layer_surface.destroy(cx)?;
    surface.wl_surface.destroy(cx)?;
    if let Some(buffer) = surface.buffer {
      buffer.destroy(cx)?;
    }
    Ok(())
  }

  // the output was unplugged, free its slot
  fn remove_output(&mut self, cx: &mut Ctx<'_>, name: u32) -> Result<(), WireError> {
    let Some(slot) = self
      .outputs
      .iter_mut()
      .find(|out| out.as_ref().is_some_and(|out| out.name == name))
    else {
      return Ok(());
    };
    if let Some(mut out) = slot.take() {
      Self::destroy_surface(cx, &mut out)?;
      if out.version >= 3 {
        out.id.release(cx)?;
      }
    }
    Ok(())
  }

  // zwlr_layer_surface_v1::configure(serial, width, height): the compositor telling us the
  // size to render at. we ack it, render the wallpaper at that size, and attach/commit it.
  fn handle_layer_surface(
    cx: &mut Ctx<'_>,
    out: &mut Output,
    msg: Message<'_>,
    shm: Option<Id<WlShm>>,
    config: &Config,
  ) -> Result<(), AppError> {
    let Some(event) = Event::parse(&msg, cx)? else {
      return Ok(());
    };
    let (serial, width, height) = match event {
      Event::Configure {
        serial,
        width,
        height,
      } => (serial, width, height),
      Event::Closed => return Self::destroy_surface(cx, out).map_err(AppError::from),
    };
    let Some(surface) = out.surface.as_mut() else {
      return Ok(());
    };
    let Some(shm) = shm else {
      return Ok(());
    };

    surface.layer_surface.ack_configure(cx, serial)?;

    if width == 0 || height == 0 {
      return Err(AppError::InvalidOutputDimension);
    }

    // the attached buffer already has this size, committing applies the ack
    if surface.size == (width, height) {
      surface.wl_surface.commit(cx)?;
      return Ok(());
    }

    let fd = image::get_image_fd(width, height, config)?;

    let pool = shm.create_pool(cx, fd.as_fd(), (width * height * 4) as i32)?;
    let stride = (width * 4) as i32;
    let buffer =
      pool.create_buffer(cx, 0, width as i32, height as i32, stride, Format::Argb8888)?;
    pool.destroy(cx)?;

    if let Some(old_buffer) = surface.buffer.replace(buffer) {
      old_buffer.destroy(cx)?;
    }

    surface.wl_surface.attach(cx, Some(buffer), 0, 0)?;
    surface
      .wl_surface
      .damage_buffer(cx, 0, 0, width as i32, height as i32)?;
    surface.wl_surface.commit(cx)?;

    surface.size = (width, height);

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
      "wl_compositor" => {
        self.global.compositor =
          Some(bind_typed(cx, registry, name, version, WlCompositor::VERSION)?.0);
      }
      "wl_shm" => {
        self.global.shm = Some(bind_typed::<WlShm>(cx, registry, name, version, WlShm::VERSION)?.0);
      }
      "zwlr_layer_shell_v1" => {
        self.global.layer_shell =
          Some(bind_typed(cx, registry, name, version, ZwlrLayerShellV1::VERSION)?.0);
      }
      "wl_output" => {
        let Some(slot) = self.outputs.iter_mut().find(|out| out.is_none()) else {
          write_stderr("Maximum outputs limit reached\n");
          return Ok(());
        };
        let (id, version) = bind_typed(cx, registry, name, version, WlOutput::VERSION)?;
        *slot = Some(Output {
          name,
          id,
          version,
          surface: None,
        });
      }
      _ => {}
    }
    Ok(())
  }
}

impl Daemon<AppError> for State {
  fn take_fatal(&mut self) -> Option<AppError> {
    self.fatal.take()
  }

  fn set_registry(&mut self, registry: Id<WlRegistry>) {
    self.global.registry = Some(registry);
  }
}

impl EventHandler for State {
  fn handle_event(&mut self, cx: &mut Ctx<'_>, msg: Message<'_>) -> Result<(), WireError> {
    // don't start more work once we're on the way out
    if self.fatal.is_some() {
      return Ok(());
    }
    if let Some(event) = handle_registry_event(self, self.global.registry, cx, &msg)? {
      return match event {
        RegistryEvent::Added => self.create_missing_surfaces(cx),
        RegistryEvent::Removed(name) => self.remove_output(cx, name),
      };
    }
    let Some(out) = self.outputs.iter_mut().flatten().find(|out| {
      out
        .surface
        .as_ref()
        .is_some_and(|s| s.layer_surface.raw() == msg.header.object_id)
    }) else {
      return Ok(());
    };
    if let Err(e) = Self::handle_layer_surface(cx, out, msg, self.global.shm, &self.config) {
      self.fatal = Some(e);
    }
    Ok(())
  }
}
