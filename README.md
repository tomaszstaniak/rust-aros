# Rust for AROS

Write AROS programs in Rust. This repository contains what is needed to build
a Rust program on a PC or Mac and run it on AROS: target definitions, a small
runtime crate, a project template, a graphical example, a patched `std`, and a
helper that deploys straight into AROS running in QEMU.

![The plasma example running on AROS](screenshot.png)

**Two ways to use it.** The `no_std` path (the runtime crate, template and
example below) is the simpler one: `core` and `alloc`, `no_std` crates from
crates.io, and the AROS API through `extern "C"`.

The **`std` path** uses a toolchain that
`std-groundwork/std-patch/make-std-toolchain.sh` creates. With it an ordinary
Rust program (`std::fs`, `std::thread`, `std::net`, `std::process`,
`HashMap`) and crates such as `serde`, `serde_json`, `anyhow`, ripgrep and
tokio build for AROS; `docs/networking.md` says what sockets can do on which
stack. Known gaps are listed in
`std-groundwork/std-patch/README.md`; read *Limitations* below before you
plan a project around either path.

## Targets

| Target | Target definition |
|---|---|
| AROS x86_64 ABIv11 | `no_std`: `x86_64-aros.json`, written by `setup.sh`; `std`: `profiles/x86_64-v11.json` |
| AROS x86_64 ABIv1 (mainline) | `no_std`: `x86_64-aros.json` from `setup.sh` with a mainline SDK; `std`: `profiles/x86_64-v1-pc.json`, or `x86_64-v1-pc-dos.json` for AmigaDOS path names |
| AROS Raspberry Pi AArch64 ABIv1 | `profiles/aarch64-v1-raspi-unix.json`; `profiles/aarch64-v1-raspi.json` with the imported AArch64 PAL |

The compiler, the SDK and the linker named in a target definition must come
from the same AROS build; `TARGET-NOTES.md` explains why and what differs
between the SDKs.

## Requirements

* An AROS SDK and cross toolchain for the target (`x86_64-aros-gcc`, or
  `aarch64-aros-clang` for the Raspberry Pi).
* The pinned Rust nightly with the sources:
  `rustup toolchain install nightly-2026-11-07 --profile minimal --component rust-src`
  Nightly is required because custom target files and `-Z build-std` are not
  stable features.

## Quick start

This builds the `no_std` template for x86_64. For `std` and for the
Raspberry Pi, see `docs/profiles.md` and `std-groundwork/std-patch/README.md`.

```sh
./setup.sh                    # finds your toolchain, writes x86_64-aros.json
cd template
cargo +nightly-2026-11-07 build --release
```

`setup.sh` looks for `x86_64-aros-gcc` on your `PATH` and for the SDK beside
it. If it guesses wrong, tell it:

```sh
AROS_GCC=/path/to/x86_64-aros-gcc AROS_SDK=/path/to/sdk ./setup.sh
```

For a compiler wrapper or a non-GCC driver, also set `AROS_AR` to the matching
archiver. `setup.sh` records all three paths for the C glue build scripts. For a
GCC driver, the default archiver is the same path with only its final `gcc`
suffix replaced by `ar`.

The result, `target/x86_64-aros/release/hello-aros`, is an ordinary AROS
executable: copy it to your AROS machine and run it from a Shell.

### Optional: `cargo run` straight into QEMU

If you develop against AROS running in QEMU, `cargo run` can build, deploy and
start the program for you:

```sh
cd examples/plasma
cargo +nightly-2026-11-07 run --release
```

This uses `tools/aros-qemu-run.py`, which publishes the binary on a small ISO,
swaps it into the machine's CD drive and types the command into an open Shell.
It needs QEMU started with a monitor socket, a QMP socket and a CD drive:

```
-monitor unix:/tmp/aros-monitor.sock,server,nowait
-qmp     unix:/tmp/aros-qmp.sock,server,nowait
-drive   if=ide,index=2,media=cdrom
```

and an AmigaShell window open and focused in the guest.

One trap worth knowing if you copy `.cargo/config.toml` into a project of your
own: `include` is resolved relative to the **`.cargo/` directory**, while
`build.target` and `runner` are resolved relative to the directory you run
cargo from. They therefore need different numbers of `../`. Socket paths, the
drive id and the volume name can be overridden with environment variables;
see the top of the script. It needs nothing but Python 3 and an ISO builder
(`hdiutil`, `xorriso`, `genisoimage` or `mkisofs`).

The helper brings back a screenshot of the guest, not the program's text
output. For text, have the program write to a disk image you read after QEMU
stops. Do not write to a QEMU vvfat drive from inside the guest: it
looks like it works and produces a corrupt file.

## What is in the box

| Path | What it is |
|---|---|
| `setup.sh` | Detects your toolchain and writes the target definition. |
| `x86_64-aros.json.in` | Target definition template; see `TARGET-NOTES.md`. |
| `limpet/` | Presentation capabilities, colours, titles and output for std/no_std. |
| `aros/` | The runtime crate: allocator, `println!`, panic handler, bindings. |
| `template/` | A minimal project to copy for your own program. |
| `examples/plasma/` | A graphical SDL2 example. |
| `tools/aros-qemu-run.py` | `cargo run` helper for a QEMU-hosted AROS. |
| `tools/aros-cargo.py` | Builds a `std` program for a target profile (`docs/profiles.md`). |
| `tools/cargo_flags.py` | Joins the rustc flags of a target profile and of an application (`docs/cargo-flags.md`). |
| `profiles/` | Target definitions for `std` programs (`docs/profiles.md`). |
| `std-groundwork/` | The patched `std` (`std-patch/`), the AROS `libc` crate (`libc-aros/`) and their test programs. |
| `patches/` | Patches that let common crates (mio, socket2, getrandom, tempfile, ...) build for AROS. |
| `ports/` | AROS parts of larger consumers: async networking, mmap, a language server. |
| `acceptance/`, `tools/` | Builders for the C, no_std and std test programs of each profile (`acceptance/README.md`). |

## Writing a program

```rust
#![no_std]
#![no_main]

extern crate alloc;
use aros::{aros_main, println};

fn run() {
    println!("hello from Rust on AROS");
}

aros_main!(run);
```

The SDK's C startup still runs the process; `aros_main!` exposes your function
to it. The `aros` crate installs the allocator and the panic handler, so
nothing else is needed.

Memory from exec.library comes with its pairing rule enforced by the compiler:

```rust
let mut buf = aros::exec::Mem::new(1024).unwrap();
buf[0] = 42;
// FreeMem happens on drop, with the size it was allocated with
```

## Limitations

* **`std` is experimental.** Not every API or crate works; the gaps are listed
  in `std-groundwork/std-patch/README.md`.
* **Nightly only**, and nightly moves; a future release may need the target
  file adjusted.
* **Safety stops at the API boundary.** Calls into AROS are `unsafe` FFI like
  any other C interface, and AROS shares one address space between all tasks.
  Rust protects the logic you write, not the system you call.
* **`panic = abort` by default.** A panic prints and exits. Unwinding is
  available on x86_64, see "Panics" in `docs/profiles.md`.
* **Do not `strip` the executable.** A full strip leaves an AROS binary whose
  relocations the loader silently skips, and it crashes before `main`. Use
  `--strip-unneeded --remove-section .comment` if you must; the saving is
  small because the relocations need the symbols.
* **Console encoding depends on the handler.** Stock CON: and UTF-8-capable
  Limpet differ. See `limpet/` for capability-aware output.
* Binaries are larger than the C equivalent, and they cannot be fully
  stripped, so expect a few hundred kilobytes for a small program.

## `std` — experimental, but working

`std-groundwork/` contains a patched `std` for AROS and the `libc` crate it
stands on. With the toolchain that `std-patch/make-std-toolchain.sh`
creates, an ordinary Rust program — `std::fs`, `std::thread`, `std::net`,
`std::process`, `HashMap`, and crates such as `serde` and `anyhow` straight
from crates.io — builds and runs on AROS. See `std-groundwork/std-patch/README.md`
for setup and the list of known gaps. The `no_std` path described above
remains the simpler, more robust option for now.

## Prior art and credit

James Knipping ported the Zed editor and the ferail file manager to **AROS
aarch64**, which is what showed that Rust on AROS was possible at all; those
ran under AROS hosted on Apple Silicon. His Rust PAL is public at
[jonx/rust-aros](https://github.com/jonx/rust-aros). The original x86_64
package was developed independently; the common sysroot now imports his ARM
implementation with explicit CPU, ABI and SDK profiles.

## License

MIT — see `LICENSE`.
