# Networking

`std::net` and crates above it work on every thread, including name lookups.
What another thread may do with a socket depends on the TCP/IP stack, and
`libc-aros` finds that out at run time.

| | One library base for the program | One library base per thread |
|---|---|---|
| Where | mainline (ABIv1) AROSTCP since 6 November 2026 | older mainline stacks and ABIv11 |
| Creating sockets, connecting, resolving names | any thread | any thread |
| Using a socket on another thread | works | fails with `ENOTSUP` (`ErrorKind::Unsupported`) |
| Dropping a socket on another thread | closes it at once | closes it at the owner's next socket call or when the owner ends |
| Sockets left open by a thread that ends | stay open | are closed |
| Limit | 64 sockets in the program, however many files are open | 64 sockets per thread, 32 on ABIv11 |
| Tokio | `current_thread` and `multi_thread` | `current_thread`, with the runtime and all its sockets on one thread |

`bsdsocket.library` was made to be opened by each task for itself. Newer
stacks let a program share one base (`SBTC_CAN_SHARE_LIBRARY_BASES`) and
report errors through a hook, on the task that made the call. With such a
stack a Rust socket is what its `Send` and `Sync` say. With the others the
types still allow a move to another thread, and the call there reports the
error above.

`ReleaseSocket` and `ObtainSocket` can hand a socket to another base, but only
if the owner takes part. They are not used behind `std`'s back.

Details:

* The limit holds also when several threads ask for the last places at once,
  by `socket` or `accept`. One without a place gets `EMFILE`, and a refused
  connection stays in the queue. A thread waiting in `accept` holds the place
  of the socket it will get.
* Names are resolved with `gethostbyname` in a library base of the lookup's
  own, so lookups on several threads do not disturb each other. Answers are
  IPv4 addresses, all that the name has.
* Without a stack, socket calls fail with `ENETDOWN`; the program starts all
  the same.
* `poll` takes sockets, or one console or file handle, not both.
* mio's waker on AROS is noticed between waits of up to 50 ms, so waking a
  Tokio I/O driver from another thread can take that long.
* A thread that waits on a socket when `main` returns is ended with the
  program on ABIv1. On ABIv11 the program waits for all its threads first,
  whatever they are doing, so end them before `main` returns.

* HTTPS works through reqwest with rustls and aws-lc: certificates, names,
  dates and TLS versions are checked.

`std-groundwork/net-threads` tests sockets, `std-groundwork/https-reqwest`
tests HTTPS.
