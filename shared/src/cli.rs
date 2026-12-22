//! Command-line argument parsing.

use core::ffi::{CStr, c_char};
use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use core::{ptr, slice};

static ARGC: AtomicUsize = AtomicUsize::new(0);
static ARGV: AtomicPtr<*const c_char> = AtomicPtr::new(ptr::null_mut());

/// Store the process's `argc` and `argv`. Called once from `_start` / `rust_entry`.
///
/// # Safety
///
/// `argv` must be null or point to `argc` valid, NUL-terminated C strings (or null pointers)
/// that live for the duration of the process (`'static`).
pub(crate) unsafe fn init(argc: usize, argv: *const *const c_char) {
  if argc == 0 || argv.is_null() {
    return;
  }
  ARGC.store(argc, Ordering::Relaxed);
  ARGV.store(argv.cast_mut(), Ordering::Release);
}

/// Returns an iterator over the command-line arguments, skipping `argv[0]`.
///
/// Invalid UTF-8 arguments yield `""`.
pub fn args() -> impl Iterator<Item = &'static str> {
  let argv = ARGV.load(Ordering::Acquire).cast_const();
  let argc = ARGC.load(Ordering::Relaxed);

  let slice = if argv.is_null() || argc <= 1 {
    &[]
  } else {
    // SAFETY: `init` established that `argv` points to `argc` `'static` entries,
    // and we verified `argc > 1`.
    unsafe { slice::from_raw_parts(argv.add(1), argc - 1) }
  };

  slice.iter().map(|&ptr| {
    if ptr.is_null() {
      ""
    } else {
      // SAFETY: `init` guarantees each non-null entry in `argv` is a valid `'static` C string.
      unsafe { CStr::from_ptr(ptr).to_str().unwrap_or("") }
    }
  })
}
