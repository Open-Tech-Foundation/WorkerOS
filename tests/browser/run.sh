#!/bin/sh
# Test the browser build in Chromium, Firefox and WebKit: run.sh [BROWSER...]
# Run it with `tsr test-browser`, which prepares what it needs. GUEST=dir reuses the programs that
# `KEEP=dir tests/guest/run.sh` made, instead of running it first.
set -eu
cd "$(dirname "$0")/../.."
version=$(node -p "require('./tests/browser/node_modules/playwright-core/package.json').version")
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

(
  if [ -z "${GUEST:-}" ]; then
    KEEP="$dir/guest" tests/guest/run.sh
    GUEST=$dir/guest
  fi
  images/make.sh packages/workeros base &
  images/make.sh "$dir/add-ons" bash &
  mkdir -p "$dir/root/etc" "$dir/root/guest" "$dir/root/scripts" "$dir/web"
  echo hello >"$dir/root/etc/motd"
  echo x >"$dir/root/etc/removed"
  cp tests/guest/shell.sh tests/guest/bash.sh "$dir/root/scripts/"
  for p in "$GUEST"/*.want "$GUEST/input.txt"; do cp "$p" "$dir/web/"; done
  for p in hello-musl hello-glibc std-rust proc-musl proc-glibc threads-musl threads-glibc go bench; do
    mkdir "$dir/root/guest/$p"
    cp "$GUEST/$p" "$dir/root/guest/$p/"
  done
  wait
  cargo run -q --release -p workeros-cli -- image "$dir/root" "$dir/image"
) || exit 1 &
packages/workeros/build.sh &
wait
[ -e "$dir/image/index.bin" ] || exit 1

mkdir -p "$dir/run/sdk" "$dir/run/node_modules"
cp tests/browser/*.* "$dir/run/"
cp -r packages/workeros/src packages/workeros/base packages/workeros/workeros.wasm "$dir/add-ons" "$dir/run/sdk/"
cp -rL tests/browser/node_modules/playwright-core "$dir/run/node_modules/"
mv "$dir/image" "$dir/web" "$dir/run/"
[ $# -gt 0 ] || set -- chromium firefox webkit
tar -C "$dir/run" -cf - . | docker run --rm -i --init --ipc=host --network none \
  mcr.microsoft.com/playwright:v$version-noble sh -c '
    mkdir /t && cd /t && tar xf - && code=0
    for b; do
      (node run.mjs $b /=/t /sdk/=/t/sdk /image/=/t/image /guest/=/t/web \
        /flaky/=/t/sdk/add-ons /down/=/t/sdk/add-ons || touch failed) &
    done
    wait; [ ! -e failed ]' - "$@"
