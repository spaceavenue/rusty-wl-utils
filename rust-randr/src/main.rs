#![no_std]
#![no_main]

mod state;

use core::ffi::c_int;

use shared::cli::args;
use shared::exit::die;
use shared::write_wire_diagnostic;
use state::State;
use wllib::dispatch::roundtrip;
use wllib::protocols::wl_display::Requests as _;
use wllib::registry::crawl;

#[unsafe(no_mangle)]
fn main() -> c_int {
  let mut args = args().peekable();
  if args.peek().is_some() {
    die("[rust-randr]: takes no arguments\n");
  }

  let mut conn = match shared::connect_wayland() {
    Ok(c) => c,
    Err(e) => {
      write_wire_diagnostic("[rust-randr]", e);
      return 1;
    }
  };
  let mut state = State::init();
  let registry = {
    let (_, mut cx) = conn.split();
    cx.display().get_registry(&mut cx)
  };
  let crawled = registry.and_then(|registry| {
    state.global.registry = Some(registry);
    crawl(&mut conn, registry, &mut state)
  });
  if let Err(e) = crawled {
    write_wire_diagnostic("[rust-randr]", e);
    return 1;
  }
  if let Err(e) = state.request_xdg_outputs(&mut conn) {
    write_wire_diagnostic("[rust-randr]", e);
    return 1;
  }

  if let Err(e) = roundtrip(&mut conn, &mut state) {
    write_wire_diagnostic("[rust-randr]", e);
    return 1;
  };
  state.print_all();
  0
}
