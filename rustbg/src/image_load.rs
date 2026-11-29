use core::ffi::c_char;
use core::ptr;

use rustix::fs::{Mode, OFlags, open};
use rustix::io::read;
use rustix::pipe::{PipeFlags, pipe_with};
use rustix::process::{Pid, WaitOptions, waitpid};
use rustix::stdio;
use shared::exit;
use shared::fmt_lite::StringOnStack;
use shared::signal::{SIG_DFL, SIGPIPE, signal};
use shared::syscall::{Fork, execvp, fork};
use wllib::error::SysResultExt;

use crate::error::AppError;
use crate::state::Config;

// this was a bit hard to follow so im documenting for my own reference
// we:
// 1. create a unix pipe
// 2. spawn the dump-bgra child process (fork + execvp)
// 3. connect it's write end (stdout) to the write end of the pipe
// 4. then read the raw bgra pixels from our read end, directly into the mmap_slice
fn exec_and_read<const N: usize>(
  argv: [*const c_char; N],
  buffer: &mut [u8],
) -> Result<(), AppError> {
  // create an unidirectional pipe to read data from child process
  // O_CLOEXEC closes the read/write ends in any other spawned children
  let (read_fd, write_fd) = pipe_with(PipeFlags::CLOEXEC).syserr("pipe")?;

  let fork_res = fork().syserr("fork")?;
  match fork_res {
    Fork::Child => {
      // 1. redirect stdout to the write end of the pipe
      // 2. restore default SIGPIPE handler before exec
      drop(read_fd);

      let _ = stdio::dup2_stdout(&write_fd);
      drop(write_fd);

      unsafe { signal(SIGPIPE, SIG_DFL).syserr("sigaction")? };

      // redirect stderr to /dev/null
      if let Ok(devnull) = open(c"/dev/null", OFlags::WRONLY, Mode::empty()) {
        let _ = stdio::dup2_stderr(&devnull);
        drop(devnull);
      }

      unsafe { execvp(argv[0], argv.as_ptr()) };
      // if execvp failed, kill child >:)
      exit::exit(1);
    }
    Fork::Parent(pid) => {
      // 1. close the write end in parent
      // 2. read raw bytes from the pipe directly into buffer
      drop(write_fd);

      let mut offset = 0usize;
      while offset < buffer.len() {
        let remaining = read(&read_fd, &mut buffer[offset..]).syserr("read")?;
        if remaining == 0 {
          break;
        }
        offset += remaining;
      }

      drop(read_fd);
      let pid = Pid::from_raw(pid as i32);
      waitpid(pid, WaitOptions::empty()).syserr("waitpid")?;

      if offset != buffer.len() {
        return Err(AppError::ImageDecodeError);
      }
    }
  }
  Ok(())
}

fn run_ffmpeg(
  out_width: u32,
  out_height: u32,
  buffer: &mut [u8],
  fill: bool,
  path: StringOnStack<256>,
) -> Result<(), AppError> {
  let mut filter = StringOnStack::<96>::new();

  filter
    .push("scale=")
    .push(out_width)
    .push(":")
    .push(out_height);

  match fill {
    true => {
      filter
        .push(":force_original_aspect_ratio=increase,crop=")
        .push(out_width)
        .push(":")
        .push(out_height);
    }
    false => {
      filter
        .push(":force_original_aspect_ratio=decrease,pad=")
        .push(out_width)
        .push(":")
        .push(out_height)
        .push(":(ow-iw)/2:(oh-ih)/2");
    }
  }

  // build ffmpeg argument vector
  let argv: [*const c_char; 11] = [
    c"ffmpeg".as_ptr(),
    c"-i".as_ptr(),
    path.as_ptr(),
    c"-vf".as_ptr(),
    filter.as_ptr(),
    c"-f".as_ptr(),
    c"rawvideo".as_ptr(),
    c"-pix_fmt".as_ptr(),
    c"bgra".as_ptr(),
    c"-".as_ptr(),
    ptr::null(),
  ];
  exec_and_read(argv, buffer)
}

// expand `{w}`, `{h}`, `{mode}` (fit|fill) and `{path}` (gets shell-quoted) in the command
// template. unknown `{...}` sequences are passed through so shell syntax like `${var}` or
// `{a,b}` works.
fn expand_command(template: &str, w: u32, h: u32, fill: bool, path: &str) -> StringOnStack<1024> {
  let mut out = StringOnStack::<1024>::new();
  let mut rest = template;
  while let Some(open) = rest.find('{') {
    let (before, tail) = rest.split_at_checked(open).unwrap_or((rest, ""));
    out.push(before);
    let Some(close) = tail.find('}') else {
      out.push(tail);
      return out;
    };
    let (token, after) = tail.split_at_checked(close + 1).unwrap_or((tail, ""));
    match token {
      "{w}" => out.push(w),
      "{h}" => out.push(h),
      "{mode}" => out.push(if fill { "fill" } else { "fit" }),
      "{path}" => {
        // single-quote for the shell so paths with spaces/quotes work
        out.push("'");
        let mut parts = path.split('\'');
        if let Some(first) = parts.next() {
          out.push(first);
        }
        for part in parts {
          out.push("'\\''").push(part);
        }
        out.push("'")
      }
      other => out.push(other),
    };
    rest = after;
  }
  out.push(rest);
  out
}

// run a command via `sh -c`. it must write exactly `w * h * 4` bytes of BGRA data to stdout
fn run_custom(
  out_width: u32,
  out_height: u32,
  buffer: &mut [u8],
  config: &Config,
) -> Result<(), AppError> {
  let cmd = expand_command(
    config.command.as_str(),
    out_width,
    out_height,
    config.fill,
    config.image_path.as_str(),
  );
  let argv: [*const c_char; 4] = [c"sh".as_ptr(), c"-c".as_ptr(), cmd.as_ptr(), ptr::null()];
  exec_and_read(argv, buffer)
}

pub fn load_and_scale(
  out_width: u32,
  out_height: u32,
  buffer: &mut [u8],
  config: &Config,
) -> Result<(), AppError> {
  if !config.command.is_empty() {
    return run_custom(out_width, out_height, buffer, config);
  }

  let path = config.image_path;
  let fill = config.fill;

  run_ffmpeg(out_width, out_height, buffer, fill, path)
}
