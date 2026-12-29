#!/bin/sh
# Test website/dist in Chromium, Firefox and WebKit: site.sh [SCREENSHOT_FOLDER]
# Needs Docker, npm and a finished build (`tsr website`).
set -eu
cd "$(dirname "$0")/../.."
version=1.60.0
driver=target/browser-$version
[ -e website/dist/os/image/index.bin ] || { echo "build the website first: tsr website" >&2; exit 1; }
[ -d $driver/node_modules/playwright-core ] ||
  npm install --silent --no-save --ignore-scripts --prefix $driver playwright-core@$version
shots=${1:-$(mktemp -d)}
mkdir -p "$shots"
tar -cf - -C "$PWD/tests/browser" site.mjs server.mjs -C "$PWD/website" dist -C "$PWD/$driver" node_modules |
  docker run --rm -i --init --ipc=host --network none mcr.microsoft.com/playwright:v$version-noble sh -c '
    mkdir -p /t/shots && cd /t && tar xf - &&
    for b in chromium firefox webkit; do (node site.mjs $b dist shots >&2 || touch failed) & done
    wait; tar cf - shots; [ ! -e failed ]' >"$shots/shots.tar" && code=0 || code=1
tar -C "$shots" --strip-components=1 -xf "$shots/shots.tar"
rm "$shots/shots.tar"
[ -n "${1:-}" ] || rm -rf "$shots"
exit $code
