#!/bin/sh
# Run the official ARM64 Node and Python on WorkerOS, and compare output and exit
# code with this machine's own. Needs Docker, `node` and `python3`. KEEP=dir keeps
# the system and the output in a new folder.
set -eu
cd "$(dirname "$0")/../.."
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cargo build -q --release -p workeros-cli &
(tests/guest/root.sh "$dir/root" && images/runtimes.sh "$dir/root" node python && touch "$dir/made") &
wait
[ -e "$dir/made" ] || { echo "the system was not made" >&2; exit 1; }
bin=$PWD/${CARGO_TARGET_DIR:-target}/release/workeros
cp -r tests/guest/runtimes "$dir/root/t"
printf 'one\ntwo words\n' >"$dir/input.txt"

# compare NAME PROGRAM ARGS...: files are named from the root of the system
compare() {
  name=$1; shift; code=0
  (cd "$dir/root/t" && timeout 60 "$@") <"$dir/input.txt" >"$dir/$name.want" 2>/dev/null || code=$?
  echo "exit $code" >>"$dir/$name.want"
  code=0; shift; p=/usr/local/bin/$program
  (cd "$dir" && timeout 200 "$bin" run --no-tty --stats --root root /bin/sh -c 'cd /t && exec "$@"' sh $p "$@") \
    <"$dir/input.txt" >"$dir/$name.got" 2>"$dir/$name.err" || code=$?
  echo "exit $code" >>"$dir/$name.got"
  if diff "$dir/$name.want" "$dir/$name.got" >"$dir/$name.diff"; then echo "ok    $name  $(tail -n 1 "$dir/$name.err")"
  else echo "FAIL  $name"; head -n 20 "$dir/$name.diff"; tail -n 5 "$dir/$name.err"; touch "$dir/failed"; fi
}
# npm starts through /usr/bin/env, reads a project and runs a script of it.
npm() {
  out=$("$bin" run --no-tty --root "$dir/root" /bin/sh -c 'mkdir /p && cd /p &&
    echo "{\"name\":\"p\",\"scripts\":{\"hi\":\"echo hi \$npm_package_name\"}}" >package.json && npm run -s hi' 2>&1) || true
  if [ "$out" = "hi p" ]; then echo "ok    npm"; else echo "FAIL  npm: $out"; touch "$dir/failed"; fi
}
for t in files.js processes.js engine.js modules.mjs; do
  (program=node; compare "$t" node "$t") &
  (program=node; compare "$t-jitless" node --jitless "$t") &
done
(program=python3; compare all.py python3 all.py) &
(npm) &
wait
[ -z "${KEEP:-}" ] || mv "$dir" "$KEEP"
[ ! -e "${KEEP:-$dir}/failed" ]
