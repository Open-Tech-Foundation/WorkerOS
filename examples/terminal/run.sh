#!/bin/sh
# Serve the terminal demo at http://localhost:8080/ (or the given port).
# Run it with `tsr demo`, which prepares what it needs.
set -eu
cd "$(dirname "$0")/../.."
demo=target/demo
packages/workeros/build.sh
if [ ! -e $demo/image/index.bin ]; then
  tests/guest/root.sh $demo/root
  cargo run -q --release -p workeros-cli -- image $demo/root $demo/image
fi
m=examples/terminal/node_modules/@xterm
exec node tests/browser/server.mjs "${1:-8080}" examples/terminal /sdk/=packages/workeros \
  /image/=$demo/image /xterm/=$m/xterm /xterm-fit/=$m/addon-fit
