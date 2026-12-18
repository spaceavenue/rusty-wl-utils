#![no_std]
#![no_main]

mod state;

use core::ffi::{c_char, c_int};

use shared::cli::get_args_iter;
use shared::error::write_wire_diagnostic;
use shared::io::{write_stderr, write_stdout};
use state::State;
use wllib::dispatch::roundtrip;
use wllib::protocols::wl_display::Requests as _;
use wllib::registry::crawl;

const USAGE: &str = "Usage: rust-randr [-h | --help]\n";

#[unsafe(no_mangle)]
fn main(argc: isize, argv: *const *mut c_char) -> c_int {
  if let Some(mut args) = unsafe { get_args_iter(argc.cast_unsigned(), argv) }
    && let Some(arg) = args.next()
  {
    if matches!(arg, "-h" | "--help") {
      write_stdout(USAGE);
      return 0;
    }
    write_stderr(USAGE);
    return 1;
  }

  let mut conn = match shared::connect_wayland::<1024>() {
    Ok(c) => c,
    Err(e) => {
      write_wire_diagnostic("rust-randr", e);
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
    write_wire_diagnostic("rust-randr", e);
    return 1;
  }
  if let Err(e) = state.request_xdg_outputs(&mut conn) {
    write_wire_diagnostic("rust-randr", e);
    return 1;
  }

  if let Err(e) = roundtrip(&mut conn, &mut state) {
    write_wire_diagnostic("rust-randr", e);
    return 1;
  };
  state.print_all();
  0
}
