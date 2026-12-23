use libm::{exp, log, pow, round};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use shared::io::write_fd;
use wllib::error::{SysResultExt, WireError};

use crate::error::AppError;
use crate::state::Config;

fn create_memfd(size: usize) -> Result<OwnedFd, AppError> {
  let fd = memfd_create(
    c"smolgamma-memfd",
    MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL,
  )
  .syserr("memfd")?;

  // gamma tables contain three ramps (R, G, B), each with `size` elements of 16-bit/2-byte values
  ftruncate(&fd, (size * 3 * 2) as u64).syserr("ftruncate")?;
  Ok(fd)
}

// convert temperature in kelvin to rgb data
fn kelvin_to_rgb(kelvin: f64) -> (f64, f64, f64) {
  let kelvin = kelvin.clamp(1000.0, 40000.0);
  let temp = kelvin / 100.0;

  let r = if temp <= 66.0 {
    1.0
  } else {
    let r = (329.698_727_446 * pow(temp - 60.0, -0.133_204_759_2)) / 255.0;
    r.clamp(0.0, 1.0)
  };

  let g = if temp <= 66.0 {
    let g = (99.470_802_586_1 * log(temp) - 161.119_563_602_5) / 255.0;
    g.clamp(0.0, 1.0)
  } else {
    let g = (288.122_169_528_3 * pow(temp - 60.0, -0.075_514_849_2)) / 255.0;
    g.clamp(0.0, 1.0)
  };

  let b = if temp >= 66.0 {
    1.0
  } else if temp <= 19.0 {
    0.0
  } else {
    let b = (138.517_731_223_1 * log(temp - 10.0) - 305.044_792_730_7) / 255.0;
    b.clamp(0.0, 1.0)
  };

  (r, g, b)
}

// input levels: remaps [black, white] to [0, 1], clamping outside that range.
fn apply_levels(t: f64, black: f64, white: f64) -> f64 {
  // `black == white` is treated as a no-op rather than dividing by zero.
  if (white - black).abs() < f64::EPSILON {
    return t;
  }
  ((t - black) / (white - black)).clamp(0.0, 1.0)
}

// power-curve response: `t ^ (1/exp)`. `exp == 1.0` is a no-op.
fn apply_gamma(t: f64, exp: f64) -> f64 {
  if (exp - 1.0).abs() < f64::EPSILON {
    return t;
  }
  pow(t.max(0.0), 1.0 / exp)
}

// sigmoid contrast: pushes values away from (amount > 0) or toward (amount < 0) the midpoint,
// renormalized so the full [0, 1] input range still maps onto [0, 1].
fn apply_contrast(t: f64, amount: f64) -> f64 {
  // `amount == 0.0` is a no-op (the sigmoid would otherwise be flat, making the renormalization
  // divide by ~0)
  if amount.abs() < 1e-9 {
    return t;
  }
  let k = amount * 10.0;
  let sig = |x: f64| 1.0 / (1.0 + exp(-k * (x - 0.5)));
  let s0 = sig(0.0);
  let s1 = sig(1.0);
  ((sig(t) - s0) / (s1 - s0)).clamp(0.0, 1.0)
}

fn apply_posterize(t: f64, levels: u32) -> f64 {
  if levels < 2 {
    return t;
  }

  let steps = f64::from(levels - 1);
  round(t * steps) / steps
}

// runs one channel's normalized input `t` (0..1) through the full ramp-op pipeline. `gain` is
// that channel's color-temperature factor multiplied by its manual gain knob, `offset` is its
// manual offset knob.
fn compute_channel_value(t: f64, gain: f64, offset: f64, config: &Config) -> f64 {
  let v = apply_levels(t, config.level_black, config.level_white);
  let v = apply_gamma(v, config.gamma);
  let v = (v * gain + offset).clamp(0.0, 1.0);
  let v = apply_contrast(v, config.contrast);
  let v = (v * config.brightness).clamp(0.0, 1.0);
  let v = apply_posterize(v, config.posterize_levels);
  let v = if v > config.solarize_value {
    1.0 - v
  } else {
    v
  };
  if config.invert { 1.0 - v } else { v }
}

fn write_channel(
  fd: &OwnedFd,
  size: usize,
  gain: f64,
  offset: f64,
  disabled: bool,
  config: &Config,
) -> Result<(), WireError> {
  const CHUNK_ENTRIES: usize = 256;
  let mut buf = [0u8; CHUNK_ENTRIES * 2];
  let mut i = 0;
  while i < size {
    let count = (size - i).min(CHUNK_ENTRIES);
    for j in 0..count {
      let val = if disabled {
        0
      } else {
        let t = (i + j) as f64 / size.saturating_sub(1).max(1) as f64;
        (compute_channel_value(t, gain, offset, config) * 65535.0) as u16
      };
      buf[j * 2..j * 2 + 2].copy_from_slice(&val.to_ne_bytes());
    }
    write_fd(fd, &buf[..count * 2]).map_err(WireError::from)?;
    i += count;
  }
  Ok(())
}

pub fn get_gamma_table_fd(size: usize, config: &Config) -> Result<OwnedFd, AppError> {
  let (r_factor, g_factor, b_factor) = kelvin_to_rgb(config.temp);

  let (gain_r, gain_g, gain_b) = (config.gain_r, config.gain_g, config.gain_b);
  let (offset_r, offset_g, offset_b) = (config.offset_r, config.offset_g, config.offset_b);
  let (disable_r, disable_g, disable_b) = (config.disable_r, config.disable_g, config.disable_b);

  let fd = create_memfd(size)?;
  write_channel(&fd, size, r_factor * gain_r, offset_r, disable_r, config)?;
  write_channel(&fd, size, g_factor * gain_g, offset_g, disable_g, config)?;
  write_channel(&fd, size, b_factor * gain_b, offset_b, disable_b, config)?;
  rustix::fs::seek(fd.as_fd(), rustix::fs::SeekFrom::Start(0)).syserr("lseek")?;
  Ok(fd)
}
