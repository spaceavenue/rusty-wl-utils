use core::ffi::c_void;
use core::{ptr, slice};

use libm::{exp, log, pow, round};
use rustix::fd::OwnedFd;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use wllib::error::SysResultExt;

use crate::error::AppError;
use crate::state::Config;

fn create_memfd(size: usize) -> Result<OwnedFd, AppError> {
  let fd = memfd_create(
    c"rustemp-memfd",
    MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL,
  )
  .syserr("memfd")?;

  // gamma tables contain three ramps (R, G, B), each with `size` elements of 16-bit/2-byte values
  ftruncate(&fd, (size * 3 * 2) as u64).syserr("ftruncate")?;
  Ok(fd)
}

fn mmap_slice<'a>(fd: &OwnedFd, size: usize) -> Result<(*mut c_void, &'a mut [u16]), AppError> {
  let mmap_ptr = unsafe {
    mmap(
      ptr::null_mut(),
      size * 3 * 2,
      ProtFlags::READ | ProtFlags::WRITE,
      MapFlags::SHARED,
      fd,
      0,
    )
  }
  .syserr("mmap")?;

  let slice = unsafe { slice::from_raw_parts_mut(mmap_ptr.cast::<u16>(), size * 3) };

  Ok((mmap_ptr, slice))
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

pub fn get_gamma_table_fd(size: usize, config: &Config) -> Result<OwnedFd, AppError> {
  let (r_factor, g_factor, b_factor) = kelvin_to_rgb(config.temp);
  let fd = create_memfd(size)?;
  let (mmap_ptr, slice) = mmap_slice(&fd, size)?;

  // generate gamma curves scaled by the RGB color temperature factors
  for i in 0..size {
    let t = i as f64 / (size.saturating_sub(1).max(1)) as f64;
    // red
    let r = if config.disable_r {
      0.0
    } else {
      compute_channel_value(t, r_factor * config.gain_r, config.offset_r, config)
    };
    slice[i] = (r * 65535.0) as u16;
    // greerg
    let g = if config.disable_g {
      0.0
    } else {
      compute_channel_value(t, g_factor * config.gain_g, config.offset_g, config)
    };
    slice[size + i] = (g * 65535.0) as u16;
    // blue
    let b = if config.disable_b {
      0.0
    } else {
      compute_channel_value(t, b_factor * config.gain_b, config.offset_b, config)
    };
    slice[2 * size + i] = (b * 65535.0) as u16;
  }

  unsafe { munmap(mmap_ptr, size * 3 * 2) }.syserr("munmap")?;
  Ok(fd)
}
