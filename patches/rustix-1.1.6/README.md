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
`build.sh` points both std and the probe at this repository's libc-aros;
applications built against a shared sysroot use the sysroot's copy, which
`tools/sysroot_contract.py` ties to the same sources.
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

All three link with `-nix` (Unix path names from posixc), as the Craft
builds do. `raspi` uses `profiles/aarch64-v1-raspi-unix.json` and a compiler wrapper
that drops Clang's `--target` argument; AROS_AR defaults to the matching
`aarch64-aros-ar`. For a negative control omit the last argument and use a
fresh output directory: with stock tempfile, NamedTempFile::close fails with
EBUSY because the handle is still open.

Copy `<out>/target/<target>/release/aros-rustix-probe` to a writable
directory as `rxprobe`. In a Shell run `Stack 2000000`, then
`rxprobe [--strict --fs ram|sfs|fat] [--only CASE] [DIR]` (tests in DIR,
default the current directory) and `Echo $RC`. `rxprobe --size` prints only
the console answers (isatty, rows, columns, pixels, terminal_size); run it
before and after resizing a terminal window.

Each case runs in its own directory; a case that stops does not stop the
others. Two kinds of result are kept apart:

- regression checks, `PASS` or `FAIL`: behaviour this port guarantees on
  every target. Any `FAIL` fails the run;
- diagnostics of the platform against POSIX: `POSIX` (matches), `LIMIT
  SYSTEM` or `LIMIT PORT` (differs as recorded in `probe/src/expect.rs`;
  still a deviation, only a known one), `UNEXPECTED` (neither), `XPASS` (a
  recorded limit is gone).

`--strict --fs KIND` names the file system of DIR and also fails on
`UNEXPECTED`, `XPASS` and on a recorded limit that was not observed, so the
table must follow the system in both directions. Without `--strict`
diagnostics only report. The run ends with `RUSTIX PASS` (return code 0) or
`RUSTIX FAIL` and the failed ids (20).

Cases: basic I/O, dup, dup2, fstat, rename, unlink and their errors; a
regular file is not a terminal; access mode of a single handle; two handles
on one file in all nine read/write combinations; F_DUPFD_CLOEXEC and
F_DUPFD (flags of copy and original, minimum and lowest free number, shared
offset, EINVAL and EBADF, std's try_clone); unlink and rename of open files,
hard and soft links; NamedTempFile close, drop, reopen and detection of a
replaced file; close and drop while another handle is open; tempfile()
names; persist and persist_noclobber; create_new from four threads (exactly
one winner per name, bounded wait); remove_dir_all on a tree, with links
inside it and on a link given as the path (nothing outside may change), and
with an open file inside it (the error is reported, a retry after closing
finishes); fstat and isatty on pipe ends, sockets and the standard streams.

The probe supplies getrandom's custom backend using libc-aros getentropy.
See the [console contract](../../docs/console-geometry.md) for consoles
returning ENOTTY instead of dimensions.
