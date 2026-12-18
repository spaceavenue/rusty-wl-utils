use rustix::fd::AsFd;
use shared::Daemon;
use shared::io::write_stderr;
use shared::registry::{RegistryEvent, handle_registry_event};
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::object::{Id, Interface};
use wllib::protocols::wl_callback::{self, WlCallback};
use wllib::protocols::wl_display::Requests as _;
use wllib::protocols::wl_output::{Requests as _, WlOutput};
use wllib::protocols::wl_registry::WlRegistry;
use wllib::protocols::zwlr_gamma_control_manager_v1::{Requests as _, ZwlrGammaControlManagerV1};
use wllib::protocols::zwlr_gamma_control_v1::{Event, Requests as _, ZwlrGammaControlV1};
use wllib::registry::{GlobalHandler, bind_typed};
use wllib::transport::{Connection, Ctx};
use wllib::wire::Message;

use crate::error::AppError;
use crate::gamma;

const MAX_OUTPUTS: usize = 8;

// tracks registered object ids
#[derive(Default)]
pub struct Global {
  // the registry globals are bound through, set before the crawl
  pub registry: Option<Id<WlRegistry>>,
  // zwlr_gamma_control_manager_v1 global id
  pub gamma_manager: Option<Id<ZwlrGammaControlManagerV1>>,
}

// abstration around wl_output
pub struct Output {
  pub name: u32,
  pub id: Id<WlOutput>,
  pub version: u32,
  pub gamma_control: Option<Id<ZwlrGammaControlV1>>,
  // pending wl_display::sync callback after a `failed` event
  pub failed_check: Option<Id<WlCallback>>,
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
  pub outputs: [Option<Output>; MAX_OUTPUTS],
  pub config: Config,
  pub fatal: Option<AppError>,
}

impl State {
  pub fn init(config: Config) -> Self {
    Self {
      global: Global::default(),
      outputs: core::array::from_fn(|_| None),
      config,
      fatal: None,
    }
  }

  pub fn setup_outputs<const N: usize>(
    &mut self,
    conn: &mut Connection<N>,
  ) -> Result<(), AppError> {
    if self.global.gamma_manager.is_none() {
      return Err(AppError::MissingGlobal);
    }
    self.create_missing_controls(&mut conn.split().1)?;
    Ok(())
  }

  // requests gamma control for every bound output that lacks it.
  fn create_missing_controls(&mut self, cx: &mut Ctx<'_>) -> Result<(), WireError> {
    let Some(gamma_manager) = self.global.gamma_manager else {
      return Ok(());
    };
    for out in self.outputs.iter_mut().flatten() {
      if out.gamma_control.is_some() {
        continue;
      }
      out.gamma_control = Some(gamma_manager.get_gamma_control(cx, out.id)?);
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
    if let Some(out) = slot.take() {
      if let Some(gamma_ctrl) = out.gamma_control {
        gamma_ctrl.destroy(cx)?;
      }
      if out.version >= 3 {
        out.id.release(cx)?;
      }
    }
    Ok(())
  }

  // zwlr_gamma_control_v1::gamma_size(size)
  fn handle_gamma_size(
    cx: &mut Ctx<'_>,
    out: &Output,
    size: u32,
    config: &Config,
  ) -> Result<(), AppError> {
    // get the fd containing the gamma table
    let fd = gamma::get_gamma_table_fd(size as usize, config)?;

    if let Some(gamma_ctrl) = out.gamma_control {
      gamma_ctrl.set_gamma(cx, fd.as_fd())?;
    }

    Ok(())
  }
}

impl GlobalHandler for State {
  // bind globals matching interfaces we want. we bind to the latest version.
  fn on_global(
    &mut self,
    conn: &mut Ctx<'_>,
    name: u32,
    interface: &str,
    version: u32,
  ) -> Result<(), WireError> {
    let Some(registry) = self.global.registry else {
      return Ok(());
    };
    match interface {
      "zwlr_gamma_control_manager_v1" => {
        self.global.gamma_manager = Some(
          bind_typed(
            conn,
            registry,
            name,
            version,
            ZwlrGammaControlManagerV1::VERSION,
          )?
          .0,
        );
      }
      "wl_output" => {
        let Some(slot) = self.outputs.iter_mut().find(|out| out.is_none()) else {
          write_stderr("[rustemp] Maximum outputs limit reached\n");
          return Ok(());
        };

        let (id, version) = bind_typed(conn, registry, name, version, WlOutput::VERSION)?;
        *slot = Some(Output {
          name,
          id,
          version,
          gamma_control: None,
          failed_check: None,
        });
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
        RegistryEvent::Added => self.create_missing_controls(cx),
        RegistryEvent::Removed(name) => self.remove_output(cx, name),
      };
    }
    let object_id = msg.header.object_id;
    for out in self.outputs.iter_mut().flatten() {
      // the compositor has caught up since `failed`, and the output was not removed
      if out.failed_check.map(Id::raw) == Some(object_id) {
        if let Some(wl_callback::Event::Done { .. }) = wl_callback::Event::parse(&msg, cx)? {
          self.fatal = Some(AppError::GammaControlFailed);
          break;
        }
        continue;
      }
      if out.gamma_control.map(Id::raw) != Some(object_id) {
        continue;
      }
      let Some(event) = Event::parse(&msg, cx)? else {
        return Ok(());
      };

      match event {
        Event::GammaSize { size } => {
          if let Err(e) = Self::handle_gamma_size(cx, out, size, &self.config) {
            self.fatal = Some(e);
          }
        }
        // `failed` is also sent when an output is unplugged, possibly before the registry says
        // so. round-trip first, a removal will have arrived by the time the callback fires.
        Event::Failed => {
          out.failed_check = Some(cx.display().sync(cx)?);
        }
      }
      break;
    }
    Ok(())
  }
}
