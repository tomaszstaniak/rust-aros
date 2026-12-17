# Experimental rustix 1.1.6 subset for AROS x86_64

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
this experiment.

## Build and run

Use Bash, jq, Git, tar, shasum and rustup with a nightly toolchain containing
the AROS std sources. Populate Cargo's offline cache for the probe lockfile
and build-std first. Export AROS_RUST_TOOLCHAIN (rustup name), AROS_GCC
(absolute compiler path) and AROS_SDK (absolute matching sysroot).
Run from this directory, choosing v1 or v11 and a new output directory.

```sh
./build.sh v1 rustix-1.1.6.crate out-v1 tempfile-3.27.0.crate
./build.sh v11 rustix-1.1.6.crate out-v11 tempfile-3.27.0.crate
```

Switch the compiler and SDK between targets. For a negative control omit
the last argument and use a fresh output directory. With stock tempfile,
NamedTempFile::close may fail with EBUSY because the handle is still live.
Other open handles, including clones, can prevent deletion even with the patch.

Copy `out-v1/target/v1/release/aros-rustix-probe` to an isolated, writable
RAM Disk directory as `rx`. In Shell enter that directory, run `Stack 2000000`,
then `rx` and `Echo $RC`. The probe supplies getrandom's custom backend
using libc-aros getentropy. It uses the current directory with -nix paths.

A failed assertion returns 20. A pass returns 0. Read any LIMIT line as a
missing capability. ABIv11 lacks fdopendir in the compatibility layer.
If TempDir::close returns ENOTSUP, the probe checks remove_dir_all directly
and removes only its own empty directory with remove_dir. Applications cannot
rely on automatic recursive cleanup there. See the [console contract](../../docs/console-geometry.md)
for consoles returning ENOTTY instead of dimensions.

Use trusted private directories only. A single rename-and-replace check
cannot establish stable file identity across handlers or concurrent access.
Mainline posixc can derive inode numbers from paths. A sequential create_new
collision test cannot prove atomic exclusion. The probe deliberately owns
both the original and the replacement file and removes both.
