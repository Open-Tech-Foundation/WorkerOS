#!/bin/sh
# Make a small ARM64 system in a folder: root.sh DIR
# dash as /bin/sh, bash with glibc, our coreutils and grep.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1/bin" "$1/lib" "$1/tmp" "$1/usr"
ln -sfn ../bin "$1/usr/bin"
docker run --rm --network none workeros-test-tools sh -c '
  cd /usr/aarch64-linux-gnu && mkdir -p /r/bin /r/lib && cp /opt/guest/* /r/bin &&
  cp -L lib/ld-linux-aarch64.so.1 lib/libc.so.6 /r/lib && cd /r && tar cf - .' | tar -C "$1" -xf -
"$here/rust.sh" wsh-utils coreutils "$1/bin/coreutils"
"$here/rust.sh" wsh-grep grep "$1/bin/grep"
ln -sf dash "$1/bin/sh"
for c in $(sed -n 's/^ *"\(.*\)" => uu_.*/\1/p' "$here/../../crates/wsh-utils/src/main.rs"); do
  ln -sf coreutils "$1/bin/$c"
done
