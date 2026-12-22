#![no_std]
#![no_main]

mod error;
mod image;
mod state;
use core::ffi::c_int;

use rustix::fs::{Access, access};
use shared::cli::args;
use shared::env::Conn;
use shared::exit::{die, exit};
use shared::io::{write_stderr, write_stdout};

use crate::error::AppError;
use crate::state::{Config, State};

const USAGE: &str =
  "Usage: rustbg [-f | --fill] [-n | --namespace <name>] (-c | --command <cmd> | <image path>)\n";

fn write_usage() -> c_int {
  write_stderr(USAGE);
  1
}

fn run(config: Config) -> Result<(), AppError> {
  shared::daemon_runner(State::init(config), |conn: &mut Conn, state| {
    state.setup_outputs(conn)
  })
}

#[unsafe(no_mangle)]
fn main() -> c_int {
  let mut config = Config::default();

  let mut args = args();
  while let Some(arg) = args.next() {
    match arg {
      "-h" | "--help" => {
        write_stdout(USAGE);
        exit(0);
      }
      "-f" | "--fill" => config.fill = true,
      "-n" | "--namespace" => {
        let Some(name) = args.next() else {
          write_stderr("[rustbg] no namespace provided.\n");
          return write_usage();
        };
        if name.len() > 255 {
          die("[rustbg] namespace is too long (max 255 bytes).\n");
        }
        config.namespace = name;
      }
      "-c" | "--command" => {
        let Some(cmd) = args.next() else {
          write_stderr("[rustbg] no command provided.\n");
          return write_usage();
        };
        config.command = cmd;
      }
      path => config.image_path = path,
    }
  }

  if config.image_path.is_empty() && config.command.is_empty() {
    write_stderr("[rustbg] no image path or command supplied\n");
    return write_usage();
  }

  if config.command.is_empty() && access(config.image_path, Access::EXISTS).is_err() {
    write_stderr("[rustbg] cannot open image file.\n");
    return write_usage();
  }

  if let Err(e) = run(config) {
    e.write_diagnostic();
    return 1;
  }

  0
}
