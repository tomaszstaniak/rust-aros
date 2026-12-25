# Flag composition against Cargo, rustc, cc and the linker

`run.py` checks on the host that `tools/cargo_flags.py` and the tools it
drives agree. It builds the small workspace `ws/` (a program with C and C++
code, a dependency and a proc macro) with `-Zbuild-std`, logs every call of
rustc, the C compilers and the linker, and compares them with the composed
list. Nothing runs on AROS.

```sh
python3 run.py SITE.json WORK_DIRECTORY RESULTS.json [CASE_PREFIX ...]
```

`SITE.json` names a toolchain made by `tools/common-sysroot.py` and the
compilers and SDKs of the three targets:

```json
{
  "toolchain": "aros-common",
  "targets": {
    "v1":  {"cc": "/path/x86_64-aros-gcc", "cxx": "/path/x86_64-aros-g++", "ar": "/path/x86_64-aros-ar",
            "nm": "/path/x86_64-aros-nm", "strip": "/path/x86_64-aros-strip", "sdk": "/path/to/v1/Developer"},
    "v11": {"cc": "...", "cxx": "...", "ar": "...", "sdk": "..."},
    "pi":  {"cc": "/path/aarch64-aros-clang", "cxx": "/path/aarch64-aros-clang++", "ar": "...", "sdk": "..."}
  }
}
```

Cargo works offline, so `libc` and `cc` have to be in `CARGO_HOME` at the
versions of `ws/Cargo.lock` (`cargo fetch` there once). The first run copies
the toolchain's std sources to `WORK_DIRECTORY` and adds a switch to the copy
that turns off the path check of std's build script (`guard-std.py`), so both
of its checks are tested; the toolchain is not changed. All cases
take a few minutes and up to 6 GB of memory.

| Cases | What they check |
|---|---|
| `h1_` | the list reaches every target unit once, whole and in order, and no host unit; which source of rustflags wins; order of `--remap-path-prefix`; paths with spaces |
| `h2_` | `--check-cfg` for the profile's cfg |
| `h3_` | a build that bypasses the composer stops; every other source of flags is found; the profile's flags are refused elsewhere |
| `h4_` | C variables follow the target name; the target file keeps the profile's and the site's link arguments |
| `h5_` | spellings of `--config` and of the linker option, C++ variables, the linker's own arguments, a leak into a host unit, the check of the linked program |
| `aba_`, `nix_` | switching profiles with the cache kept; recognising `-nix` in a program before and after stripping |

The unit tests in `tests/test_cargo_flags.py` need neither a toolchain nor an
SDK.
