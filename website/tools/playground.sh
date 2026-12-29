#!/bin/sh
# Build what the playground page loads, in public/os: WorkerOS with its built-in
# programs, and the add-ons bash, Node, Python and a Go program. Run it with
# `tsr site-os`. --if-missing does nothing if they were built before.
set -eu
cd "$(dirname "$0")/../.."
out=website/public/os
[ "${1:-}" != --if-missing ] || [ ! -e $out/base/index.bin ] || exit 0
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

packages/workeros/build.sh &
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go build -trimpath -ldflags=-s\ -w -o "$dir/demo/bin/primes" website/tools/primes.go &
images/make.sh "$dir/os" base &
images/make.sh "$dir/os/add-ons" bash node python &
wait
[ -x "$dir/demo/bin/primes" ] && [ -e "$dir/os/base/index.bin" ] && [ -e "$dir/os/add-ons/python/index.bin" ]
cargo run -q --release -p workeros-cli -- image "$dir/demo" "$dir/os/add-ons/demo"

mkdir "$dir/os/src"
for f in index engine store image; do cp packages/workeros/src/$f.js "$dir/os/src/"; done
cp packages/workeros/workeros.wasm "$dir/os/"
rm -rf "$out"
cp -r "$dir/os" "$out"
