# Experimental rustix 1.1.6 subset for AROS

The series applies to the [crates.io archive](https://crates.io/api/v1/crates/rustix/1.1.6/download)
(upstream revision `4a563ad698b2c20ff848515821023d2265a788d0`).
The build script verifies its SHA-256. The base build overrides rustix and libc. It uses stock terminal_size 0.4.3.
An optional, separate patch applies to the [tempfile 3.27.0 archive](https://crates.io/api/v1/crates/tempfile/3.27.0/download)
to close the file before deleting the name on AROS, both for explicit close
and for field destruction. Keep the
separate crate-specific patch series out of this build.

The AROS backend uses std descriptors and libc-aros. The subset includes
read, write, close, dup, dup2, fstat, rename, unlink, isatty and tcgetwinsize.
It requires std. Features such as fs and termios expose only the operations
needed here. Other feature combinations and full POSIX semantics are outside
this experiment; a missing function is a compile error, never a stub.

## Build and run

Use Bash, jq, Git, tar, shasum and rustup with a nightly toolchain containing
the AROS std sources. Populate Cargo's offline cache for the probe lockfile
and build-std first. Export AROS_RUST_TOOLCHAIN (rustup name), AROS_GCC
(absolute compiler path: x86_64-aros-gcc, or aarch64-aros-clang for the
Raspberry Pi) and AROS_SDK (absolute matching sysroot). Run from this
directory, choosing a target and a new output directory.

```sh
./build.sh v1 rustix-1.1.6.crate out-v1 tempfile-3.27.0.crate
./build.sh v11 rustix-1.1.6.crate out-v11 tempfile-3.27.0.crate
./build.sh raspi rustix-1.1.6.crate out-raspi tempfile-3.27.0.crate
```

`raspi` uses `profiles/aarch64-v1-raspi-unix.json` and a compiler wrapper
that drops Clang's `--target` argument; AROS_AR defaults to the matching
`aarch64-aros-ar`. For a negative control omit the last argument and use a
fresh output directory: with stock tempfile, NamedTempFile::close fails with
EBUSY because the handle is still open.

Copy `<out>/target/<target>/release/aros-rustix-probe` to a writable
directory as `rxprobe`. In a Shell run `Stack 2000000`, then `rxprobe` (tests
in the current directory) or `rxprobe DIR` (tests in DIR, for example a
directory on a disk volume), and `Echo $RC`. `rxprobe --size` prints only the
console answers (isatty, rows, columns, pixels, terminal_size); run it before
and after resizing a terminal window.

A failed assertion returns 20 and prints `RUSTIX FAIL`; a pass returns 0 and
prints `RUSTIX PASS`. Lines starting with `LIMIT SYSTEM` record behaviour of
the AROS C library or file system that differs from POSIX; `LIMIT PORT`
records a gap of rust-aros itself. Neither ends the run. The probe checks:

- read, write, dup, dup2 and shared offsets; fstat; rename; unlink; NOENT
  and embedded NUL errors;
- error paths: write on a read-only handle and read on a write-only handle
  must fail (POSIX: EBADF), tcgetwinsize on a file must give ENOTTY;
- NamedTempFile close, drop, reopen and detection of a replaced file;
- close and drop while another handle (reopen, try_clone) is open;
- tempfile() names left behind; persist and persist_noclobber over a new and
  an existing name; rename of a closed file over an existing name;
- create_new from four threads at once (exactly one winner per name);
- remove_dir_all on a three-level tree and TempDir::close.

The probe supplies getrandom's custom backend using libc-aros getentropy.
See the [console contract](../../docs/console-geometry.md) for consoles
returning ENOTTY instead of dimensions.
