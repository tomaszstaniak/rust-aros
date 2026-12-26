# Target profiles

`profiles/` holds the target definitions for programs with `std`. The
`no_std` definition is written by `setup.sh`; see the README.

| Profile | Target | Path names |
|---|---|---|
| `x86_64-v1-pc` | x86_64 ABIv1 | Unix |
| `x86_64-v1-pc-dos` | x86_64 ABIv1 | AmigaDOS |
| `x86_64-v11` | x86_64 ABIv11 | Unix |
| `aarch64-v1-raspi-unix` | Raspberry Pi AArch64 ABIv1 | Unix |
| `aarch64-v1-raspi` | Raspberry Pi with the imported AArch64 PAL and its C bridge | the PAL's own |

## Path names

Two things decide how a program sees path names, and they must agree: the
rules of `std::path`, and whether the C library translates names (`-nix` at
the link). A path profile fixes both.

| | Unix | AmigaDOS |
|---|---|---|
| `Path` rules | `/RAM/dir/x` is absolute | `RAM:dir/x` is absolute |
| Names from `current_dir`, `canonicalize` | `/RAM/dir/x` | `RAM:dir/x` |
| `temp_dir` without `TMPDIR` | `/T` | `T:` |
| Link option | `-nix` | none |
| `cfg` for crates | `aros_paths = "unix"` | `aros_paths = "dos"` |

Use the Unix profile for ported programs that build paths by hand, join with
`/` or test for a leading `/`. Use the AmigaDOS profile when users type and
read AROS names and the program handles volumes itself. In the Unix profile a
name typed as `RAM:dir/x` still opens, but `is_absolute()` is false for it.

`std::process::Command` accepts names of the program's own profile, for the
program and for `current_dir`.

The profile is separate from the ABI. Crates that depend on the form of names
should test `aros_paths`, not `target_abi`.

A build whose flag and target file disagree stops in `std`'s build script,
and so does one without the flag. Each profile has its own target name and
therefore its own directory below Cargo's target directory.

## Building with a profile

A profile needs the sysroot made by `tools/common-sysroot.py` and a C
toolchain and SDK from the same AROS build:

```sh
python3 tools/aros-cargo.py x86_64-v1-pc --toolchain my-aros-toolchain \
    --cc /path/to/x86_64-aros-gcc --sdk /path/to/Developer --out build/aros \
    -- build --release
python3 tools/aros-cargo.py x86_64-v1-pc --nm /path/to/x86_64-aros-nm --check PROGRAM
```

The first command writes the target file for this machine, composes the rustc
flags and runs cargo; `--flag` adds the application's own rustc arguments
(`cargo-flags.md`). The second checks that a program was linked for the
profile; run it before symbols are stripped. Build systems that call cargo
themselves can use `tools/cargo_flags.py`.

A sysroot made by `make-std-toolchain.sh` alone has Unix path rules only and
no profile check; link its programs with `-nix`.

## Unix std on AArch64

`aarch64-v1-raspi-unix` is the AArch64 counterpart of `x86_64-v1-pc`:
`target-family = unix`, `target_abi = abiv1`, std's unix paths over posixc and
the same `libc-aros` bindings. Programs written for `cfg(unix)` (command-line
tools and their crates) build for the Raspberry Pi the way they do for PC. The
older `aarch64-v1-raspi` profile keeps the imported PAL and its C bridge; the
common sysroot serves both and selects the PAL only when the target is not
unix.

The mainline C headers of both architectures are identical except for
`pthread_mutex_t`, `pthread_cond_t` and `pthread_rwlock_t` (136, 152 and 120
bytes on AArch64). The native Pi toolchain has no unwinder library:
`libc-aros` supplies weak entry points that report an empty stack, so a panic
aborts without a backtrace. C build scripts that derive a Clang `--target`
from the Rust target get an `abiv1` environment Clang does not know; the
driver wrapper already selects the target, so drop that argument in a
compiler wrapper.

## Panics

Programs abort on a panic unless they are built with
`aros-cargo.py --panic unwind`, which rebuilds std for unwinding.

| Target | Unwinding |
|---|---|
| x86_64 ABIv11 | works |
| x86_64 ABIv1 | with a GCC from AROS commit 52bab89955 (13 September 2026) or later; older ones need a repaired `unwind-dw2.o` given with `--unwinder` |
| AArch64 ABIv1 | not available: the toolchain has no unwinder |

The tool refuses to build where unwinding would end the program.

## Stock compiler profile

`profiles/mainline-official`, `patches/mainline-official` and the matching
tools in `tests/mainline-official` integrate the stock mainline compiler and
SDK. They build and link; programs built this way have not been run on AROS.
The official-profile tests need a prepared source tree in
`AROS_OFFICIAL_SOURCE`.

## Limitations

- `aarch64-v1-raspi` stays for programs that already use it; new ones take
  `aarch64-v1-raspi-unix`. The C bridge of the imported PAL needs the patch in
  `patches/aarch64-bridge` with SDKs since November 2026, whose
  `pthread_attr_t` is larger; `tools/build-acceptance.py` applies it.
- Which threads may use a socket depends on the TCP/IP stack; see
  `networking.md`.
- Forced process termination is not supported.
- Creating the first TLS key inside a destructor is not supported.
- `home_dir` uses a nonempty `HOME` only, without a user-database fallback.
- Files have one time, the time of modification. A request to set only the
  access time is refused, and so is a time before 1978. FAT stores times in
  steps of two seconds.
- AROS stamps a changed file when it is closed. A time set on an open file is
  therefore set once more after the last of its descriptors is closed. If that
  fails, `close` reports it; dropping a `File` hides the error, as on every
  system.
- FAT makes a file read-only only when it is protected from writing and from
  deletion. `set_permissions` with read-only succeeds there without effect.
- On ABIv11, a FAT volume still reports the old length right after
  `File::set_len` on an open file, and appending does not change a file's
  time.

## Host tests

```sh
python3 -m unittest discover -s tests -v
cargo test --manifest-path acceptance/Cargo.toml
```
