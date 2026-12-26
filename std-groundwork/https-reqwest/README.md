# HTTPS through reqwest

`httpsreg` checks reqwest with rustls and aws-lc on AROS: good and bad
certificates, TLS errors, broken connections and the recovery after them.
`Cargo.lock` has the versions Zed uses.

## Build

```sh
export AROS_GCC=... AROS_SDK=... AROS_RUST_TOOLCHAIN=...
./build.sh v1|v1-dos|raspi NEW_DIRECTORY CRATES
```

`AROS_RUST_TOOLCHAIN` is a toolchain made by `tools/common-sysroot.py`.
`CRATES` is a directory with the crates that have AROS support, each as
`NAME-VERSION`: mio, socket2, tokio, hyper-util, url, openssl-probe,
aws-lc-sys, ring and getrandom (0.2, 0.3 and 0.4). The other crates have to be
in Cargo's cache, because the build is offline.

The compiler wrapper made by `build.sh` drops `-pthread`, which the AROS
compiler does not know, and `-fPIC`. It builds aws-lc without its socket code.
`build.rs` defines five functions that aws-lc refers to weakly, because the
AROS linker refuses undefined weak symbols.

## Run

On the host, with OpenSSL 3.4 or later:

```sh
python3 server.py NEW_DIRECTORY
```

It makes a test CA and certificates, then serves on ports 9440 to 9448 and
9451 of 127.0.0.1 until it is stopped. Join `NEW_DIRECTORY/ca.pem` to the
system's CA bundle for the machine under test. In a Shell there:

```
Stack 2000000
httpsreg HOST_ADDRESS CA_FILE [URL ...]
```

`HOST_ADDRESS` is the address of the host as the machine sees it (10.0.2.2
with QEMU's user network), and each `URL` is a public page to fetch as well.
The output is `PASS` or `FAIL` per case, then `HTTPSREG PASS` (return code 0)
or `HTTPSREG FAIL` (20).

Checked: a valid certificate and a public one, reuse of a connection, a body
of 8 MB and twelve requests at once. Refused with an error: an unknown CA, an
expired certificate, a wrong name, a self-signed certificate, an old TLS
version, a server without TLS, and connections that are refused, silent,
stalled or cut. A good request follows the faulty ones.
