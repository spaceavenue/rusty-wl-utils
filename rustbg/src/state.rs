use rustix::fd::AsFd;
use shared::Daemon;
use shared::fmt_lite::StringOnStack;
use shared::io::write_stderr;
use shared::registry::{RegistryEvent, handle_registry_event};
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::protocols::{
  wl_compositor, wl_output, wl_shm, wl_shm_pool, wl_surface, zwlr_layer_shell_v1,
  zwlr_layer_surface_v1,
};
use wllib::registry::{GlobalHandler, bind, clamp_version};
use wllib::transport::{Connection, Ctx};
use wllib::wire::{Message, Writer};

use crate::error::AppError;
use crate::image;

const MAX_OUTPUTS: usize = 8;
const WL_BUFFER_DESTROY: u16 = 0;

// tracks registered object ids
#[derive(Default)]
pub struct Global {
  // wl_compositor global id
  pub compositor_id: u32,
  // wl_shm global id
  pub shm_id: u32,
  // zwlr_layer_shell_v1 global id
  pub layer_shell_id: u32,
}

// abstration around wl_output
#[derive(Default)]
pub struct Output {
  pub global_name: u32,
  pub output_id: u32,
  pub output_version: u32,
  pub wl_surface_id: u32,
  pub layer_surface_id: u32,
  pub buffer_id: u32,
  pub size: (u32, u32),
}

// config
pub struct Config {
  pub image_path: StringOnStack<256>,
  pub command: StringOnStack<512>,
  pub namespace: StringOnStack<256>,
  pub fill: bool,
}

// default config
impl Default for Config {
  fn default() -> Self {
    Self {
      image_path: StringOnStack::new(),
      command: StringOnStack::new(),
      namespace: *StringOnStack::new().push("wallpaper"),
      fill: false,
    }
  }
}

pub struct State {
  pub global: Global,
  pub outputs: [Output; MAX_OUTPUTS],
  pub config: Config,
  pub fatal: Option<AppError>,
}

impl State {
  #[must_use]
  pub fn init(config: Config) -> Self {
    Self {
      global: Global::default(),
      outputs: core::array::from_fn(|_| Output::default()),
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
    if g.compositor_id == 0 || g.shm_id == 0 || g.layer_shell_id == 0 {
      return Err(AppError::MissingGlobal);
    }
    self.create_missing_surfaces(&mut conn.split().1)?;
    Ok(())
  }

  // gives each bound output a layer surface if it doesnt have one.
  fn create_missing_surfaces(&mut self, cx: &mut Ctx<'_>) -> Result<(), WireError> {
    if self.global.compositor_id == 0 || self.global.layer_shell_id == 0 {
      return Ok(());
    }
    for out in &mut self.outputs {
      if out.output_id == 0 || out.wl_surface_id != 0 {
        continue;
      }
      let surf_id = cx.alloc()?;
      let layer_surf_id = cx.alloc()?;

      let mut surf_msg = Writer::<12>::new(
        self.global.compositor_id,
        wl_compositor::request::CREATE_SURFACE,
      );
      cx.send(surf_msg.u32(surf_id).finish()?, &[])?;

      let mut ls_msg = Writer::<284>::new(
        self.global.layer_shell_id,
        zwlr_layer_shell_v1::request::GET_LAYER_SURFACE,
      );
      ls_msg
        .u32(layer_surf_id)
        .u32(surf_id)
        .u32(out.output_id)
        .u32(zwlr_layer_shell_v1::layer::BACKGROUND)
        .str(self.config.namespace.as_str());
      cx.send(ls_msg.finish()?, &[])?;

      let mut anchor_msg =
        Writer::<12>::new(layer_surf_id, zwlr_layer_surface_v1::request::SET_ANCHOR);
      cx.send(
        anchor_msg
          .u32(zwlr_layer_surface_v1::anchor::ALL)
          .finish()?,
        &[],
      )?;

      let mut ex_msg = Writer::<12>::new(
        layer_surf_id,
        zwlr_layer_surface_v1::request::SET_EXCLUSIVE_ZONE,
      );
      cx.send(ex_msg.i32(-1).finish()?, &[])?;

      let mut attach_msg = Writer::<20>::new(surf_id, wl_surface::request::ATTACH);
      cx.send(attach_msg.u32(0).i32(0).i32(0).finish()?, &[])?;

      let mut commit_msg = Writer::<8>::new(surf_id, wl_surface::request::COMMIT);
      cx.send(commit_msg.finish()?, &[])?;

      out.wl_surface_id = surf_id;
      out.layer_surface_id = layer_surf_id;
    }
    Ok(())
  }

  // destroys everything drawn on an output, keeping the output itself bound
  fn destroy_surface(cx: &Ctx<'_>, out: &mut Output) -> Result<(), WireError> {
    // the layer surface has to go before its wl_surface
    for (id, opcode) in [
      (
        out.layer_surface_id,
        zwlr_layer_surface_v1::request::DESTROY,
      ),
      (out.wl_surface_id, wl_surface::request::DESTROY),
      (out.buffer_id, WL_BUFFER_DESTROY),
    ] {
      if id != 0 {
        cx.send(Writer::<8>::new(id, opcode).finish()?, &[])?;
      }
    }
    out.layer_surface_id = 0;
    out.wl_surface_id = 0;
    out.buffer_id = 0;
    out.size = (0, 0);
    Ok(())
  }

  // the output was unplugged, free its slot
  fn remove_output(&mut self, cx: &Ctx<'_>, name: u32) -> Result<(), WireError> {
    let Some(out) = self
      .outputs
      .iter_mut()
      .find(|out| out.output_id != 0 && out.global_name == name)
    else {
      return Ok(());
    };
    Self::destroy_surface(cx, out)?;
    if out.output_version >= 3 {
      let mut release = Writer::<8>::new(out.output_id, wl_output::request::RELEASE);
      cx.send(release.finish()?, &[])?;
    }
    *out = Output::default();
    Ok(())
  }

  // zwlr_layer_surface_v1::configure(serial, width, height): the compositor telling us the
  // size to render at. we ack it, render the wallpaper at that size, and attach/commit it.
  fn handle_layer_surface(
    cx: &mut Ctx<'_>,
    out: &mut Output,
    config: &Config,
    shm_id: u32,
    msg: Message<'_>,
  ) -> Result<(), AppError> {
    let mut r = msg.args();
    let serial = r.u32()?;
    let width = r.u32()?;
    let height = r.u32()?;

    // acknowledge the layer surface configuration
    let layer_surface_id = out.layer_surface_id;
    let mut w_ack = Writer::<12>::new(
      layer_surface_id,
      zwlr_layer_surface_v1::request::ACK_CONFIGURE,
    );
    cx.send(w_ack.u32(serial).finish()?, &[])?;

    if width == 0 || height == 0 {
      return Err(AppError::InvalidOutputDimension);
    }

    // the attached buffer already has this size, committing applies the ack
    if out.size == (width, height) {
      let mut w_commit = Writer::<8>::new(out.wl_surface_id, wl_surface::request::COMMIT);
      cx.send(w_commit.finish()?, &[])?;
      return Ok(());
    }

    // get the fd containing the scaled image data
    let fd = image::get_image_fd(width, height, config)?;

    let pool_id = cx.alloc()?;
    let buffer_id = cx.alloc()?;
    let stride = (width * 4) as i32;

    // create a shared memory pool
    let mut w_pool = Writer::<16>::new(shm_id, wl_shm::request::CREATE_POOL);
    w_pool.u32(pool_id).i32((width * height * 4) as i32);
    cx.send(w_pool.finish()?, &[fd.as_fd()])?;

    // create a wl_buffer from the pool
    let mut w_buf = Writer::<32>::new(pool_id, wl_shm_pool::request::CREATE_BUFFER);
    w_buf
      .u32(buffer_id)
      .i32(0) // offset
      .i32(width as i32)
      .i32(height as i32)
      .i32(stride)
      .u32(wl_shm::format::ARGB8888);
    cx.send(w_buf.finish()?, &[])?;

    // destroy the pool object, buffer remains valid tho
    let mut w_destroy = Writer::<8>::new(pool_id, wl_shm_pool::request::DESTROY);
    cx.send(w_destroy.finish()?, &[])?;

    let old_buffer_id = core::mem::replace(&mut out.buffer_id, buffer_id);
    if old_buffer_id != 0 {
      let mut w_old = Writer::<8>::new(old_buffer_id, WL_BUFFER_DESTROY);
      cx.send(w_old.finish()?, &[])?;
    }
    let wl_surface_id = out.wl_surface_id;

    let mut w_attach = Writer::<20>::new(wl_surface_id, wl_surface::request::ATTACH);
    w_attach.u32(buffer_id).i32(0).i32(0);
    cx.send(w_attach.finish()?, &[])?;

    // mark the entire surface as damaged
    let mut w_dmg = Writer::<24>::new(wl_surface_id, wl_surface::request::DAMAGE_BUFFER);
    w_dmg.i32(0).i32(0).i32(width as i32).i32(height as i32);
    cx.send(w_dmg.finish()?, &[])?;

    // commit the state changes to the surface
    let mut w_commit = Writer::<8>::new(wl_surface_id, wl_surface::request::COMMIT);
    cx.send(w_commit.finish()?, &[])?;

    out.size = (width, height);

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
    match interface {
      "wl_compositor" => {
        let id = cx.alloc()?;
        bind(cx, name, interface, clamp_version(7, version), id)?;
        self.global.compositor_id = id;
      }
      "wl_shm" => {
        let id = cx.alloc()?;
        bind(cx, name, interface, clamp_version(2, version), id)?;
        self.global.shm_id = id;
      }
      "zwlr_layer_shell_v1" => {
        let id = cx.alloc()?;
        bind(cx, name, interface, clamp_version(5, version), id)?;
        self.global.layer_shell_id = id;
      }
      "wl_output" => {
        let Some(out) = self.outputs.iter_mut().find(|out| out.output_id == 0) else {
          write_stderr("Maximum outputs limit reached\n");
          return Ok(());
        };
        let id = cx.alloc()?;
        let version = clamp_version(4, version);
        bind(cx, name, interface, version, id)?;
        *out = Output {
          global_name: name,
          output_id: id,
          output_version: version,
          ..Default::default()
        };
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
}

impl EventHandler for State {
  fn handle_event(&mut self, cx: &mut Ctx<'_>, msg: Message<'_>) -> Result<(), WireError> {
    // don't start more work once we're on the way out
    if self.fatal.is_some() {
      return Ok(());
    }
    if let Some(event) = handle_registry_event(self, cx, &msg)? {
      return match event {
        RegistryEvent::Added => self.create_missing_surfaces(cx),
        RegistryEvent::Removed(name) => self.remove_output(cx, name),
      };
    }
    let Some(out) = self
      .outputs
      .iter_mut()
      .find(|out| out.layer_surface_id != 0 && out.layer_surface_id == msg.header.object_id)
    else {
      return Ok(());
    };
    match msg.header.opcode {
      zwlr_layer_surface_v1::event::CONFIGURE => {
        if let Err(e) = State::handle_layer_surface(cx, out, &self.config, self.global.shm_id, msg)
        {
          self.fatal = Some(e);
        }
      }
      zwlr_layer_surface_v1::event::CLOSED => Self::destroy_surface(cx, out)?,
      _ => {}
    }
    Ok(())
  }
}
