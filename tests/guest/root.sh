#!/bin/sh
# Make a small ARM64 system in a folder: root.sh DIR
# dash as /bin/sh, bash with glibc, and our coreutils.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1/bin" "$1/lib" "$1/tmp"
docker run --rm --network none workeros-test-tools sh -c '
  cd /usr/aarch64-linux-gnu && mkdir -p /r/bin /r/lib && cp /opt/guest/* /r/bin &&
  cp -L lib/ld-linux-aarch64.so.1 lib/libc.so.6 /r/lib && cd /r && tar cf - .' | tar -C "$1" -xf -
"$here/coreutils.sh" "$1/bin/coreutils"
chmod +x "$1/bin/coreutils"
ln -sf dash "$1/bin/sh"
for c in $(sed -n 's/^ *"\(.*\)" => uu_.*/\1/p' "$here/../../crates/wsh-utils/src/main.rs"); do
  ln -sf coreutils "$1/bin/$c"
done
