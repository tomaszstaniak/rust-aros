# std regressions

`stdreg` exercises the parts of std applications rely on: files (I/O, seek,
truncate, metadata, copy, rename, directories, canonicalize, advisory locks,
remove_dir_all), file times set on open files (after a rename, with another
file under the old name, failed and empty writes, duplicated descriptors,
closing from several threads, the end of the program, long names and deep
directories), stacks of the program's own (a call on another stack and
coroutines on a busy system), paths (std's path rules, temp_dir, canonicalize, current_dir,
current_exe and Command use names of one kind), threads (spawn and join, names, scoped threads, channels,
condition variables with and without timeout, Mutex owner relock and
try_lock, barrier, RwLock, OnceLock, thread-local destructors, sleep, park),
processes (exit status, arguments, environment, piped stdin, stdout and
stderr, a missing program, try_wait), streams (a pipe carrying more than its
buffer, lines and end of file, a broken pipe, stdout and stderr), loopback
networking (TCP transfer, read timeout, shutdown, UDP, refused connection)
and whether stdout is a terminal.

`build.sh v1|v1-dos|v11|raspi NEW_DIRECTORY` builds it against a shared
sysroot the way applications are built: std's libc is the sysroot's own
libc-aros copy. `v1-dos` is the AmigaDOS path profile, the others the Unix one
(`docs/profiles.md`).
Export `AROS_GCC`, `AROS_SDK` and `AROS_RUST_TOOLCHAIN` (a toolchain made by
`tools/common-sysroot.py`).

In a Shell: `Stack 2000000`, then
`stdreg [--tty yes|no] [--net] [--only GROUP] [--fat] [--deep] [--log FILE] [DIR]`. `--tty` states whether
stdout is a console (`yes`) or redirected (`no`); `--net` makes a missing
TCP/IP stack a failure instead of `SKIP`; `--only` runs one group (`files`,
`dates`, `paths`, `threads`, `panics`, `stacks`, `process`, `streams`, `net`); `--log` appends every line to FILE,
opening and closing it per line, so the result survives a hang; `--fat` says
that `DIR` is on a FAT volume, whose times and protection are coarser;
`--deep` adds files whose full name is longer than 1024 bytes. Never use
`--deep` on SFS: its handler builds full names in 520 bytes without a check
and crashes. The program runs itself as the child for the process cases.

`stdreg --exe` prints what `current_exe` answers and fails unless it is the
program. Try it by name, by relative and full path and through `Path`. Started
from Workbench (give it an icon of its own, then `WBRun`), the program writes
the same check to `stdreg.workbench` beside itself.

Output: `PASS`/`FAIL` per check, `LIMIT SYSTEM`/`LIMIT PORT` where a check
has a recorded deviation on that target (named in the source next to the
check; it does not fail the run, `XPASS` says it can go), `STEP` before an
operation that can block,
`NOTE` for information, `STDREG PASS` (return code 0) or `STDREG FAIL` (20).
A case running longer than two minutes is reported as `TIMEOUT`; the program
cannot end itself safely from another thread on AROS, so stop such a run from
outside.
