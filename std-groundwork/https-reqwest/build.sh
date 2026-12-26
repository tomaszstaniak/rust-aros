#!/usr/bin/env bash
# Build httpsreg against a shared AROS sysroot. CRATES holds the crates that
# need changes for AROS, one directory NAME-VERSION each (see README.md).
set -euo pipefail
: "${AROS_GCC:?absolute path to x86_64-aros-gcc or aarch64-aros-clang}" "${AROS_SDK:?absolute SDK path}" "${AROS_RUST_TOOLCHAIN:?rustup toolchain made by tools/common-sysroot.py}"
if [[ $# != 3 || ( $1 != v1 && $1 != v1-dos && $1 != raspi ) ]]; then
    echo "usage: $0 v1|v1-dos|raspi NEW_DIRECTORY CRATES" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
crates=$(cd "$3" && pwd)
mkdir "$2"
cp -R "$here/Cargo.toml" "$here/Cargo.lock" "$here/build.rs" "$here/src" "$2/"
cd "$2"
case $1 in
v1) profile=x86_64-v1-pc ;;
v1-dos) profile=x86_64-v1-pc-dos ;;
raspi) profile=aarch64-v1-raspi-unix ;;
esac
python3 "$repo/tools/libc-dual.py" "$repo/std-groundwork/libc-aros" libc-dual
packages=(-p libc)
{ echo '[patch.crates-io]'
  echo "libc = { path = \"$PWD/libc-dual\" }"
  for c in "$crates"/*-*; do
      name=$(basename "$c"); version=${name##*-}; name=${name%-*}
      echo "$name-${version//./-} = { package = \"$name\", path = \"$c\" }"
  done
} >crates.toml
for c in "$crates"/*-*; do
    name=$(basename "$c"); version=${name##*-}; name=${name%-*}
    series=${version%.*}; [[ $version == 0.* ]] || series=${version%%.*}
    locked=$(grep -A1 "^name = \"$name\"\$" Cargo.lock | sed -n "s/^version = \"\($series\..*\)\"/\1/p")
    [[ -n $locked ]] || { echo "$name $version: no such series in the lock file" >&2; exit 1; }
    packages+=(-p "$name@$locked")
done
# Cargo keeps a locked registry version instead of the patched copy.
cargo "+$AROS_RUST_TOOLCHAIN" update --offline --config crates.toml "${packages[@]}"
if grep -q 'was not used' <(cargo "+$AROS_RUST_TOOLCHAIN" tree --offline --config crates.toml 2>&1); then
    echo "a crate in $crates is not the version the lock file has" >&2
    exit 1
fi
# aws-lc without its socket BIO; the AROS compiler does not know -pthread, and
# next to the profile's own code model -fPIC defines __PIC__ twice.
arm=
# No sys/auxv.h to ask for more; every Raspberry Pi with AArch64 has NEON.
[[ $1 != raspi ]] || arm="-DOPENSSL_STATIC_ARMCAP -DOPENSSL_STATIC_ARMCAP_NEON"
cat >cc <<EOF
#!/bin/sh
for a do shift; case "\$a" in -pthread|-fPIC) ;; *) set -- "\$@" "\$a" ;; esac; done
exec "$AROS_GCC" -DOPENSSL_NO_SOCK -D_GNU_SOURCE $arm "\$@"
EOF
chmod +x cc
export CARGO_PROFILE_RELEASE_STRIP=none CARGO_TARGET_DIR="$PWD/target"
python3 "$repo/tools/aros-cargo.py" "$profile" --toolchain "$AROS_RUST_TOOLCHAIN" --cc "$PWD/cc" \
    --ar "${AROS_AR:-${AROS_GCC%-*}-ar}" --sdk "$AROS_SDK" --out "$PWD" -- build --offline --config crates.toml --release
