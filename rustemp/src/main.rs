#![no_std]
#![no_main]

mod error;
mod gamma;
mod state;

use core::ffi::{c_char, c_int};

use shared::cli::get_args_iter;
use shared::io::{write_stderr, write_stdout};
use state::{Config, State};
use wllib::transport::Connection;

use crate::error::AppError;

const USAGE: &str = concat!(
  "Usage: rustemp -t <kelvin>\n",
  "              [--black <0..1>] [--white <0..1>]\n",
  "              [-g|--gamma <exponent>]\n",
  "              [--gain <r>:<g>:<b>] [--offset <r>:<g>:<b>]\n",
  "              [-c|--contrast <-1..1>] [-b|--brightness <multiplier>]\n",
  "              [-p|--posterize <levels>]\n",
  "              [--solarize[=<0..1>]] [-i|--invert]\n",
  "              [--no-red] [--no-green] [--no-blue]\n",
);

fn bad_value() -> ! {
  shared::exit::die("rustemp: invalid or no value supplied\n")
}

fn run<const N: usize>(config: Config) -> Result<(), AppError> {
  shared::daemon_runner(State::init(config), |conn: &mut Connection<N>, state| {
    state.setup_outputs(conn)
  })
}

fn parse_f64(s: &str) -> Option<f64> {
  s.parse::<f64>().ok()
}

// parses a "<r>:<g>:<b>" string, e.g. a --gain/--offset argument.
fn parse_triplet(s: &str) -> Option<(f64, f64, f64)> {
  let mut parts = s.splitn(3, ':');
  let r = parts.next()?.parse::<f64>().ok()?;
  let g = parts.next()?.parse::<f64>().ok()?;
  let b = parts.next()?.parse::<f64>().ok()?;
  Some((r, g, b))
}

fn parse_u32(s: &str) -> Option<u32> {
  s.parse::<u32>().ok()
}

fn parse_args<'a>(mut args_iter: impl Iterator<Item = &'a str>, config: &mut Config) -> Option<()> {
  while let Some(arg) = args_iter.next() {
    match arg {
      "-t" | "--temp" => {
        config.temp = parse_f64(args_iter.next()?)?;
      }
      "-k" | "--black" => {
        config.level_black = parse_f64(args_iter.next()?)?;
      }
      "-w" | "--white" => {
        config.level_white = parse_f64(args_iter.next()?)?;
      }
      "-g" | "--gamma" => {
        config.gamma = parse_f64(args_iter.next()?)?;
      }
      "-G" | "--gain" => {
        let (r, g, b) = parse_triplet(args_iter.next()?)?;
        (config.gain_r, config.gain_g, config.gain_b) = (r, g, b);
      }
      "-O" | "--offset" => {
        let (r, g, b) = parse_triplet(args_iter.next()?)?;
        (config.offset_r, config.offset_g, config.offset_b) = (r, g, b);
      }
      "-c" | "--contrast" => {
        config.contrast = parse_f64(args_iter.next()?)?;
      }
      "-b" | "--brightness" => {
        config.brightness = parse_f64(args_iter.next()?)?;
      }
      "-p" | "--posterize" => {
        config.posterize_levels = parse_u32(args_iter.next()?)?;
      }
      "-s" | "--solarize" => {
        config.solarize_value = parse_f64(args_iter.next()?)?;
      }
      "-i" | "--invert" => config.invert = true,
      "-x" | "--no-red" => config.disable_r = true,
      "-y" | "--no-green" => config.disable_g = true,
      "-z" | "--no-blue" => config.disable_b = true,
      "-h" | "--help" => {
        write_stdout(USAGE);
        shared::exit::exit(0);
      }
      _ => return None,
    }
  }
  Some(())
}

#[unsafe(no_mangle)]
fn main(argc: isize, argv: *const *mut c_char) -> c_int {
  let Some(args_iter) = (unsafe { get_args_iter(argc.cast_unsigned(), argv) }) else {
    write_stderr(USAGE);
    return 1;
  };

  let mut config = Config::default();

  if parse_args(args_iter, &mut config).is_none() {
    bad_value()
  }

  if let Err(e) = run::<1024>(config) {
    e.write_diagnostic();
    return 1;
  }

  0
}
