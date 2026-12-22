use core::ffi::c_char;
use core::ptr;

use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{MemfdFlags, Mode, OFlags, ftruncate, memfd_create, open};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, SpliceFlags, pipe_with, splice};
use rustix::process::{Pid, WaitOptions, waitpid};
use rustix::stdio;
use shared::env::get_envp;
use shared::exit;
use shared::fmt_lite::String;
use shared::signal::{SIG_DFL, SIGPIPE, signal};
use shared::syscall::{Fork, execve, fork};
use wllib::error::SysResultExt;

use crate::error::AppError;
use crate::state::Config;

const COMMAND_CAP: usize = 1024;

const FFMPEG_FIT: &str = "
  ffmpeg -i {path} -frames:v 1 \
  -vf 'scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2' \
  -f rawvideo -an -sn -pix_fmt bgra -
";

const FFMPEG_FILL: &str = "
  ffmpeg -i {path} -frames:v 1 \
  -vf \"crop='min(iw,ceil(ih*{w}/{h}))':'min(ih,ceil(iw*{h}/{w}))':exact=1,\
  scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}\" \
  -f rawvideo -an -sn -pix_fmt bgra -
";

/// get a memfd with the image data.
pub fn get_image_fd(width: u32, height: u32, config: &Config) -> Result<OwnedFd, AppError> {
  //  pool size has to fit `i32` because of `wl_shm`
  let Some(size) = width
    .checked_mul(4)
    .and_then(|stride| stride.checked_mul(height))
    .filter(|&size| size <= i32::MAX as u32)
  else {
    return Err(AppError::InvalidOutputDimension);
  };
  let size = size as usize;

  // create an anonymous, in-memory file.
  let fd = memfd_create(
    c"rustbg-wayland-shm",
    MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | MemfdFlags::NOEXEC_SEAL,
  )
  .syserr("memfd_create")?;

  // set the file's size equal to our output size
  ftruncate(&fd, size as u64).syserr("ftruncate")?;

  let out = fd.as_fd();
  let cmd = config.command;
  if !cmd.is_empty() {
    run_command(cmd, width, height, out, size, config)?;
  } else {
    let template = if config.fill { FFMPEG_FILL } else { FFMPEG_FIT };
    run_command(template, width, height, out, size, config)?;
  }

  Ok(fd)
}

// this was a bit hard to follow so im documenting for my own reference
// we:
// 1. create a unidirectional pipe to read data from child
// 2. spawn the child process (fork + execve of /bin/sh)
// 3. connect it's write end (stdout) to the write end of the pipe
// 4. read the raw bgra pixels from our read end, spliced into our output fd
fn exec_and_read<const N: usize>(
  argv: [*const c_char; N],
  out: BorrowedFd<'_>,
  size: usize,
) -> Result<(), AppError> {
  // O_CLOEXEC closes the read/write ends in any other spawned children
  let (read_fd, write_fd) = pipe_with(PipeFlags::CLOEXEC).syserr("pipe")?;

  let fork_res = fork().syserr("fork")?;
  match fork_res {
    Fork::Child => {
      drop(read_fd);
      stdio::dup2_stdout(&write_fd).syserr("dup2")?;
      drop(write_fd);

      // restore default SIGPIPE handler before exec
      unsafe { signal(SIGPIPE, SIG_DFL) }.syserr("sigaction")?;

      // redirect stderr to /dev/null
      if let Ok(devnull) = open(c"/dev/null", OFlags::WRONLY, Mode::empty()) {
        let _ = stdio::dup2_stderr(&devnull);
        drop(devnull);
      }

      let _ = unsafe { execve(c"/bin/sh".as_ptr(), argv.as_ptr(), get_envp()) };
      // if execve failed, kill child >:)
      exit::exit(1);
    }
    Fork::Parent(pid) => {
      // close our write end to so read end can receive EOF on early exit
      drop(write_fd);

      let mut offset = 0usize;
      let splice_res = loop {
        if offset == size {
          break Ok(());
        }
        match splice(
          &read_fd,
          None,
          out,
          None,
          size - offset,
          SpliceFlags::empty(),
        ) {
          Ok(0) => break Ok(()),
          Ok(moved) => offset += moved,
          Err(Errno::INTR) => continue,
          Err(e) => break Err(e),
        }
      };

      drop(read_fd);
      let status = {
        loop {
          match (|| waitpid(Pid::from_raw(pid.cast_signed()), WaitOptions::empty()))() {
            Err(Errno::INTR) => continue,
            result => break result,
          };
        }
      }
      .syserr("waitpid")?
      .and_then(|(_, status)| status.exit_status());
      splice_res.syserr("splice")?;

      if offset != size || status != Some(0) {
        return Err(AppError::ImageDecodeError);
      }
    }
  }
  Ok(())
}

// expand `{w}`, `{h}`, `{mode}` (fit|fill) and `{path}` (gets shell-quoted) in the command
// template. unknown `{...}` sequences are passed through so shell syntax like `${var}` or
// `{a,b}` works.
//
// `fmt_lite::String` truncates silently. return an error if it doesnt fit, since running a cut-off
// command is worse.
fn expand_command(
  template: &str,
  w: u32,
  h: u32,
  fill: bool,
  path: &str,
) -> Result<String<COMMAND_CAP>, AppError> {
  let mut out = String::<COMMAND_CAP>::new();
  let mut rest = template;
  while let Some(open) = rest.find('{') {
    let (before, tail) = rest.split_at_checked(open).unwrap_or((rest, ""));
    out.push_str(before);
    let Some(close) = tail.find('}') else {
      // no closing brace, the rest is copied as it is
      rest = tail;
      break;
    };
    let (token, after) = tail.split_at_checked(close + 1).unwrap_or((tail, ""));
    match token {
      "{w}" => out.push_u32(w),
      "{h}" => out.push_u32(h),
      "{mode}" => out.push_str(if fill { "fill" } else { "fit" }),
      "{path}" => {
        // single-quote for the shell so paths with spaces/quotes work
        out.push_str("'");
        let mut parts = path.split('\'');
        if let Some(first) = parts.next() {
          out.push_str(first);
        }
        for part in parts {
          out.push_str("'\\''");
          out.push_str(part);
        }
        out.push_str("'")
      }
      other => out.push_str(other),
    };
    rest = after;
  }
  out.push_str(rest);
  // full buffer means something was cut off. one byte subtracted for null
  if out.len() >= COMMAND_CAP - 1 {
    return Err(AppError::CommandTooLong);
  }
  Ok(out)
}

// run a command via `sh -c`. it must write exactly `w * h * 4` bytes of BGRA data to stdout
fn run_command(
  template: &str,
  out_width: u32,
  out_height: u32,
  out: BorrowedFd<'_>,
  size: usize,
  config: &Config,
) -> Result<(), AppError> {
  let cmd = expand_command(
    template,
    out_width,
    out_height,
    config.fill,
    config.image_path,
  )?;
  // `argv[0]` is the program's own name and execve doesn't skip it
  let argv = [c"sh".as_ptr(), c"-c".as_ptr(), cmd.as_ptr(), ptr::null()];
  exec_and_read(argv, out, size)
}
