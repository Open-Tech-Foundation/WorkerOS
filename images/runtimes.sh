#!/bin/sh
# Add official ARM64 builds to a system folder: runtimes.sh DIR [node] [python]
# DIR comes from tests/guest/root.sh. Programs go in /usr/local. Downloads are
# checked, and kept in target/downloads. Needs Docker and the test tools image, for
# glibc and to compile Python's library.
set -eu
cd "$(dirname "$0")/.."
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

add_node() {
  file=$(download $node $node_sum)
  tar -C "$dir/usr/local" --strip-components=1 -xJf "$file" --wildcards '*/bin' '*/lib' '*/LICENSE'
  mkdir -p "$dir/usr/share/licenses/node"
  mv "$dir/usr/local/LICENSE" "$dir/usr/share/licenses/node/"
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
}

mkdir -p "$dir/usr/local" "$dir/lib"
# The parts of glibc and GCC they use besides libc itself.
tools 'cd /usr/aarch64-linux-gnu/lib && tar chf - libstdc++.so.6 libgcc_s.so.1 libm.so.6 libdl.so.2 \
  libpthread.so.0 librt.so.1 libutil.so.1 libatomic.so.1' | tar -C "$dir/lib" -xf -
for r; do
  case $r in
    node | python) add_$r & ;;
    *) echo "unknown runtime: $r" >&2; exit 1 ;;
  esac
done
wait
for r; do
  [ -e "$dir/usr/local/bin/$r" ] || { echo "$r was not installed" >&2; exit 1; }
done
