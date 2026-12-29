#!/bin/sh
# Test website/dist in Chromium, Firefox and WebKit: site.sh [SCREENSHOT_FOLDER]
# Run it with `tsr site-test`, after `tsr site-build`. Needs Docker.
set -eu
cd "$(dirname "$0")/../.."
version=$(node -p "require('./tests/browser/node_modules/playwright-core/package.json').version")
[ -e website/dist/os/image/index.bin ] || { echo "build the website first: tsr site-build" >&2; exit 1; }
shots=${1:-$(mktemp -d)}
mkdir -p "$shots"
tar -chf - -C "$PWD/tests/browser" site.mjs server.mjs node_modules/playwright-core -C "$PWD/website" dist |
  docker run --rm -i --init --ipc=host --network none mcr.microsoft.com/playwright:v$version-noble sh -c '
    mkdir -p /t/shots && cd /t && tar xf - &&
    for b in chromium firefox webkit; do (node site.mjs $b dist shots >&2 || touch failed) & done
    wait; tar cf - shots; [ ! -e failed ]' >"$shots/shots.tar" && code=0 || code=1
tar -C "$shots" --strip-components=1 -xf "$shots/shots.tar"
rm "$shots/shots.tar"
[ -n "${1:-}" ] || rm -rf "$shots"
exit $code
