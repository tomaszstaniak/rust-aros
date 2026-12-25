#!/usr/bin/env bash
# Build stdreg against a shared AROS sysroot exactly as applications do:
# std's libc is the sysroot's own libc-aros copy (no libc override here).
# Targets: x86_64 ABIv1 (v1), x86_64 ABIv11 (v11), Raspberry Pi AArch64 ABIv1
# (raspi, unix profile). AROS_PANIC=unwind builds it with unwinding panics
# (AROS_UNWINDER: see tools/aros-cargo.py).
set -euo pipefail
: "${AROS_GCC:?absolute path to x86_64-aros-gcc or aarch64-aros-clang}" "${AROS_SDK:?absolute SDK path}" "${AROS_RUST_TOOLCHAIN:?rustup toolchain made by tools/common-sysroot.py}"
if [[ $# != 2 || ( $1 != v1 && $1 != v1-dos && $1 != v11 && $1 != raspi ) ]]; then
    echo "usage: $0 v1|v1-dos|v11|raspi NEW_DIRECTORY" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
mkdir "$2"
cp -R "$here/Cargo.toml" "$here/Cargo.lock" "$here/src" "$2/"
cd "$2"
case $1 in
v1) profile=x86_64-v1-pc ;;
v1-dos) profile=x86_64-v1-pc-dos ;;
v11) profile=x86_64-v11 ;;
raspi) profile=aarch64-v1-raspi-unix ;;
esac
aros_cargo() {
    python3 "$repo/tools/aros-cargo.py" "$profile" --toolchain "$AROS_RUST_TOOLCHAIN" --cc "$AROS_GCC" \
        ${AROS_AR:+--ar "$AROS_AR"} --panic "${AROS_PANIC:-abort}" ${AROS_UNWINDER:+--unwinder "$AROS_UNWINDER"} --sdk "$AROS_SDK" --out "$PWD" "$@"
}
export CARGO_PROFILE_RELEASE_STRIP=none CARGO_TARGET_DIR="$PWD/target"
aros_cargo -- build --offline --locked --release
