#!/bin/sh
# Put programs in a folder, as a system for `workeros run --root` or for an image:
# files.sh DIR NAME...
#   base     what every system has: dash as /bin/sh, our coreutils and grep
#   bash, node, python   add-ons. Each brings the same glibc.
# Downloads are checked and kept in target/downloads. Needs Docker and the test tools
# image (`tsr tools`), which has the shells and glibc.
set -eu
cd "$(dirname "$0")/.."
mkdir -p "$1"
dir=$(cd "$1" && pwd); shift

node=https://nodejs.org/dist/v26.15.1/node-v26.15.1-linux-arm64.tar.xz
node_sum=47740c479c839dec174bfffccda8207540211c4d33031759fa168472f2fa6420
python=https://github.com/astral-sh/python-build-standalone/releases/download/20261215/cpython-3.14.11%2B20261215-aarch64-unknown-linux-gnu-install_only_stripped.tar.gz
python_sum=0d5e1d3b73331d78d11d2d8653f20fb6efb1ac2fac62845cd7fdd87dc2da2758

# download URL SHA256: prints where the file is
download() {
  file=target/downloads/$2
  if [ ! -e "$file" ]; then
    mkdir -p target/downloads
    part=$(mktemp "$file.XXXXXX")
    curl -fsSL "$1" -o "$part"
    echo "$2  $part" | sha256sum -c --quiet >&2 || { rm "$part"; exit 1; }
    mv "$part" "$file"
  fi
  echo "$file"
}
tools() { docker run --rm -i --network none workeros-test-tools sh -c "$1"; }

# source_of NAME TEXT: say where a program is from, next to its licence
source_of() { echo "$2" >"$dir/usr/share/licenses/$1/SOURCE"; }

add_base() {
  mkdir -p "$dir/bin" "$dir/tmp" "$dir/etc" "$dir/usr/share/licenses/dash" "$dir/usr/share/licenses/coreutils"
  ln -sfn ../bin "$dir/usr/bin"
  tools 'mkdir -p /r/bin /r/usr/share/licenses/dash && cd /r && cp /opt/guest/dash bin/ &&
    cp /usr/share/doc/dash/copyright usr/share/licenses/dash/LICENSE && tar cf - .' | tar -C "$dir" -xf -
  images/rust.sh wsh-utils coreutils "$dir/bin/coreutils" &
  images/rust.sh wsh-grep grep "$dir/bin/grep" &
  wait
  [ -x "$dir/bin/coreutils" ] && [ -x "$dir/bin/grep" ]
  ln -sf dash "$dir/bin/sh"
  for c in $(sed -n 's/^ *"\(.*\)" => uu_.*/\1/p' crates/wsh-utils/src/main.rs); do
    ln -sf coreutils "$dir/bin/$c"
  done
  cp "$(cargo metadata --format-version 1 --locked --manifest-path crates/wsh-utils/Cargo.toml |
    grep -o '"manifest_path":"[^"]*/uu_ls-[^"]*/Cargo.toml"' | cut -d'"' -f4 | xargs dirname)/LICENSE" \
    "$dir/usr/share/licenses/coreutils/LICENSE"
  source_of dash "dash 0.5.12: http://gondor.apana.org.au/~herbert/dash/files/"
  source_of coreutils "uutils coreutils: https://github.com/uutils/coreutils"
  cat >"$dir/etc/about" <<EOF
WorkerOS: https://github.com/Open-Tech-Foundation/WorkerOS
Its programs are ordinary ARM64 builds. Their licences and where they are from:
/usr/share/licenses
EOF
}

add_glibc() {
  # With the parts of GCC that Node uses. Under the LGPL, so say where the source is.
  tools 'mkdir -p /r/lib /r/usr/share/licenses/glibc && cd /r && l=/usr/aarch64-linux-gnu/lib &&
    for f in ld-linux-aarch64.so.1 libc.so.6 libstdc++.so.6 libgcc_s.so.1 libm.so.6 libdl.so.2 \
      libpthread.so.0 librt.so.1 libutil.so.1 libatomic.so.1; do cp -L $l/$f lib/; done &&
    cd usr/share/licenses/glibc && cp -L /usr/share/common-licenses/LGPL-2.1 /usr/share/common-licenses/GPL-3 . &&
    cp /usr/share/doc/libc6-arm64-cross/copyright LICENSE &&
    dpkg-query -W -f "glibc and GCC libraries, Debian package libc6-arm64-cross \${Version}:\n" libc6-arm64-cross >SOURCE &&
    echo "https://snapshot.debian.org/package/cross-toolchain-base/" >>SOURCE && cd /r && tar cf - .' | tar -C "$dir" -xf -
}

add_bash() {
  tools 'mkdir -p /r/bin /r/usr/share/licenses/bash && cd /r && cp /opt/guest/bash bin/ &&
    cp -L /usr/share/common-licenses/GPL-3 usr/share/licenses/bash/LICENSE && tar cf - .' | tar -C "$dir" -xf -
  source_of bash "bash 5.2.37: https://ftp.gnu.org/gnu/bash/bash-5.2.37.tar.gz"
}

add_node() {
  file=$(download $node $node_sum)
  tar -C "$dir/usr/local" --strip-components=1 -xJf "$file" --wildcards '*/bin' '*/lib' '*/LICENSE'
  mkdir -p "$dir/usr/share/licenses/node"
  mv "$dir/usr/local/LICENSE" "$dir/usr/share/licenses/node/"
  source_of node "Node.js, the official build: $node"
}

add_python() {
  file=$(download $python $python_sum)
  # Without documentation, headers, Tk, and tests. The bytecode is made here,
  # because compiling the library on first use is slow.
  tools 'mkdir /w && cd /w && tar xzf - --strip-components=1 && l=lib/python3.14 &&
    rm -rf include share lib/pkgconfig lib/*tcl* lib/*tk* lib/thread* bin/idle* bin/pydoc* bin/*-config \
      $l/test $l/idlelib $l/tkinter $l/turtledemo $l/ensurepip $l/config-* $l/lib-dynload/_tkinter* $l/lib-dynload/_test* &&
    ls -d $l/* | xargs -P 8 -n 12 qemu-aarch64 -L /usr/aarch64-linux-gnu bin/python3.14 \
      -m compileall -f -q --invalidation-mode unchecked-hash >&2 &&
    tar cf - bin lib' <"$file" | tar -C "$dir/usr/local" -xf -
  mkdir -p "$dir/usr/share/licenses/python"
  cp "$dir/usr/local/lib/python3.14/LICENSE.txt" "$dir/usr/share/licenses/python/LICENSE"
  source_of python "CPython, built by python-build-standalone: $python"
}

mkdir -p "$dir/usr/local" "$dir/usr/share/licenses"
case " $* " in
  *" bash "* | *" node "* | *" python "*) add_glibc ;;
esac
for name; do
  case $name in
    base | bash | node | python) ;;
    *) echo "unknown: $name" >&2; exit 1 ;;
  esac
  (add_$name; touch "$dir/.$name") & # stops at the first failure
done
wait
for name; do
  rm "$dir/.$name" || { echo "$name was not added" >&2; exit 1; }
done
