#!/bin/sh
# Build what the playground page loads, in public/os: the SDK, the system and an
# image with bash, our coreutils and a Go program. Run it with `tsr site-os`.
# --if-missing does nothing if they were built before.
set -eu
cd "$(dirname "$0")/../.."
out=website/public/os
[ "${1:-}" != --if-missing ] || [ ! -e $out/image/index.bin ] || exit 0
docker image inspect workeros-test-tools >/dev/null 2>&1 || docker build -q -t workeros-test-tools tests/toolchain
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

packages/workeros/build.sh &
root=$dir/root
tests/guest/root.sh "$root"
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -trimpath -ldflags=-s\ -w -o "$root/bin/primes" website/tools/primes.go
wait
[ -x "$root/bin/primes" ]

# bash and glibc are under the GPL and LGPL: ship the licences and say where the
# source is.
mkdir -p "$root/etc" "$root/usr/share/licenses"
docker run --rm --network none workeros-test-tools sh -c '
  mkdir /l && cd /usr/share && cp -L common-licenses/GPL-3 common-licenses/LGPL-2.1 /l &&
  for p in bash dash; do cp doc/$p/copyright /l/$p; done && cp doc/libc6-arm64-cross/copyright /l/glibc &&
  dpkg-query -W -f "\${Version}" libc6-arm64-cross >/l/glibc-version && cd /l && tar cf - .' |
  tar -C "$root/usr/share/licenses" -xf -
glibc=$(cat "$root/usr/share/licenses/glibc-version")
rm "$root/usr/share/licenses/glibc-version"
cat >"$root/etc/about" <<EOF
WorkerOS runs these programs in your browser. They are ordinary ARM64 builds.

bash 5.2.37 (GPL-3)      https://ftp.gnu.org/gnu/bash/bash-5.2.37.tar.gz
glibc (LGPL-2.1)         https://snapshot.debian.org/package/cross-toolchain-base/
                         Debian package libc6-arm64-cross $glibc
dash 0.5.12 (BSD)        http://gondor.apana.org.au/~herbert/dash/files/
uutils coreutils (MIT)   https://github.com/uutils/coreutils

Build scripts: https://github.com/Open-Tech-Foundation/WorkerOS
Licences: /usr/share/licenses
EOF

rm -rf "$out"
mkdir -p "$out"
cargo run -q --release -p workeros-cli -- image "$root" "$out/image"
mkdir "$out/src"
for f in index engine store image; do cp packages/workeros/src/$f.js "$out/src/"; done
cp packages/workeros/workeros.wasm "$out/"
