#!/bin/sh
# Compare the CPU emulator with QEMU on random instructions.
#   cpudiff.sh COUNT FIRST_SEED [GOLDEN_FILE]
# Needs Docker and the image: docker build -t workeros-test-tools tests/toolchain
set -eu
cd "$(dirname "$0")/../.."
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cargo build -q --release -p workeros-cpu --example cpudiff
bin=${CARGO_TARGET_DIR:-target}/release/examples/cpudiff
"$bin" gen "$1" "$2" "$dir/in"
cp tests/toolchain/cpudiff.c "$dir/"
# Files go through stdin and stdout, so Docker needs no access to this folder.
tar -C "$dir" -cf - in cpudiff.c | docker run --rm -i --network none workeros-test-tools sh -c \
  'cd /tmp && tar xf - && aarch64-linux-gnu-gcc -static -O2 -o cpudiff cpudiff.c &&
   qemu-aarch64 -cpu cortex-a57 ./cpudiff in out && cat out' >"$dir/out"
"$bin" check "$1" "$2" "$dir/out" ${3:+"$3"}
