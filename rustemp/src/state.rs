use rustix::fd::AsFd;
use shared::Daemon;
use shared::io::write_stderr;
use shared::registry::{RegistryEvent, handle_registry_event};
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::protocols::wl_display::{self, DISPLAY_ID};
use wllib::protocols::{
  wl_callback, wl_output, zwlr_gamma_control_manager_v1, zwlr_gamma_control_v1,
};
use wllib::registry::{GlobalHandler, bind, clamp_version};
use wllib::transport::{Connection, Ctx};
use wllib::wire::{Message, Writer};

use crate::error::AppError;
use crate::gamma;

const MAX_OUTPUTS: usize = 8;

// tracks registered object ids
#[derive(Default)]
pub struct Global {
  // wl_compositor global id
  pub compositor_id: u32,
  // zwlr_layer_shell_v1 global id
  pub gamma_manager_id: u32,
}

// abstration around wl_output
#[derive(Default)]
pub struct Output {
  pub global_name: u32,
  pub output_id: u32,
  pub output_version: u32,
  pub gamma_control_id: u32,
  // pending wl_display::sync callback after a `failed` event
  pub failed_check_id: u32,
}

// config
pub struct Config {
  pub temp: f64,
  // input levels: remaps [level_black, level_white] to [0, 1] before any other ramp op
  pub level_black: f64,
  pub level_white: f64,
  // power-curve exponent. 1.0 is a no-op
  pub gamma: f64,
  // per-channel gain (multiplicative) and offset (additive), applied after the color-temperature
  // factor. also doubles as a manual per-channel black/white point:
  // (gain = 1/(white-black), offset = -black*gain is the same affine transform)
  pub gain_r: f64,
  pub gain_g: f64,
  pub gain_b: f64,
  pub offset_r: f64,
  pub offset_g: f64,
  pub offset_b: f64,
  // sigmoid contrast strength, roughly -1.0..1.0. 0.0 is a no-op
  pub contrast: f64,
  // final multiplicative scale, applied after contrast. 1.0 is a no-op
  pub brightness: f64,
  // quantizes to this many discrete output levels. < 2 disables it
  pub posterize_levels: u32,
  // inverts values above the threshold, applied after posterize. 1.0 is a no-op
  pub solarize_value: f64,
  // full inversion
  pub invert: bool,
  // zeros out an entire channel's ramp, bypassing the rest of the pipeline for that channel
  pub disable_r: bool,
  pub disable_g: bool,
  pub disable_b: bool,
}

impl Default for Config {
  fn default() -> Self {
    Self {
      temp: 6500.0,
      level_black: 0.0,
      level_white: 1.0,
      gamma: 1.0,
      contrast: 0.0,
      brightness: 1.0,
      gain_r: 1.0,
      gain_g: 1.0,
      gain_b: 1.0,
      offset_r: 0.0,
      offset_g: 0.0,
      offset_b: 0.0,
      posterize_levels: 0,
      solarize_value: 1.0,
      invert: false,
      disable_r: false,
      disable_g: false,
      disable_b: false,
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
  pub fn init(config: Config) -> Self {
    Self {
      global: Global::default(),
      outputs: core::array::from_fn(|_| Output::default()),
      config,
      fatal: None,
    }
  }

  pub fn setup_outputs<const N: usize>(
    &mut self,
    conn: &mut Connection<N>,
  ) -> Result<(), AppError> {
    if self.global.gamma_manager_id == 0 {
      return Err(AppError::MissingGlobal);
    }
    self.create_missing_controls(&mut conn.split().1)?;
    Ok(())
  }

  // requests gamma control for every bound output that lacks it.
  fn create_missing_controls(&mut self, cx: &mut Ctx<'_>) -> Result<(), WireError> {
    if self.global.gamma_manager_id == 0 {
      return Ok(());
    }
    for out in &mut self.outputs {
      if out.output_id == 0 || out.gamma_control_id != 0 {
        continue;
      }
      // alloc ids for the new gamma control objects.
      let gamma_ctrl_id = cx.alloc()?;

      let mut w = Writer::<32>::new(
        self.global.gamma_manager_id,
        zwlr_gamma_control_manager_v1::request::GET_GAMMA_CONTROL,
      );
      w.u32(gamma_ctrl_id).u32(out.output_id);

      // request gamma control
      cx.send(w.finish()?, &[])?;

      // store the allocated ids back into our Output instance
      out.gamma_control_id = gamma_ctrl_id;
    }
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
    if out.gamma_control_id != 0 {
      let mut w = Writer::<8>::new(
        out.gamma_control_id,
        zwlr_gamma_control_v1::request::DESTROY,
      );
      cx.send(w.finish()?, &[])?;
    }
    if out.output_version >= 3 {
      let mut w = Writer::<8>::new(out.output_id, wl_output::request::RELEASE);
      cx.send(w.finish()?, &[])?;
    }
    *out = Output::default();
    Ok(())
  }

  // zwlr_gamma_control_v1::gamma_size(size)
  fn handle_gamma_size(
    &self,
    conn: &mut Ctx<'_>,
    out: &Output,
    config: &Config,
    msg: Message<'_>,
  ) -> Result<(), AppError> {
    let mut r = msg.args();

    let size = r.u32()? as usize;

    // get the fd containing the scaled image data
    let fd = gamma::get_gamma_table_fd(size, config)?;
    let gamma_control_id = out.gamma_control_id;

    let mut w = Writer::<32>::new(gamma_control_id, zwlr_gamma_control_v1::request::SET_GAMMA);

    // set gamma table
    conn.send(w.finish()?, &[fd.as_fd()])?;
    Ok(())
  }
}

impl GlobalHandler for State {
  // bind globals matching interfaces we want. we bind to the minimum of the client's wanted
  // version and the server's advertised version
  fn on_global(
    &mut self,
    conn: &mut Ctx<'_>,
    name: u32,
    interface: &str,
    version: u32,
  ) -> Result<(), WireError> {
    match interface {
      "wl_compositor" => {
        let id = conn.alloc()?;
        bind(conn, name, interface, clamp_version(7, version), id)?;
        self.global.compositor_id = id;
      }
      "zwlr_gamma_control_manager_v1" => {
        let id = conn.alloc()?;
        bind(conn, name, interface, clamp_version(1, version), id)?;
        self.global.gamma_manager_id = id;
      }
      "wl_output" => {
        let Some(out) = self.outputs.iter_mut().find(|out| out.output_id == 0) else {
          write_stderr("Maximum outputs limit reached\n");
          return Ok(());
        };
        let id = conn.alloc()?;
        let version = clamp_version(4, version);
        bind(conn, name, interface, version, id)?;
        *out = Output {
          global_name: name,
          output_id: id,
          output_version: version,
          ..Default::default()
        };
      }
      _ => (),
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
  fn handle_event(&mut self, conn: &mut Ctx<'_>, msg: Message<'_>) -> Result<(), WireError> {
    // don't start more work once we're on the way out
    if self.fatal.is_some() {
      return Ok(());
    }
    if let Some(event) = handle_registry_event(self, conn, &msg)? {
      return match event {
        RegistryEvent::Added => self.create_missing_controls(conn),
        RegistryEvent::Removed(name) => self.remove_output(conn, name),
      };
    }
    let object_id = msg.header.object_id;
    for i in 0..MAX_OUTPUTS {
      let Some(out) = self.outputs.get(i).filter(|out| out.output_id != 0) else {
        continue;
      };
      // the compositor has caught up since `failed`, and the output was not removed
      if out.failed_check_id == object_id && msg.header.opcode == wl_callback::event::DONE {
        self.fatal = Some(AppError::GammaControlFailed);
        break;
      }
      if out.gamma_control_id != object_id {
        continue;
      }
      match msg.header.opcode {
        zwlr_gamma_control_v1::event::GAMMA_SIZE => {
          if let Err(e) = self.handle_gamma_size(conn, out, &self.config, msg) {
            self.fatal = Some(e);
          }
        }
        // `failed` is also sent when an output is unplugged, possibly before the registry says
        // so. round-trip first, a removal will have arrived by the time the callback fires.
        zwlr_gamma_control_v1::event::FAILED => {
          let callback_id = conn.alloc()?;
          let mut w = Writer::<16>::new(DISPLAY_ID, wl_display::request::SYNC);
          conn.send(w.u32(callback_id).finish()?, &[])?;
          if let Some(out) = self.outputs.get_mut(i) {
            out.failed_check_id = callback_id;
          }
        }
        _ => {}
      }
      break;
    }
    Ok(())
  }
}
