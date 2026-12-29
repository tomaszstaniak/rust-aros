# Networking from any thread

`netthreads` checks sockets and name lookups of `std`, and with the feature
`tokio` of Tokio, on the startup thread and on others. How sockets behave
there depends on the TCP/IP stack; [docs/networking.md](../../docs/networking.md)
describes the two arrangements.

## Build

```sh
export AROS_GCC=... AROS_SDK=... AROS_RUST_TOOLCHAIN=...
./build.sh v1|v11|raspi NEW_DIRECTORY [CRATES]
```

`AROS_RUST_TOOLCHAIN` is a toolchain made by `tools/common-sysroot.py`.
`CRATES` is a directory with the sources of mio 1.2.1, socket2 0.6.5 and
tokio 1.54.1 with AROS support, as `mio-1.2.1`, `socket2-0.6.5` and
`tokio-1.54.1`; without it only `std` is tested. The mio source has to use the
`libc` crate of this repository.

## Run

```
Stack 2000000
netthreads [--log FILE] [--churn COUNT] [--leave] [HOST ...]
```

`HOST` names are looked up, and a page is fetched from each over HTTP;
without one the test stays on the loopback interface. `--churn` is the number
of threads made one after another (80). `--leave` ends the program while
other threads are still waiting on sockets; it must return to the Shell
(ABIv1; on ABIv11 programs wait for their threads, and the case is skipped).
`--log` appends every line to `FILE`.

The `limit` cases open sockets until there are no more, close them and start
again, three times, and do the same with 70 files open. Every case must leave
as many free sockets as it found; `NOTE sockets N` is the number at the start.

The `race` cases release eight threads at once from a barrier when fewer
places are left: with `socket` (200 rounds), with `accept` (60 rounds), and
with sockets made and closed all the time while some fail (`race.crowded`).
Exactly the places left may be taken, and all must be free again afterwards.
Where sockets belong to threads, `race.own` checks that each has its full
number while others are closed from elsewhere. Run them on a system with
several processors.

The first line is `MODE Shared` or `MODE PerThread`. Then come `STEP` before
and `PASS` or `FAIL` after each case, and at the end `NETTHREADS PASS`
(return code 0) or `NETTHREADS FAIL` (20).
