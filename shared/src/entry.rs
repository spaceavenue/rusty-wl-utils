use core::arch::global_asm;
use core::ffi::c_char;

use crate::env::set_envp;

global_asm!(
  "
  .text
  .global _start
  _start:
    xor rbp, rbp
    pop rdi
    mov rsi, rsp
    and rsp, -16
    call {entry}
    mov rdi, rax
    mov rax, 231
    syscall
  ", entry = sym rust_entry
);

extern "C" fn rust_entry(argc: isize, argv: *const *const c_char) -> core::ffi::c_int {
  if argc >= 0 && !argv.is_null() {
    let argc = argc.cast_unsigned();
    unsafe { crate::cli::init(argc, argv) };
    unsafe { set_envp(argv.add(argc + 1)) };
  }
  unsafe { main() }
}

unsafe extern "C" {
  fn main() -> core::ffi::c_int;
}
