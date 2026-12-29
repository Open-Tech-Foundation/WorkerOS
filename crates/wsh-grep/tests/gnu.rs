//! Compare with the GNU grep of the machine that runs the tests.
use std::io::Write;
use std::process::{Command, Stdio};

const TEXT: &str = "apple\nBanana 12\nfoo(bar)+x\na.b*c\n\ncat dog cat\nconcat\n[tag] a-b_c\naaa\n$HOME ^top\nend\\n\nüber straße\n1{2}3\nfoo|bar\n";

/// Arguments, one per word, or separated by `~` when they hold spaces.
const CASES: &str = r#"
a
-n a
-i BANANA
-v a
-c a
-vc a
^a
d$
a*
*c
a\+
a+
-E a+
-E ^a+$
-E (cat|dog)
\(cat\)
cat\|dog
cat|dog
foo|bar
-F a.b*c
a.b\*c
-o cat
-on a
-w cat
-ow cat
-x aaa
-x a
-E a{3}
a\{2\}
-E 1\{2
1{2}
[0-9]
[^a-z]
[]a]
[[:digit:]]
[[:upper:][:digit:]]
[\n]
[a-]
[-a]
-E [(+]
$HOME
a^b
^top
-E ^top
\^top
\$HOME
foo(bar)
-E foo\(bar\)\+
-e cat -e dog
-ecat
-m 2 a
-m1 -c a
-A 1 Banana
-B1 dog
-C 1 aaa
-1 aaa
-nC1 c
-A1 -c a
-q a
-q zzz
zzz
-l a
-L a
-L zzz
-H a
-nH a
\<cat
cat\>
\bcat\b
-E \w+
-oE \w+
-oE [a-z]+|[0-9]+
.
-E ^$
^$
-c ^
~cat dog
-F~cat dog\ncat
über
-o ß.
--count a
--regexp=cat
--max-count=1 a
--line-number --ignore-case BANANA
-E (
-E [
-E x**
-Z9
"#;

fn run(program: &str, args: &[String], input: bool) -> (String, Option<i32>) {
    let mut c = Command::new(program);
    c.args(args).env("LC_ALL", "C.UTF-8").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut c = c.spawn().unwrap();
    let mut stdin = c.stdin.take().unwrap();
    if input {
        let _ = stdin.write_all(TEXT.as_bytes());
    }
    drop(stdin);
    let out = c.wait_with_output().unwrap();
    (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code())
}

#[test]
fn same_as_gnu() {
    let ours = env!("CARGO_BIN_EXE_grep");
    let mut wrong = Vec::new();
    for case in CASES.lines().filter(|l| !l.is_empty()) {
        let args: Vec<String> = if case.contains('~') {
            case.split('~').filter(|a| !a.is_empty()).map(|a| a.replace("\\n", "\n")).collect()
        } else {
            case.split(' ').map(str::to_string).collect()
        };
        let (want, got) = (run("grep", &args, true), run(ours, &args, true));
        if want != got {
            wrong.push(format!("grep {case}\n  want {want:?}\n  got  {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn files_and_folders() {
    let dir = std::env::temp_dir().join(format!("grep-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("t/node_modules")).unwrap();
    for (f, text) in [("t/a.js", "one\ntwo\n"), ("t/b.txt", "two\nthree"), ("t/node_modules/c.js", "two\n"), ("t/bin", "two\0\n")] {
        std::fs::write(dir.join(f), text).unwrap();
    }
    std::env::set_current_dir(&dir).unwrap();
    let ours = env!("CARGO_BIN_EXE_grep");
    for case in [
        "two t/a.js", "two t/a.js t/b.txt", "-c two t/a.js t/b.txt", "-l two t/a.js t/b.txt", "-h two t/a.js t/b.txt", "two t", "two t/none t/a.js",
        "-s two t/none t/a.js", "-q two t/none t/a.js", "-r two t", "-rl two", "-rn --include=*.js two t", "-r --exclude-dir=node_modules two t",
        "-r --exclude=*.txt two .", "-L two t/a.js t/b.txt", "-L one t/a.js t/b.txt", "two t/bin", "-c two t/bin", "-A1 two t/a.js t/b.txt",
    ] {
        let args: Vec<String> = case.split(' ').map(str::to_string).collect();
        let sorted = |(out, code): (String, Option<i32>)| {
            let mut l: Vec<_> = out.lines().map(str::to_string).collect();
            if case.contains("-r") {
                l.sort();
            }
            (l, code)
        };
        assert_eq!(sorted(run(ours, &args, false)), sorted(run("grep", &args, false)), "grep {case}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
