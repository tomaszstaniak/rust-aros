# Console geometry from Rust

The `TIOCGWINSZ` compatibility wrapper resolves the requested descriptor through
`__get_default_file`, including when called from a worker thread. It queries
that handle, not the calling task's `Input()` or `Output()`.

1. Try `ACTION_CONSOLE_GETGEOMETRY`, version 1: copied rows, columns and the
   pixel area occupied by complete cells, as defined in `dos/consoleinfo.h` of
   [AROS PR #1763](https://github.com/aros-development-team/AROS/pull/1763)
   (head `4fd9618699101fa6425146d7d0c0eb7767fe23cf`). That PR was closed
   without merging; consoles that do not know the packet go to step 2.
   Fixed-width local structures allow compilation with any SDK.
2. Only `DOSFALSE` with `ERROR_ACTION_NOT_KNOWN` permits the fallback:
   `XTY_GET_PRESENTATION` from the frozen Limpet v1 packet protocol. Check its
   reply magic, version, operation and known-geometry bit. This preserves
   cell dimensions on older released Limpet versions. Pixels are unknown
   there and are returned as zero.
3. Unsupported consoles return `-1`/`ENOTTY`. In particular, the wrapper no
   longer guesses that `ACTION_DISK_INFO.id_InUse` points to an `IOStdReq`.
   Some handlers use a count in that field. Old CON handlers without either
   copied-snapshot query therefore return `ENOTTY`, rather than going through
   the unsafe pointer fallback.

Malformed replies do not trigger fallback. Zero cells are invalid; dimensions
that exceed `unsigned short` produce `EOVERFLOW`. Unknown presentation bits are
ignored. Every failure leaves the caller's `winsize` untouched. Null output
produces `EFAULT`; an invalid descriptor produces `EBADF`.

## Tests

`tests/test_console_geometry.py` extracts the production function unchanged
and supply the DOS boundary on the host. They cover success, malformed sizes
and versions, zero cells, overflow, fallback after a failed query, an
unsupported console, malformed presentation replies, unknown bits, null
output, invalid descriptors and non-interactive handles. Run the host suite
with `python3 -m unittest discover -s tests -p 'test_*.py'`; some transport
tests need localhost sockets.

`tests/build-console-geometry.py OUTPUT` builds the same function into
`tests/native/console_geometry.c` against real AROS headers. Set `AROS_GCC` and
`AROS_SDK` to a matching pair. On AROS, run the probe with stdout redirected to
a file while stdin stays on the console. It checks the main task and a
pthread, invalid descriptors, null output and `NIL:`. `ENOTTY` is an expected
result on consoles that support neither query; the log says which result
occurred.
