#!/bin/sh
# Type at real shells and check what they answer: terminal.sh WORKEROS ROOT
set -eu
bin=$1; root=$2; fail=0
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT

# type NAME SHELL... <keys, one step per line, sent with a pause between
session() {
  name=$1; shift
  # Closing the input hangs up the terminal, so leave time for the last keys.
  { while IFS= read -r keys; do sleep 0.4; printf "$keys"; done; sleep 2; } |
    timeout 60 "$bin" run --tty --root "$root" "$@" >"$work/$name" 2>&1 || echo "exit $?" >>"$work/$name"
}
want() {
  if tr -d '\r' <"$work/$1" | grep -qE -- "$2"; then echo "ok    $1: $3"
  else echo "FAIL  $1: $3"; cat -v "$work/$1"; fail=1; fi
}

session dash /bin/dash -i <<'IN' &
echo one$((1 + 1))\r
sleep 60\r
\003
echo "int $?"\r
sleep 61\r
\032
jobs\r
bg\r
kill %%1; sleep 0.1\r
cat\r
typo\177\177\177\177typed\r
\004
sleep 0.2 | cat; echo piped\r
exit 7\r
IN
session bash /bin/bash --norc -i <<'IN' &
echo first$((2 + 3))\r
\033[A\r
echo mid\033[D\033[D\033[DX\r
ech\ty\r
sleep 60\r
\032
fg\r
\003
echo "int $?"\r
stty 2>/dev/null; echo $(tty 2>/dev/null)$COLUMNS\r
exit 5\r
IN
wait
want dash '^one2$' "runs a command"
want dash '^int 130$' "Ctrl-C ends the program, not the shell"
want dash 'Stopped .*sleep 61' "Ctrl-Z stops a job"
want dash 'Terminated .*sleep 61' "bg and kill"
want dash '^typed$' "line editing, and Ctrl-D ends input"
want dash '^piped$' "a pipeline in the foreground"
want dash '^exit 7$' "exit status"
[ "$(tr -d '\r' <"$work/bash" | grep -c '^first5$')" = 2 ] && echo "ok    bash: history with the arrow key" ||
  { echo "FAIL  bash: history"; cat -v "$work/bash"; fail=1; }
want bash '^Xmid$' "cursor keys"
want bash '^y$' "Tab completes"
want bash 'Stopped .*sleep 60' "Ctrl-Z"
want bash '^int 130$' "fg, then Ctrl-C"
want bash '^exit 5$' "exit status"
exit $fail
