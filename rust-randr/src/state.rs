use shared::fmt_lite::StringOnStack;
use shared::io::{write_stderr, write_stdout};
use wllib::dispatch::EventHandler;
use wllib::error::WireError;
use wllib::object::{Id, Interface};
use wllib::protocols::wl_output::{self, Subpixel, Transform, WlOutput};
use wllib::protocols::wl_registry::WlRegistry;
use wllib::protocols::zxdg_output_manager_v1::{Requests as _, ZxdgOutputManagerV1};
use wllib::protocols::zxdg_output_v1::{self, ZxdgOutputV1};
use wllib::registry::{GlobalHandler, bind_typed};
use wllib::transport::{Connection, Ctx};
use wllib::wire::Message;

const MAX_OUTPUTS: usize = 8;

// `wl_output::geometry`'s `transform` arg, decoded from `wayland.xml`'s `wl_output.transform`
// enum (0-7).
fn transform_name(t: Transform) -> &'static str {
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
fn subpixel_name(s: Subpixel) -> &'static str {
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
  pub name: StringOnStack<64>,
  pub desc: StringOnStack<128>,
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
      name: StringOnStack::new(),
      desc: StringOnStack::new(),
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
  pub fn request_xdg_outputs<const N: usize>(
    &mut self,
    conn: &mut Connection<N>,
  ) -> Result<(), WireError> {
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
    let mut s = StringOnStack::<512>::new();
    s.push("Name: ")
      .push(out.name.as_str())
      .push("\nDescription: ")
      .push(out.desc.as_str())
      .push("\nCurrent Mode: ")
      .push(m.width)
      .push("x")
      .push(m.height)
      .push("@")
      .push(m.refresh / 1000)
      .push("\nPhysical Size: ")
      .push(g.physical_width)
      .push("x")
      .push(g.physical_height)
      .push("mm")
      .push("\nPosition: ")
      .push(g.x)
      .push(",")
      .push(g.y);
    if out.xdg_output_id.is_some() {
      s.push("\nLogical Position: ")
        .push(out.logical.x)
        .push(",")
        .push(out.logical.y)
        .push("\nLogical Size: ")
        .push(out.logical.width)
        .push("x")
        .push(out.logical.height);
    }

    s.push("\nScale: ")
      .push(out.scale)
      .push("\nTransform: ")
      .push(transform_name(g.transform))
      .push("\nSubpixel: ")
      .push(subpixel_name(g.subpixel))
      .push("\n");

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
