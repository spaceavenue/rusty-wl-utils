# What
This is a small collection of rust-based wayland utilities.

## smolbg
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
  - `{w}`, `{h}`: width and height of output as seen by `smolbg`.
  - `{mode}`: either "fill" or "fit", depending on whether `-f` was provided.
  - `{path}`: the image path supplied to the daemon.

The tokens are substituted at runtime. The resulting command is passed verbatim to `sh -c`. Shell expansions work, and paths with spaces/quotes are allowed.

## smolgamma
Setting the color temperature on wayland, using the wlr-gamma-control protocol. Takes only one argument: the color temperature. <- This is a lie btw it can take a lot more but i havent gotten around to adding them here yet.

## smolidle
An idle management daemon using the ext-idle-notify-v1 protocol. Reads a config file and parses the entries to create timers.

Config file entry format:
```
timeout <time in seconds> <command> # execute <command> after timeout
resume <time in seconds> <command>  # execute <command> on resume
```

Notes:
- `<command>` is passed verbatim to `sh -c`.
- You can pair a `resume` entry with a `timeout` entry by providing the same time for both.

## smolrandr
A `wlr-randr`-like utility. Just dumps output info.

# Why And How
Fun :3  
But also I kinda just went down a rabbit hole of trying to make a wallpaper daemon that consumes as little memory as possible. The concrete goal became to make the number in `btop` go the lowest it can be. Because it'd Look Nice.

## Lore

I started out by trying to call `malloc_trim(0)` to evict heap allocated pages, to then linking with `musl` statically. I then removed `core::fmt` to free myself from Rust's (excellent) formatting engine, just so I could make the binary itself as small as possible.   

I then shifted to removing panic formatting done by Rust  by enabling `panic=immediate-abort` and, well, immediately aborting on panic. The binary is gutted of location details and debug formatting architecture via `-Z location-detail=none` and `-Z fmt-debug=none`. Only the corelib is built at compile-time with `panic_abort` and `optimize-for-size`.  

I then took on a major architectural shift. External crates were removed and the binary was converted to
`#![no_std]`, relying only on corelib and libc and communicating with the server via the wayland socket by hand. The "no alloc, only stack" rule was put in soon after.

The "talk to wayland" end was soon split into [wllib](https://github.com/spaceavenue/wllib/), which allowed me use it for `smolgamma` and `smolidle`. It stayed here for some time before being made its own crate. It's a lot more mature now, have a look :)  

I introduced `rustix` into `wllib`, and then here. This was done to completely remove `libc` and not link against a C runtime at all. The gaps were filled in with inline assembly.  

Recently, `core::fmt` was allowed back in for convenience. It only adds ~1.5-2.0KiB to the binaries anyway.  

Also recently, the project was renamed to `smolwl`, with each utility sharing the `smol` prefix :3

## Success?

Well. Here's `btop` showing the three daemons running on my system:

![image](./assets/0B_screenshot.png)

So I would say it was a success :3

`btop` doesn't actually show an accurate measure at sizes these small of course. They actually take up some tens of kilobytes of space. The highest being `smolgamma` at ~60KiB

This is a personal project so don't expect stability or the best code quality :P Because it doesn't use stdlib or libc, and `rustix` doesn't cover every syscall, some are handwritten assembly. That said, I *have* been using all four without any issues for quite some time. 

Popular and well-tested alternatives, some with more features:
Wallpapers: [swaybg](https://github.com/swaywm/swaybg), or a more minimal option, [wbg](https://codeberg.org/dnkl/wbg).
Idle management: [swayidle](https://github.com/swaywm/swayidle).
Gamma management: [wlsunset](https://sr.ht/~kennylevinsen/wlsunset).
Randr-like: [wlr-randr](https://sr.ht/~emersion/wlr-randr).
