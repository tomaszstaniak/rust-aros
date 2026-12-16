# Target profiles

`profiles/` holds the target definitions for AROS ABIv1 (mainline). The
ABIv11 definition is written by `setup.sh`; see the README.

| Profile | Use |
|---|---|
| `x86_64-v1-pc.json` | `std` on x86_64 ABIv1 as a unix target |
| `aarch64-v1-raspi-unix.json` | `std` on the Raspberry Pi as a unix target |
| `aarch64-v1-raspi.json` | Raspberry Pi with the imported AArch64 PAL and its C bridge |

## Building with a profile

A profile needs the `std` sysroot made by
`std-groundwork/std-patch/make-std-toolchain.sh` and a C toolchain and SDK
from the same AROS build. `acceptance/README.md` shows the full commands
for each profile; `std-groundwork/std-patch/README.md` describes the sysroot
and the known gaps of `std`.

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

## Stock compiler profile

`profiles/mainline-official`, `patches/mainline-official` and the matching
tools in `tests/mainline-official` integrate the stock mainline compiler and
SDK. They build and link; programs built this way have not been run on AROS.
The official-profile tests need a prepared source tree in
`AROS_OFFICIAL_SOURCE`.

## Limitations

- Tokio networking has only been tested in the ports that use it (`ports/`);
  a working runtime, timers or stdio do not mean sockets work.
- Forced process termination is not supported.
- Creating the first TLS key inside a destructor is not supported.
- `home_dir` uses a nonempty `HOME` only, without a user-database fallback.

## Host tests

```sh
python3 -m unittest discover -s tests -v
cargo test --manifest-path acceptance/Cargo.toml
```
