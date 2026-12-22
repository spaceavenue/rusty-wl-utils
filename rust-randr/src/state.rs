use core::fmt::Write as _;

use shared::env::Conn;
use shared::fmt_lite::String;
use shared::io::{write_stderr, write_stdout};
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::object::{Id, Interface};
use wllib::protocols::wl_output::{self, Subpixel, Transform, WlOutput};
use wllib::protocols::wl_registry::WlRegistry;
use wllib::protocols::zxdg_output_manager_v1::{Requests as _, ZxdgOutputManagerV1};
use wllib::protocols::zxdg_output_v1::{self, ZxdgOutputV1};
use wllib::registry::{GlobalHandler, bind_typed};
use wllib::transport::Ctx;
use wllib::wire::Message;

const MAX_OUTPUTS: usize = 8;

// `wl_output::geometry`'s `transform` arg, decoded from `wayland.xml`'s `wl_output.transform`
// enum (0-7).
fn transform(t: Transform) -> &'static str {
  match t {
    Transform::Normal => "normal",
    Transform::_90 => "90",
    Transform::_180 => "180",
    Transform::_270 => "270",
    Transform::Flipped => "flipped",
    Transform::Flipped90 => "flipped-90",
    Transform::Flipped180 => "flipped-180",
    Transform::Flipped270 => "flipped-270",
    Transform::Unknown => "unknown",
  }
}

// `wl_output::geometry`'s `subpixel` arg, decoded from `wayland.xml`'s `wl_output.subpixel`
// enum (0-5).
fn subpixel(s: Subpixel) -> &'static str {
  match s {
    Subpixel::Unknown => "unknown",
    Subpixel::None => "none",
    Subpixel::HorizontalRgb => "horizontal-rgb",
    Subpixel::HorizontalBgr => "horizontal-bgr",
    Subpixel::VerticalRgb => "vertical-rgb",
    Subpixel::VerticalBgr => "vertical-bgr",
  }
}

// tracks registered object ids
#[derive(Default)]
pub struct Global {
  // the registry globals are bound through, set before the crawl
  pub registry: Option<Id<WlRegistry>>,
  // bound zxdg_output_manager_v1, `None` if the compositor doesn't advertise it. when absent,
  // outputs are printed with physical-only geometry from `wl_output`, no logical position/size.
  xdg_output_manager_id: Option<Id<ZxdgOutputManagerV1>>,
}

#[derive(Default)]
pub struct Mode {
  pub width: i32,
  pub height: i32,
  pub refresh: i32,
}

#[derive(Default)]
pub struct Geometry {
  pub x: i32,
  pub y: i32,
  pub physical_width: i32,
  pub physical_height: i32,
  pub subpixel: Subpixel,
  pub transform: Transform,
}

#[derive(Default)]
pub struct Logical {
  pub x: i32,
  pub y: i32,
  pub width: i32,
  pub height: i32,
}

// abstration around wl_output
pub struct Output {
  pub output_id: Id<WlOutput>,
  // this output's zxdg_output_v1 object, `None` if the compositor has no zxdg_output_manager_v1
  // global or `request_xdg_outputs` hasn't run yet.
  pub xdg_output_id: Option<Id<ZxdgOutputV1>>,
  pub name: String<64>,
  pub desc: String<128>,
  pub geo: Geometry,
  pub mode: Mode,
  pub scale: i32,
  pub logical: Logical,
}

impl Output {
  fn new(output_id: Id<WlOutput>) -> Self {
    Self {
      output_id,
      xdg_output_id: None,
      name: String::new(),
      desc: String::new(),
      geo: Geometry::default(),
      mode: Mode::default(),
      scale: 0,
      logical: Logical::default(),
    }
  }
}

pub struct State {
  pub global: Global,
  // `None` marks a free slot
  pub outputs: [Option<Output>; MAX_OUTPUTS],
}

impl State {
  pub fn init() -> Self {
    Self {
      global: Global::default(),
      outputs: core::array::from_fn(|_| None),
    }
  }

  // send `get_xdg_output(new_id, wl_output_id)` for every bound output, once the manager global
  // (if any) is known. called once after `crawl()` returns.
  pub fn request_xdg_outputs(&mut self, conn: &mut Conn) -> Result<(), WireError> {
    let Some(manager_id) = self.global.xdg_output_manager_id else {
      return Ok(());
    };
    let (_, mut cx) = conn.split();
    for out in self.outputs.iter_mut().flatten() {
      out.xdg_output_id = Some(manager_id.get_xdg_output(&mut cx, out.output_id)?);
    }
    Ok(())
  }

  // updates `out` from a `wl_output` event.
  fn handle_output_event(
    out: &mut Output,
    msg: &Message<'_>,
    cx: &mut Ctx<'_>,
  ) -> Result<(), WireError> {
    let Some(event) = wl_output::Event::parse(msg, cx)? else {
      return Ok(());
    };
    match event {
      wl_output::Event::Geometry {
        x,
        y,
        physical_width,
        physical_height,
        subpixel,
        transform,
        ..
      } => {
        out.geo = Geometry {
          x,
          y,
          physical_width,
          physical_height,
          subpixel,
          transform,
        };
      }
      wl_output::Event::Mode {
        flags,
        width,
        height,
        refresh,
      } if flags.contains(wl_output::Mode::CURRENT) => {
        out.mode = Mode {
          width,
          height,
          refresh,
        };
      }
      wl_output::Event::Scale { factor } => out.scale = factor,
      wl_output::Event::Name { name } => out.name = name.into(),
      wl_output::Event::Description { description } => out.desc = description.into(),
      _ => {}
    }
    Ok(())
  }

  fn handle_xdg_output_event(
    out: &mut Output,
    msg: &Message<'_>,
    cx: &mut Ctx<'_>,
  ) -> Result<(), WireError> {
    let Some(event) = zxdg_output_v1::Event::parse(msg, cx)? else {
      return Ok(());
    };
    match event {
      zxdg_output_v1::Event::LogicalPosition { x, y } => {
        out.logical.x = x;
        out.logical.y = y;
      }
      zxdg_output_v1::Event::LogicalSize { width, height } => {
        out.logical.width = width;
        out.logical.height = height;
      }
      _ => {}
    }
    Ok(())
  }

  pub fn print_all(&self) {
    for out in self.outputs.iter().flatten() {
      Self::print_output(out);
    }
  }

  fn print_output(out: &Output) {
    let m = &out.mode;
    let g = &out.geo;
    let mut s = String::<512>::new();
    let _ = write!(
      &mut s,
      "Name: {}\nDescription: {}\nCurrent Mode: {}x{}@{}\nPhysical Size: {}x{}mm\nPosition: {},{}\n",
      out.name.as_str(),
      out.desc.as_str(),
      m.width,
      m.height,
      m.refresh / 1000,
      g.physical_width,
      g.physical_height,
      g.x,
      g.y
    );
    if out.xdg_output_id.is_some() {
      let _ = write!(
        &mut s,
        "Logical Position: {},{}\nLogical Size: {}x{}\n",
        out.logical.x, out.logical.y, out.logical.width, out.logical.height
      );
    }
    let _ = write!(
      &mut s,
      "Scale: {}\nTransform: {}\nSubpixel: {}\n",
      out.scale,
      transform(g.transform),
      subpixel(g.subpixel)
    );
    write_stdout(s);
  }
}

impl GlobalHandler for State {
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
      "wl_output" => {
        let Some(slot) = self.outputs.iter_mut().find(|out| out.is_none()) else {
          write_stderr("Maximum outputs limit reached\n");
          return Ok(());
        };
        let (id, _) = bind_typed(cx, registry, name, version, WlOutput::VERSION)?;
        *slot = Some(Output::new(id));
      }
      "zxdg_output_manager_v1" => {
        self.global.xdg_output_manager_id =
          Some(bind_typed(cx, registry, name, version, ZxdgOutputManagerV1::VERSION)?.0);
      }
      _ => (),
    }
    Ok(())
  }
}

impl EventHandler for State {
  fn handle_event(&mut self, cx: &mut Ctx<'_>, msg: Message<'_>) -> Result<(), WireError> {
    let sender = msg.header.object_id;
    let Some(out) =
      self.outputs.iter_mut().flatten().find(|out| {
        out.output_id.raw() == sender || out.xdg_output_id.map(Id::raw) == Some(sender)
      })
    else {
      return Ok(());
    };
    if out.output_id.raw() == sender {
      State::handle_output_event(out, &msg, cx)?
    } else {
      State::handle_xdg_output_event(out, &msg, cx)?
    }
    Ok(())
  }
}
