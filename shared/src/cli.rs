//! Command-line argument parsing.

use core::ffi::{CStr, c_char};
use core::slice;

/// Get an iterator over `argv`, skipping the program name.
///
/// # Safety
///
/// `argv` must be null or point to `argc` valid, NUL-terminated C strings that live for `'a`.
pub unsafe fn get_args_iter<'a>(
  argc: usize,
  argv: *const *mut c_char,
) -> Option<impl Iterator<Item = &'a str>> {
  if argc == 0 || argv.is_null() {
    return None;
  }
  // SAFETY: we just checked above
  let argv_slice = unsafe { slice::from_raw_parts(argv, argc) };

  Some(argv_slice.get(1..).unwrap_or(&[]).iter().map(|&ptr| {
    if ptr.is_null() {
      ""
    } else {
      unsafe { CStr::from_ptr(ptr).to_str().unwrap_or("") }
    }
  }))
}
