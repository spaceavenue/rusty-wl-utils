//! Environment Variable Parsing

use core::ffi::{CStr, c_char};
use core::sync::atomic::{AtomicPtr, Ordering};
use core::{ptr, str};

use wllib::error::WireError;
use wllib::transport::{Connection, Io};

use crate::fmt_lite::StringOnStack;

static ENVP: AtomicPtr<*const c_char> = AtomicPtr::new(ptr::null_mut());

/// Sets the `envp` pointer.
pub fn set_envp(envp: *const *const c_char) {
  ENVP.store(envp.cast_mut(), Ordering::Release);
}

/// Returns the raw `envp` pointer, if set.
pub fn get_envp() -> *const *const c_char {
  ENVP.load(Ordering::Acquire).cast_const()
}

/// Outcome of [`get_env`].
#[derive(Debug, PartialEq, Eq)]
pub enum EnvLookup {
  Found,
  Missing,
  /// The value does not fit, `out` is left empty.
  TooLong,
}

/// Fetch an environment variable into a `StringOnStack`.
pub fn get_env<const N: usize>(key: &str, out: &mut StringOnStack<N>) -> EnvLookup {
  let envp = ENVP.load(Ordering::Acquire);
  if !envp.is_null() {
    scan_envp(envp, key, out)
  } else {
    EnvLookup::Missing
  }
}

// copies a value into `out`, refusing to truncate it
fn store<const N: usize>(val: &str, out: &mut StringOnStack<N>) -> EnvLookup {
  out.clear();
  out.push(val);
  if out.len() == val.len() {
    EnvLookup::Found
  } else {
    out.clear();
    EnvLookup::TooLong
  }
}

fn scan_envp<const N: usize>(
  mut cur: *const *const c_char,
  key: &str,
  out: &mut StringOnStack<N>,
) -> EnvLookup {
  let key_bytes = key.as_bytes();
  while !cur.is_null() && !unsafe { *cur }.is_null() {
    let cstr = unsafe { CStr::from_ptr(*cur) };
    let bytes = cstr.to_bytes();
    if bytes.starts_with(key_bytes)
      && bytes.get(key_bytes.len()) == Some(&b'=')
      && let Ok(val) = str::from_utf8(&bytes[key_bytes.len() + 1..])
    {
      return store(val, out);
    }
    cur = unsafe { cur.add(1) };
  }
  EnvLookup::Missing
}

/// Resolves the Wayland socket path by checking `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR`.
/// Returns `false` if a needed variable is missing or the path would not fit.
fn resolve_wayland_socket<const N: usize>(path: &mut StringOnStack<N>) -> bool {
  let mut display = StringOnStack::<128>::new();
  let display_str = match get_env("WAYLAND_DISPLAY", &mut display) {
    EnvLookup::Found => display.as_str(),
    EnvLookup::Missing => "wayland-0",
    EnvLookup::TooLong => return false,
  };

  path.clear();
  if !display_str.starts_with('/') {
    let mut runtime = StringOnStack::<128>::new();
    if get_env("XDG_RUNTIME_DIR", &mut runtime) != EnvLookup::Found {
      return false;
    }
    path.push(runtime.as_str());
    if !path.ends_with('/') {
      path.push("/");
    }
    // truncation here would leave off the separator
    if path.len() < runtime.len() || !path.ends_with('/') {
      return false;
    }
  }
  let dir_len = path.len();
  path.push(display_str);
  path.len() == dir_len + display_str.len()
}

/// Resolves the Wayland socket path and connects to it.
pub fn connect_wayland<const N: usize>() -> Result<Connection<N>, WireError> {
  let mut path = StringOnStack::<128>::new();
  if !resolve_wayland_socket(&mut path) {
    return Err(WireError::InvalidPath);
  }
  let io = Io::connect(path.as_str())?;
  let conn = Connection::<N>::from_io(io);
  Ok(conn)
}
