# Plain POSIX shell, run by dash and by bash.
echo "start $# $1"; mkdir -p w/a; cd w
for i in 1 2 3; do echo "line $i"; done > a/f; cat a/f | sort -r | head -n 2
x=$(echo hi | tr a-z A-Z); echo "$x ${x#H} ${#x} $((6 * 7))"
f() { local y=in; echo "$y $1"; return 3; }; f arg; echo "code $?"
false || echo or; true && echo and; ! false; echo $?
case abc in a*) echo match;; esac
while read a b; do echo "$b-$a"; done < a/f
(cd a; echo "${PWD##*/}"; exit 5); echo "sub $?"
cat <<EOF
here $x
EOF
sleep 0.05 & wait $!; echo "bg $?"
sh -c 'kill -TERM $$'; echo "signal $?"
trap 'echo trapped' USR1; kill -USR1 $$
trap 'echo bye' EXIT
nosuchcommand 2>/dev/null; echo "missing $?"
echo a b c | { read p q; echo "$q"; }
seq 1 2000 | wc -l; seq 1 100000 | head -n 1
printf '#!/bin/sh\necho "script $0 $1"\n' > s; chmod +x s; ./s z
ls a; test -x s && echo exec; [ -d a ] && echo dir; ln -s a l; ls -d l; rm -r a s l; cd ..; rmdir w
set -e; echo $(( $(seq 1 10 | wc -l) + 1 ))
exit 7
