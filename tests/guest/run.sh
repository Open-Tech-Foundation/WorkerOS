#!/bin/sh
# Build the guest programs, then compare each one on WorkerOS and on QEMU:
# standard output and exit code must be identical.
# Needs Docker and the image: docker build -t workeros-test-tools tests/toolchain
set -eu
cd "$(dirname "$0")/../.."
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

cat >"$dir/build.sh" <<'IN'
set -eu
mkdir -p /w/out && cd /w && tar xf -
A="-O2 -Wall -Wno-unused-result"; G=aarch64-linux-gnu-gcc
musl-gcc $A -static hello.c -o out/hello-musl &
$G $A -static hello.c -o out/hello-glibc &
$G $A -static-pie hello.c -o out/hello-pie &
musl-gcc $A -static libc.c -o out/libc-musl -lm &
$G $A -static libc.c -o out/libc-glibc -lm &
musl-gcc -O0 -static libc.c -o out/libc-O0 -lm &
musl-gcc $A -static bench.c -o out/bench &
rustc -O --edition 2021 --target aarch64-unknown-linux-musl -C linker=rust-lld std.rs -o out/std-rust &
wait
cp input.txt out/
cd out
for p in hello-musl hello-glibc hello-pie libc-musl libc-glibc libc-O0 bench std-rust; do
  [ -x "$p" ] || { echo "$p did not build" >&2; exit 1; }
  code=0; qemu-aarch64 -cpu cortex-a57 ./$p one "two words" <input.txt >$p.want 2>/dev/null || code=$?
  echo "exit $code" >>$p.want
done
tar cf - .
IN
echo "The quick brown fox
jumps over the lazy dog. The end" >"$dir/input.txt"
cp tests/guest/*.c tests/guest/*.rs "$dir/"
mkdir "$dir/out"
(cd "$dir" && tar cf - *.c *.rs input.txt) |
  docker run --rm -i --network none workeros-test-tools sh -c "$(cat "$dir/build.sh")" >"$dir/out.tar"
tar -C "$dir/out" -xf "$dir/out.tar"

cargo build -q --release -p workeros-cli
bin=$PWD/${CARGO_TARGET_DIR:-target}/release/workeros
cd "$dir/out"
check() {
  p=$1; code=0
  "$bin" run --stats "./$p" one "two words" <input.txt >"$p.got" 2>"$p.err" || code=$?
  echo "exit $code" >>"$p.got"
  # The program's own path is the only expected difference.
  if diff "$p.want" "$p.got" >"$p.diff"; then echo "ok    $p  $(tail -1 "$p.err")"
  else echo "FAIL  $p"; head -20 "$p.diff" "$p.err"; touch failed; fi
}
for want in *.want; do check "${want%.want}" & done
wait
[ -z "${KEEP:-}" ] || cp -r "$dir/out" "$KEEP"
[ ! -e failed ]
