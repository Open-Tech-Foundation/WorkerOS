# Features only bash has.
a=(one two "three four"); echo "${#a[@]} ${a[2]} ${a[@]:1:1}"; a+=(five); echo "${a[-1]}"
declare -A m=([k]=v [x]=y); echo "${m[k]}${m[x]}"
[[ abc123 =~ ^([a-z]+)([0-9]+)$ ]] && echo "${BASH_REMATCH[2]}"
echo {1..5} ${a[0]^^} ${a[0]/n/N}; for ((i = 0; i < 3; i++)); do printf '%d,' $i; done; echo
while read -r l; do echo "ps $l"; done < <(printf 'a\nb\n')
cat <(echo 1) <(echo 2)
set -o pipefail; false | true; echo "${PIPESTATUS[@]} $?"
read -r x <<< "here string"; echo "$x"
coproc { read l; echo "co $l"; }; echo hi >&${COPROC[1]}; read -r r <&${COPROC[0]}; echo "$r"; wait
printf -v s '%05.2f' 3.14159; echo "$s"; echo $'tab\there'
read -t 0.05 z < <(sleep 0.3); echo "timeout $(( $? > 128 ))"
f() { local -n ref=$1; ref=changed; }; v=1; f v; echo $v
sleep 5 & kill %%; wait %%; echo "job $?"
mapfile -t lines < <(seq 3); echo "${#lines[@]}"
