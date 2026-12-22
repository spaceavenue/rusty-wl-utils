//! Direct syscall and process management helpers.

use core::arch::{asm, naked_asm};
use core::ffi::{c_char, c_int};
use core::hint::unreachable_unchecked;
use core::ptr;

use rustix::io::Errno;

use crate::env::get_envp;

const SYS_FORK: usize = 57;
const SYS_EXECVE: usize = 59;
const SYS_EXIT_GROUP: usize = 231;
const SYS_RT_SIGACTION: usize = 13;

#[inline(always)]
fn check_ret(ret: isize) -> Result<usize, Errno> {
  if (-4095..0).contains(&ret) {
    Err(Errno::from_raw_os_error(-ret as i32))
  } else {
    Ok(ret as usize)
  }
}

pub enum Fork {
  Child,
  Parent(u32),
}

/// Execute a fork syscall.
///
/// # Errors
///
/// Returns an error if the `fork` syscall fails.
pub fn fork() -> Result<Fork, Errno> {
  let ret: isize;
  unsafe {
    asm!(
      "syscall",
      in("rax") SYS_FORK,
      lateout("rax") ret,
      lateout("rcx") _,
      lateout("r11") _,
      options(nostack)
    );
  }

  match check_ret(ret)? {
    0 => Ok(Fork::Child),
    _ => Ok(Fork::Parent(ret as u32)),
  }
}

/// Execute an execve syscall.
///
/// # Safety
///
/// `path` must point to a null-terminated C string.
/// `argv` and `envp` must point to null-terminated arrays of null-terminated string pointers.
#[must_use]
unsafe fn execve(
  path: *const c_char,
  argv: *const *const c_char,
  envp: *const *const c_char,
) -> Errno {
  let ret: isize;
  unsafe {
    asm!(
      "syscall",
      in("rax") SYS_EXECVE,
      in("rdi") path,
      in("rsi") argv,
      in("rdx") envp,
      lateout("rax") ret,
      lateout("rcx") _,
      lateout("r11") _,
      options(nostack)
    );
  }
  match check_ret(ret) {
    // SAFETY: only returns errors
    Ok(_) => unsafe { unreachable_unchecked() },
    Err(e) => e,
  }
}

/// Run a command via `sh -c`.
pub fn exec_sh(cmd: impl AsRef<core::ffi::CStr>) -> Errno {
  let cmd = cmd.as_ref();
  let empty = [ptr::null()];
  let envp = get_envp();
  let envp = if envp.is_null() { empty.as_ptr() } else { envp };
  let argv = [c"sh".as_ptr(), c"-c".as_ptr(), cmd.as_ptr(), ptr::null()];
  unsafe { execve(c"/bin/sh".as_ptr(), argv.as_ptr(), envp) }
}

pub mod exit {

  use super::{SYS_EXIT_GROUP, asm};

  /// Exit the process immediately with the given status code.
  #[inline]
  pub fn exit(code: i32) -> ! {
    // implement by itself for noreturn
    #[cfg(target_arch = "x86_64")]
    unsafe {
      asm!(
        "syscall",
        in("rax") SYS_EXIT_GROUP,
        in("rdi") code,
        options(nostack, noreturn)
      );
    }
  }

  /// Write an error message to stderr and exit with code 1.
  #[inline]
  pub fn die(msg: &str) -> ! {
    crate::io::write_stderr(msg);
    exit(1)
  }
}

#[cfg(target_arch = "x86_64")]
pub mod signal {
  // this was a bit more complicated to figure out.
  // kernel expects a pointer to a kernel_sigaction struct so we define that. it carries the
  // handler, the flags, the restorer and a mask.
  // a custom handler in particular requires SA_RESTORER in sa_flags, and sa_restorer pointing to
  // something that calls SYS_rt_sigreturn.
  use super::{Errno, SYS_RT_SIGACTION, asm, c_int, check_ret, naked_asm, ptr};
  pub const SIGHUP: c_int = 1;
  pub const SIGUSR1: c_int = 10;
  pub const SIGPIPE: c_int = 13;
  pub const SIGCHLD: c_int = 17;

  pub const SIG_DFL: usize = 0;
  pub const SIG_IGN: usize = 1;

  pub const SA_RESTORER: usize = 0x04000000;
  pub const SA_RESTART: usize = 0x10000000;

  // this is the return trampoline. its called by the kernel upon returning from a sigaction and
  // restores control to our program
  #[unsafe(naked)]
  unsafe extern "C" fn default_restorer() {
    naked_asm!(
      "mov rax, 15", // SYS_rt_sigreturn
      "syscall"
    );
  }

  #[repr(C)]
  pub struct KernelSigaction {
    pub sa_handler: usize,
    pub sa_flags: usize,
    pub sa_restorer: usize,
    pub sa_mask: u64,
  }

  impl KernelSigaction {
    /// Construct a generic signal action.
    #[must_use]
    pub fn new(handler: usize, flags: usize) -> Self {
      let (sa_flags, sa_restorer) = if handler == SIG_DFL || handler == SIG_IGN {
        (flags, 0)
      } else {
        (flags | SA_RESTORER, default_restorer as *const () as usize)
      };

      Self {
        sa_handler: handler,
        sa_flags,
        sa_restorer,
        sa_mask: 0,
      }
    }
  }

  /// Execute a sigaction syscall.
  ///
  /// # Safety
  ///
  /// dont worry about it
  pub unsafe fn sigaction(
    sig: i32,
    act: *const KernelSigaction,
    oldact: *mut KernelSigaction,
  ) -> Result<(), Errno> {
    let ret: isize;
    unsafe {
      asm!(
        "syscall",
        in("rax") SYS_RT_SIGACTION,
        in("rdi") sig,
        in("rsi") act,
        in("rdx") oldact,
        in("r10") size_of::<u64>(),
        lateout("rax") ret,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack)
      );
    }
    check_ret(ret).map(|_| ())
  }

  /// Set handler to `SIG_DFL` for `sig`.
  pub fn sigdfl(sig: i32) -> Result<(), Errno> {
    let act = KernelSigaction::new(SIG_DFL, SA_RESTART);
    unsafe { sigaction(sig, &raw const act, ptr::null_mut()) }
  }

  /// Set handler to `SIG_IGN` for `sig`.
  pub fn sigign(sig: i32) -> Result<(), Errno> {
    let act = KernelSigaction::new(SIG_IGN, SA_RESTART);
    unsafe { sigaction(sig, &raw const act, ptr::null_mut()) }
  }
}
