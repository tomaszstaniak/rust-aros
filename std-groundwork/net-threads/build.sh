#!/usr/bin/env bash
# Build netthreads against a shared AROS sysroot. With CRATES, a directory
# holding mio-1.2.1, socket2-0.6.5 and tokio-1.54.1 prepared for AROS (see
# README.md), the Tokio cases are included.
set -euo pipefail
: "${AROS_GCC:?absolute path to x86_64-aros-gcc or aarch64-aros-clang}" "${AROS_SDK:?absolute SDK path}" "${AROS_RUST_TOOLCHAIN:?rustup toolchain made by tools/common-sysroot.py}"
if [[ $# -lt 2 || $# -gt 3 || ( $1 != v1 && $1 != v11 && $1 != raspi ) ]]; then
    echo "usage: $0 v1|v11|raspi NEW_DIRECTORY [CRATES]" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
crates=${3:+$(cd "$3" && pwd)}
mkdir "$2"
cp -R "$here/Cargo.toml" "$here/Cargo.lock" "$here/src" "$2/"
cd "$2"
if [[ $1 == v1 ]]; then
    jq --arg gcc "$AROS_GCC" --arg s "--sysroot=$AROS_SDK" \
        '.linker=$gcc | .["pre-link-args"]["gnu-cc"]=[$s,"-nix"] | .["late-link-args"]={"gnu-cc":["-lpthread"]}' \
        "$repo/profiles/x86_64-v1-pc.json" >v1.json
elif [[ $1 == raspi ]]; then
    printf '#!/bin/sh\nfor a do shift; case "$a" in --target=*) ;; *) set -- "$@" "$a" ;; esac; done\nexec "%s" "$@"\n' "$AROS_GCC" >aarch64-cc
    chmod +x aarch64-cc
    jq --arg cc "$PWD/aarch64-cc" --arg s "--sysroot=$AROS_SDK" \
        '.linker=$cc | .["pre-link-args"]["gnu-cc"]=[$s,"-nix"] | .["late-link-args"]={"gnu-cc":["-lpthread"]}' \
        "$repo/profiles/aarch64-v1-raspi-unix.json" >raspi.json
    export AROS_AR="${AROS_AR:-${AROS_GCC%clang}ar}"
else
    sed 's/@AROS_EXTRA_LIBS@//g' "$repo/x86_64-aros.json.in" |
        jq --arg gcc "$AROS_GCC" --arg s "--sysroot=$AROS_SDK" \
            '.linker=$gcc | .["pre-link-args"]["gnu-cc"]=[$s,"-nix"]' >v11.json
fi
options=(--offline)
if [[ -n $crates ]]; then
    python3 "$repo/tools/libc-dual.py" "$repo/std-groundwork/libc-aros" libc-dual
    { echo '[patch.crates-io]'
      echo "libc = { path = \"$PWD/libc-dual\" }"
      for c in mio-1.2.1 socket2-0.6.5 tokio-1.54.1; do echo "${c%-*} = { path = \"$crates/$c\" }"; done
    } >crates.toml
    options+=(--config crates.toml --features tokio)
    # Cargo keeps a locked registry version instead of the patched copy.
    cargo "+$AROS_RUST_TOOLCHAIN" update --offline --config crates.toml -p libc -p mio -p socket2 -p tokio
    for c in libc mio socket2 tokio; do
        cargo "+$AROS_RUST_TOOLCHAIN" tree "${options[@]}" --target all --prefix none -i "$c" | head -1 | grep -q "$PWD\|$crates" ||
            { echo "$c is not the prepared copy" >&2; exit 1; }
    done
else
    options+=(--locked)
fi
export CARGO_PROFILE_RELEASE_STRIP=none CARGO_TARGET_DIR="$PWD/target"
cargo "+$AROS_RUST_TOOLCHAIN" build "${options[@]}" --release \
    -Zbuild-std=std,panic_abort -Zjson-target-spec --target "$1.json"
