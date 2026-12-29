#!/bin/sh
# Test the browser build in Chromium, Firefox and WebKit: run.sh [BROWSER...]
# Needs Docker and what tests/guest/run.sh needs. GUEST=dir reuses the programs that
# `KEEP=dir tests/guest/run.sh` made, instead of running it first.
set -eu
cd "$(dirname "$0")/../.."
version=1.60.0
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT

(
  if [ -z "${GUEST:-}" ]; then
    KEEP="$dir/guest" tests/guest/run.sh
    GUEST=$dir/guest
  fi
  tests/guest/root.sh "$dir/root"
  mkdir -p "$dir/root/etc" "$dir/root/guest" "$dir/root/scripts" "$dir/web"
  echo hello >"$dir/root/etc/motd"
  echo x >"$dir/root/etc/removed"
  cp tests/guest/shell.sh tests/guest/bash.sh "$dir/root/scripts/"
  for p in "$GUEST"/*.want "$GUEST/input.txt"; do cp "$p" "$dir/web/"; done
  for p in hello-musl hello-glibc std-rust proc-musl proc-glibc threads-musl threads-glibc go bench; do
    mkdir "$dir/root/guest/$p"
    cp "$GUEST/$p" "$dir/root/guest/$p/"
  done
  cargo run -q --release -p workeros-cli -- image "$dir/root" "$dir/image"
) || exit 1 &
packages/workeros/build.sh &
driver=target/browser-$version
[ -d $driver/node_modules/playwright-core ] ||
  npm install --silent --no-save --ignore-scripts --prefix $driver playwright-core@$version &
wait
[ -e "$dir/image/index.bin" ] || exit 1

mkdir -p "$dir/run/sdk"
cp tests/browser/* "$dir/run/"
cp -r packages/workeros/src packages/workeros/workeros.wasm "$dir/run/sdk/"
cp -r $driver/node_modules "$dir/run/"
mv "$dir/image" "$dir/web" "$dir/run/"
[ $# -gt 0 ] || set -- chromium firefox webkit
tar -C "$dir/run" -cf - . | docker run --rm -i --init --ipc=host --network none \
  mcr.microsoft.com/playwright:v$version-noble sh -c '
    mkdir /t && cd /t && tar xf - && code=0
    for b; do
      (node run.mjs $b /=/t /sdk/=/t/sdk /image/=/t/image /plain/image/=/t/image /guest/=/t/web || touch failed) &
    done
    wait; [ ! -e failed ]' - "$@"
