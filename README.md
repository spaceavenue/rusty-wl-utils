# What
This is a small collection of rust-based wayland utilities.

## rustbg
Sets the wallpaper using the `wlr-layer-shell` protocol. Image loading and decoding is handled by `ffmpeg`, so you need to have it installed on your system.

CLI Options:

| Option                    | Action                                                     |
|---------------------------|------------------------------------------------------------|
| `-f / --fill`             | Center crop the wallpaper to "fill" the output.            |
| `-n / --namespace <name>` | Specify the namespace for the layer surface.               |
| `-c / --command <cmd>`    | Specify your own command for producing the raw image data. |
| `<image-path>`            | The path to the wallpaper image.                           |

Some notes about `--command <cmd>`:
- The command must write *only* the raw image data in BGRA pixel format to stdout.
- The data must be (width * height * 4) bytes large, where width and height are your output's dimensions. Fewer bytes are report an error, larger bytes are **truncated silently** and may cause corrupt output.
- For convenience, the following tokens work in the command:
  - `{w}`, `{h}`: width and height of output as seen by `rustbg`.
  - `{mode}`: either "fill" or "fit", depending on whether `-f` was provided.
  - `{path}`: the image path supplied to the daemon.

The tokens are substituted at runtime. The resulting command is passed verbatim to `sh -c`. Shell expansions work, and paths with spaces/quotes are allowed.

## rustemp
Setting the color temperature on wayland, using the wlr-gamma-control protocol. Takes only one argument: the color temperature. <- This is a lie btw it can take a lot more but i havent gotten around to adding them here yet.

## rustidle
An idle management daemon using the ext-idle-notify-v1 protocol. Reads a config file and parses the entries to create timers.

Config file entry format:
```
timeout <time in seconds> <command> # execute <command> after timeout
resume <time in seconds> <command>  # execute <command> on resume
```

Notes:
- `<command>` is passed verbatim to `sh -c`.
- You can pair a `resume` entry with a `timeout` entry by providing the same time for both.

## rust-randr
A `wlr-randr`-like utility. Just dumps output info.

# Why And How
Fun :3  
But also I kinda just went down a rabbit hole of trying to make a wallpaper daemon that consumes as little memory as possible.  

I started out by trying to call `malloc_trim(0)` to remove unused memory, to then linking with `musl` statically, to then trying to remove `core::fmt` and free myself from Rust's (excellent) formatting engine, just so I could make the binary itself as small as possible. 
I then shifted to removing any and all formatting done by Rust at `panic!` by enabling `panic-immediate-abort` and, well, immediately aborting on panic. The binary is gutted of location details and debug formatting architecture too, via `-Z location-detail=none` and `-Z fmt-debug=none`.  

The stdlib is built at compile-time and with `panic_abort` and the feature `optimize-for-size`. I then took on a major architectural shift by removing all external crates and relying only on corelib and libc, and communicating with the server only by reading from and writing to the wayland socket.

After that, I worked on completely removing libc as well, using a combination of `rustix` for libc functions and filling in the gaps with inline assembly. Thus, the binaries don't link against a C runtime at all.

Eventually, `core::fmt` was allowed back in. Mostly vibes-based change. It only adds ~1.5-2.0KiB to the binaries.

This is a personal project so don't expect stability or the best code quality :P In fact, because it doesn't use stdlib, there's a lot of unsafe Rust/handwritten assembly.

Consider using something stable and tested, with more features like [swaybg](https://github.com/swaywm/swaybg), or for a more minimal option, [wbg](https://codeberg.org/dnkl/wbg). For idle management, there's always [swayidle](https://github.com/swaywm/swayidle). For gamma management, there's [wlsunset](https://sr.ht/~kennylevinsen/wlsunset).
