#!/bin/sh
# Serve the terminal demo at http://localhost:8080/ (or the given port).
# Run it with `tsr demo`, which prepares what it needs.
set -eu
cd "$(dirname "$0")/../.."
demo=target/demo
packages/workeros/build.sh
[ -e packages/workeros/base/index.bin ] || images/make.sh packages/workeros base
[ -e $demo/bash/index.bin ] || images/make.sh $demo bash
m=examples/terminal/node_modules/@xterm
exec node tests/browser/server.mjs "${1:-8080}" examples/terminal /sdk/=packages/workeros \
  /bash/=$demo/bash /xterm/=$m/xterm /xterm-fit/=$m/addon-fit
