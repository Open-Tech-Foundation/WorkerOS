#!/bin/sh
# Test the official ARM64 Node and Python, natively and then in Chromium, Firefox and
# WebKit: runtimes.sh [BROWSER...]. Run it with `tsr test-runtimes`. MADE=dir reuses
# the system that `KEEP=dir tests/guest/runtimes.sh` made, instead of running it first.
set -eu
cd "$(dirname "$0")/../.."
version=$(node -p "require('./tests/browser/node_modules/playwright-core/package.json').version")
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
packages/workeros/build.sh &
if [ -z "${MADE:-}" ]; then
  MADE=$dir/made
  KEEP=$MADE tests/guest/runtimes.sh
fi
wait
mkdir -p "$dir/run/sdk" "$dir/run/web" "$dir/run/node_modules"
cargo run -q --release -p workeros-cli -- image "$MADE/root" "$dir/run/image"
cp tests/browser/*.* "$dir/run/"
cp -r packages/workeros/src packages/workeros/workeros.wasm "$dir/run/sdk/"
cp -rL tests/browser/node_modules/playwright-core "$dir/run/node_modules/"
cp "$MADE"/*.want "$MADE/input.txt" "$dir/run/web/"
[ $# -gt 0 ] || set -- chromium firefox webkit
tar -C "$dir/run" -cf - . | docker run --rm -i --init --ipc=host --network none \
  mcr.microsoft.com/playwright:v$version-noble sh -c '
    mkdir /t && cd /t && tar xf -
    for b; do
      (node run.mjs "$b?runtimes" /=/t /sdk/=/t/sdk /image/=/t/image /guest/=/t/web || touch failed) &
    done
    wait; [ ! -e failed ]' - "$@"
