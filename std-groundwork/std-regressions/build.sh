#!/usr/bin/env bash
# Build stdreg against a shared AROS sysroot exactly as applications do:
# std's libc is the sysroot's own libc-aros copy (no libc override here).
# Targets: x86_64 ABIv1 (v1), x86_64 ABIv11 (v11), Raspberry Pi AArch64 ABIv1
# (raspi, unix profile).
set -euo pipefail
: "${AROS_GCC:?absolute path to x86_64-aros-gcc or aarch64-aros-clang}" "${AROS_SDK:?absolute SDK path}" "${AROS_RUST_TOOLCHAIN:?rustup toolchain made by tools/common-sysroot.py}"
if [[ $# != 2 || ( $1 != v1 && $1 != v11 && $1 != raspi ) ]]; then
    echo "usage: $0 v1|v11|raspi NEW_DIRECTORY" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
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
export CARGO_PROFILE_RELEASE_STRIP=none CARGO_TARGET_DIR="$PWD/target"
cargo "+$AROS_RUST_TOOLCHAIN" build --offline --locked --release \
    -Zbuild-std=std,panic_abort -Zjson-target-spec --target "$1.json"
