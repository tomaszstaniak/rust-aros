# Composing rustc flags

Cargo reads rustflags from one place and ignores the others without a
message: a `RUSTFLAGS` in the environment removes everything in
`build.rustflags`, `CARGO_ENCODED_RUSTFLAGS` removes both, and a
`target.<name>.rustflags` in a config file removes `build.rustflags`.
`tools/cargo_flags.py` is for build tools that have flags of their own next
to those of a target profile. It joins both into one list for
`CARGO_ENCODED_RUSTFLAGS`, which keeps spaces and which nothing overrides.

```python
from cargo_flags import *

profile = PROFILES['unix']
found = foreign_sources(cargo, project, os.environ, cargo_args, stem, cfgs)
flags, record = compose(profile, app_flags, found,
                        declined={'env RUSTFLAGS': 'host builds only'})
check_environment(os.environ, stem)
env = {**clean(os.environ), 'CARGO_ENCODED_RUSTFLAGS': encode(flags),
       **c_tools(stem, cc=gcc, cxx=gxx, ar=ar, cflags='...', cxxflags='...')}
```

* `stem` is the name of the target file without `.json`; `cfgs` are the lines
  of `rustc -Zunstable-options --print cfg --target FILE`.
* The profile's flags come first, then the application's in their order.
  Nothing is de-duplicated or sorted: of several `--remap-path-prefix` that
  match, rustc uses the last.
* `foreign_sources()` lists every other place Cargo would have read:
  environment variables, config files and `--config` arguments. Name each one
  in `imported` or, with a reason, in `declined`; one that is not named stops
  the build. Entries for other targets are not counted.
* The profile alone sets `aros_paths`, `-nix` and the linker. An application
  flag that does so stops the build.
* `c_tools()` derives the variables of the `cc` crate from the target name.
  `check_environment()` stops on such a variable for another AROS target: the
  `cc` crate would ignore it, and the defines in it would be missing from the
  C code without an error.
* `target_spec()` adds this machine's linker, SDK and link arguments to a
  target file and refuses one whose `-nix` does not match the profile.
* `require_link()` checks the linked program, before its symbols are
  stripped, for the start-up code the profile needs. A program it cannot
  judge stops a release build.
* `record` holds the final list, where each flag came from and what was
  declined, for the build's manifest.

Problems are reported as the exception `Refused`.
