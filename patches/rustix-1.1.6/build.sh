#!/usr/bin/env bash
# Build the isolated consumer probe in a fresh directory: x86_64 ABIv1 (v1),
# x86_64 ABIv11 (v11) or Raspberry Pi AArch64 ABIv1 (raspi, unix profile).
set -euo pipefail
: "${AROS_GCC:?absolute path to x86_64-aros-gcc or aarch64-aros-clang}" "${AROS_SDK:?absolute SDK path}" "${AROS_RUST_TOOLCHAIN:?rustup toolchain with AROS std sources}"
if [[ ( $# != 3 && $# != 4 ) || ( $1 != v1 && $1 != v11 && $1 != raspi ) ]]; then
    echo "usage: $0 v1|v11|raspi rustix-1.1.6.crate NEW_DIRECTORY [tempfile-3.27.0.crate]" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
mkdir "$3"
cp "$2" "$3/source.crate"
if [[ $# == 4 ]]; then cp "$4" "$3/tempfile.crate"; fi
cd "$3"
echo 'e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa  source.crate' | shasum -a 256 -c -
mkdir rustix
tar -xf source.crate -C rustix --strip-components=1
(
    cd rustix
    git init -q
    while read -r patch; do
        git apply --check "$here/$patch"
        git apply "$here/$patch"
    done < "$here/series"
)
cp -R "$here/probe/." .
if [[ $# == 4 ]]; then
    echo '32497e9a4c7b38532efcdebeef879707aa9f794296a4f0244f6f69e9bc8574bd  tempfile.crate' | shasum -a 256 -c -
    mkdir tempfile
    tar -xf tempfile.crate -C tempfile --strip-components=1
    (
        cd tempfile
        git init -q
        git apply --check "$here/tempfile-close.patch"
        git apply "$here/tempfile-close.patch"
    )
    echo 'tempfile = { path = "tempfile" }' >>Cargo.toml
    # The same pinned package is now a path dependency.
    sed '/^name = "tempfile"$/,/^dependencies = /{ /^source = /d; /^checksum = /d; }' Cargo.lock >patched.lock
    mv patched.lock Cargo.lock
fi
if [[ $1 == v1 ]]; then
    jq --arg gcc "$AROS_GCC" --arg s "--sysroot=$AROS_SDK" \
        '.linker=$gcc | .["pre-link-args"]["gnu-cc"]=[$s,"-nix"] | .["late-link-args"]={"gnu-cc":["-lpthread"]}' \
        "$repo/profiles/x86_64-v1-pc.json" >v1.json
elif [[ $1 == raspi ]]; then
    # cc-rs and the linker get Clang's --target from the Rust target; its
    # "abiv1" environment is unknown to Clang, and the SDK driver already
    # selects the target. The wrapper drops that argument.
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
export CARGO_PROFILE_RELEASE_STRIP=none RUSTFLAGS='--check-cfg=cfg(target_abi,values("abiv1")) --cfg getrandom_backend="custom"'
export CARGO_TARGET_DIR="$PWD/target"
cargo "+$AROS_RUST_TOOLCHAIN" build --offline --locked --release \
    --config "patch.crates-io.libc.path=\"$repo/std-groundwork/libc-aros\"" \
    -Zbuild-std=std,panic_abort -Zjson-target-spec --target "$1.json"
