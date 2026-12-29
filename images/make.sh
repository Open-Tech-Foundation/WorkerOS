#!/bin/sh
# Make images for the browser: make.sh OUT NAME... makes OUT/NAME for each name that
# files.sh knows. Any web server can offer them.
set -eu
cd "$(dirname "$0")/.."
mkdir -p "$1"
out=$(cd "$1" && pwd); shift
docker image inspect workeros-test-tools >/dev/null 2>&1 || docker build -q -t workeros-test-tools tests/toolchain
cargo build -q --release -p workeros-cli
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for name; do
  (images/files.sh "$work/$name" "$name" &&
    "${CARGO_TARGET_DIR:-target}/release/workeros" image "$work/$name" "$work/$name.image" &&
    rm -rf "${out:?}/$name" && cp -r "$work/$name.image" "$out/$name" && touch "$work/$name.done") &
done
wait
for name; do
  [ -e "$work/$name.done" ] || { echo "the image $name was not made" >&2; exit 1; }
done
