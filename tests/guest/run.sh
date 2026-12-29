#!/bin/sh
# Run guest programs on WorkerOS and compare output and exit code with Linux:
# C and Rust programs under QEMU, shell scripts and Go on the real thing.
# Needs Docker, Go, and the image: docker build -t workeros-test-tools tests/toolchain
# KEEP=dir keeps the programs and their output.
set -eu
cd "$(dirname "$0")/../.."
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir "$dir/out"

cat >"$dir/build.sh" <<'IN'
set -eu
mkdir -p /w/out && cd /w && tar xf -
A="-O2 -Wall -Wno-unused-result"; G=aarch64-linux-gnu-gcc
musl-gcc $A -static hello.c -o out/hello-musl &
$G $A -static hello.c -o out/hello-glibc &
$G $A -static-pie hello.c -o out/hello-pie &
musl-gcc $A -static libc.c -o out/libc-musl -lm &
$G $A -static libc.c -o out/libc-glibc -lm &
musl-gcc -O0 -static libc.c -o out/libc-O0 -lm &
musl-gcc $A -static bench.c -o out/bench &
rustc -O --edition 2021 --target aarch64-unknown-linux-musl -C linker=rust-lld std.rs -o out/std-rust &
for p in proc threads; do
  musl-gcc $A -static $p.c -o out/$p-musl &
  $G $A -static $p.c -o out/$p-glibc &
done
wait
cp input.txt out/
expect() {
  mkdir /w/$1; cd /w/$1; code=0
  timeout 60 qemu-aarch64 -cpu cortex-a57 ../out/$1 one "two words" <../input.txt >../out/$1.want 2>/dev/null || code=$?
  echo "exit $code" >>../out/$1.want
}
script() {
  mkdir /w/$1; cd /w/$1; code=0
  $2 ../$3 A </dev/null >../out/$1.want 2>/dev/null || code=$?
  echo "exit $code" >>../out/$1.want
}
for p in hello-musl hello-glibc hello-pie libc-musl libc-glibc libc-O0 bench std-rust \
  proc-musl proc-glibc threads-musl threads-glibc; do
  [ -x "out/$p" ] || { echo "$p did not build" >&2; exit 1; }
  (expect $p) &
done
(script sh-dash dash shell.sh) & (script sh-bash bash shell.sh) & (script bash-only bash bash.sh) &
wait
cd out && tar cf - .
IN
echo "The quick brown fox
jumps over the lazy dog. The end" >"$dir/input.txt"
cp tests/guest/*.c tests/guest/*.rs tests/guest/shell.sh tests/guest/bash.sh "$dir/"

(cd "$dir" && tar cf - *.c *.rs shell.sh bash.sh input.txt |
  docker run --rm -i --network none workeros-test-tools sh -c "$(cat "$dir/build.sh")" >"$dir/out.tar" &&
  tar -C "$dir/out" -xf out.tar || touch out/failed) &
(images/files.sh "$dir/root" base bash || touch "$dir/out/failed") &
(cd tests/guest/go && export GO111MODULE=off CGO_ENABLED=0 &&
  GOOS=linux GOARCH=arm64 go build -o "$dir/out/go" main.go && go build -o "$dir/native" main.go &&
  cd "$dir" && ./native >out/go.want && echo "exit 0" >>out/go.want || touch "$dir/out/failed") &
(cargo build -q --release -p workeros-cli || touch "$dir/out/failed") &
wait
[ ! -e "$dir/out/failed" ] || { echo "the test programs did not build" >&2; exit 1; }

bin=$PWD/${CARGO_TARGET_DIR:-target}/release/workeros
here=$PWD/tests/guest
cp "$dir/shell.sh" "$dir/bash.sh" "$dir/root/tmp/"
cd "$dir/out"
# compare NAME EXPECTED INPUT ARGS...
compare() {
  n=$1 want=$2 in=$3; shift 3; code=0
  timeout 100 "$bin" run --no-tty --stats "$@" <"$in" >"$n.got" 2>"$n.err" || code=$?
  echo "exit $code" >>"$n.got"
  if diff "$want" "$n.got" >"$n.diff"; then echo "ok    $n  $(tail -n 1 "$n.err")"
  else echo "FAIL  $n"; head -n 20 "$n.diff"; tail -n 5 "$n.err"; touch failed; fi
}
for want in *.want; do
  p=${want%.want}
  case $p in
    sh-dash) compare $p $want /dev/null --root ../root /bin/dash ../tmp/shell.sh A ;;
    sh-bash) compare $p $want /dev/null --root ../root /bin/bash ../tmp/shell.sh A ;;
    bash-only) compare $p $want /dev/null --root ../root /bin/bash ../tmp/bash.sh A ;;
    *) compare $p $want input.txt "./$p" one "two words" ;;
  esac &
done
wait
"$here/terminal.sh" "$bin" "$dir/root" || touch failed

# Change where threads are interrupted: races depend on it. At most 4 at a time.
stress() {
  for slice in "$@"; do
    for p in threads-musl threads-glibc proc-musl go; do
      compare "$p-slice-$slice" $p.want input.txt --slice $slice "./$p" one "two words"
    done
  done | grep -v '^ok' || true
}
stress 53 7919 & stress 211 3001 & stress 499 20011 & stress 1009 100003 &
wait
[ -e failed ] || echo "ok    8 other time slices, 4 programs each"
[ -z "${KEEP:-}" ] || cp -r "$dir/out" "$KEEP"
[ ! -e failed ]
