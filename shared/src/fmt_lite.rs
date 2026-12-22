use core::ffi::c_char;

/// Fixed-capacity, always NUL-terminated string on stack. Text past capacity (`N - 1` bytes)
/// is silently truncated on a character boundary. An embedded NUL ends the pushed text.
#[derive(Clone, Copy)]
pub struct String_<Buf: ?Sized> {
  len: usize,
  buf: Buf,
}

pub type String<const N: usize> = String_<[u8; N]>;
pub type UnsizedString = String_<[u8]>;

impl<const N: usize> String<N> {
  #[must_use]
  pub const fn new() -> Self {
    Self {
      buf: [0; N],
      len: 0,
    }
  }
}

impl UnsizedString {
  #[must_use]
  pub const fn len(&self) -> usize {
    self.len
  }

  pub fn clear(&mut self) {
    self.len = 0;
    if let Some(first) = self.buf.first_mut() {
      *first = 0;
    }
  }

  fn as_bytes(&self) -> &[u8] {
    self.buf.get(..self.len).unwrap_or(&[])
  }

  #[must_use]
  pub fn as_str(&self) -> &str {
    // SAFETY: we only ever push &str or u32, which are guaranteed UTF-8
    unsafe { str::from_utf8_unchecked(self.as_bytes()) }
  }

  #[must_use]
  pub fn as_ptr(&self) -> *const c_char {
    self.buf.as_ptr().cast()
  }

  pub fn push_str(&mut self, val: &str) {
    self.append(val);
  }

  pub fn push_u32(&mut self, mut val: u32) {
    let mut digits = [b'0'; 10]; // u32::MAX has 10 digits
    let mut start = digits.len();
    loop {
      start -= 1;
      if let Some(d) = digits.get_mut(start) {
        *d = b'0' + (val % 10) as u8;
      }
      val /= 10;
      if val == 0 {
        break;
      }
    }
    let text = digits.get(start..).unwrap_or(&[]);
    // SAFETY: all digits
    self.append(unsafe { str::from_utf8_unchecked(text) });
  }

  fn append(&mut self, text: &str) {
    let text = text.split('\0').next().unwrap_or("");
    let space = self.buf.len().saturating_sub(1).saturating_sub(self.len);
    let mut n = text.len().min(space);
    while !text.is_char_boundary(n) {
      n -= 1;
    }
    if let Some(dst) = self.buf.get_mut(self.len..self.len + n)
      && let Some(src) = text.as_bytes().get(..n)
    {
      dst.copy_from_slice(src);
      self.len += n;
    }
    if let Some(nul) = self.buf.get_mut(self.len) {
      *nul = 0;
    }
  }
}

impl<const N: usize> Default for String<N> {
  fn default() -> Self {
    Self::new()
  }
}

impl<const N: usize> From<&str> for String<N> {
  fn from(text: &str) -> Self {
    let mut s = Self::new();
    s.push_str(text);
    s
  }
}

impl<const N: usize> core::ops::Deref for String<N> {
  type Target = UnsizedString;

  fn deref(&self) -> &UnsizedString {
    self
  }
}

impl<const N: usize> core::ops::DerefMut for String<N> {
  #[inline(always)]
  fn deref_mut(&mut self) -> &mut UnsizedString {
    self
  }
}

impl core::ops::Deref for UnsizedString {
  type Target = str;

  fn deref(&self) -> &str {
    self.as_str()
  }
}

impl core::fmt::Write for UnsizedString {
  fn write_str(&mut self, s: &str) -> core::fmt::Result {
    self.push_str(s);
    Ok(())
  }
}

impl<const N: usize> AsRef<[u8]> for String<N> {
  fn as_ref(&self) -> &[u8] {
    self.as_bytes()
  }
}

impl AsRef<core::ffi::CStr> for UnsizedString {
  fn as_ref(&self) -> &core::ffi::CStr {
    core::ffi::CStr::from_bytes_with_nul(&self.buf[..=self.len]).unwrap_or(c"")
  }
}
