//! `grep` for WorkerOS: the POSIX options and the common GNU ones. `USAGE` lists
//! them. Patterns are translated for the `regex` crate, which has no
//! backreferences: those are reported as an error.
//!
//! Exit status: 0 if a line was selected, 1 if none, 2 after an error.

use regex::bytes::{Regex, RegexBuilder};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::exit;

const USAGE: &str = "usage: grep [-EFGivwxcnoqslLHhrRaZ] [-e PATTERN] [-f FILE] [-m NUM] [-A NUM] [-B NUM] [-C NUM]
            [--include=GLOB] [--exclude=GLOB] [--exclude-dir=GLOB] [PATTERN] [FILE]...";

#[derive(Clone, Copy, PartialEq)]
enum Syntax {
    Basic,
    Extended,
    Fixed,
}

struct Options {
    syntax: Syntax,
    ignore_case: bool,
    invert: bool,
    word: bool,
    line: bool,
    count: bool,
    number: bool,
    only: bool,
    quiet: bool,
    silent: bool,
    /// Print names of files: with a match, or without.
    names: Option<bool>,
    with_name: Option<bool>,
    recursive: bool,
    /// No file was named, so `.` is searched and not shown.
    implied: bool,
    max: usize,
    before: usize,
    after: usize,
    include: Vec<String>,
    exclude: Vec<String>,
    exclude_dir: Vec<String>,
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("grep: {message}");
    exit(2)
}

/// Translate a POSIX pattern to the syntax of the `regex` crate.
fn translate(p: &str, syntax: Syntax) -> Result<String, String> {
    if syntax == Syntax::Fixed {
        return Ok(regex::escape(p));
    }
    let basic = syntax == Syntax::Basic;
    let c: Vec<char> = p.chars().collect();
    let mut out = String::new();
    // At the start of an expression, `*` is an ordinary character.
    let mut start = true;
    let mut i = 0;
    while i < c.len() {
        let was_start = std::mem::replace(&mut start, false);
        match c[i] {
            '\\' => {
                i += 1;
                match c.get(i) {
                    None => return Err("Trailing backslash".into()),
                    Some(&x @ ('(' | '|')) if basic => {
                        out.push(x);
                        start = true;
                    }
                    Some(&x @ (')' | '{' | '}')) if basic => out.push(x),
                    // Special only after something.
                    Some(&x @ ('+' | '?')) if basic && !was_start => out.push(x),
                    Some(x @ '1'..='9') => return Err(format!("back-reference \\{x} is not supported")),
                    Some(&x @ ('w' | 'W' | 's' | 'S' | 'b' | 'B')) => out.extend(['\\', x]),
                    Some('<') => out += r"\b{start}",
                    Some('>') => out += r"\b{end}",
                    Some(&x) => out += &regex::escape(&x.to_string()),
                }
            }
            '[' => {
                let end = bracket(&c, i, &mut out).ok_or("Unmatched [, [^, [:, [., or [=")?;
                i = end;
            }
            '*' if was_start => out += r"\*",
            x @ ('(' | ')' | '{' | '}' | '|' | '+' | '?') if basic => out.extend(['\\', x]),
            x @ ('+' | '?') if was_start => out.extend(['\\', x]),
            // `{` that does not begin a count is an ordinary character.
            '{' if !c.get(i + 1).is_some_and(|d| d.is_ascii_digit() || *d == ',') => out += r"\{",
            x @ ('(' | '|') => {
                out.push(x);
                start = true;
            }
            // In basic patterns, anchors only count at the ends.
            '^' if basic && !was_start => out += r"\^",
            '^' => {
                out.push('^');
                start = true;
            }
            '$' if basic && !(i + 1 == c.len() || (c[i + 1] == '\\' && matches!(c.get(i + 2), Some(')' | '|')))) => out += r"\$",
            x => out.push(x),
        }
        i += 1;
    }
    Ok(out)
}

/// Translate `[...]` starting at `i`. Returns where it ends.
fn bracket(c: &[char], mut i: usize, out: &mut String) -> Option<usize> {
    out.push('[');
    i += 1;
    if c.get(i) == Some(&'^') {
        out.push('^');
        i += 1;
    }
    let first = i;
    loop {
        match *c.get(i)? {
            ']' if i > first => break,
            '[' if c.get(i + 1) == Some(&':') => {
                let end = (i + 2..c.len() - 1).find(|e| c[*e] == ':' && c[*e + 1] == ']')?;
                out.extend(&c[i..=end + 1]);
                i = end + 1;
            }
            // A range, unless it is first or last.
            '-' if i > first && c.get(i + 1) != Some(&']') => out.push('-'),
            x if x.is_alphanumeric() || x == '_' || x == ' ' => out.push(x),
            x if x.is_ascii() && !x.is_ascii_control() => out.extend(['\\', x]),
            x => out.push(x),
        }
        i += 1;
    }
    out.push(']');
    Some(i)
}

fn glob(pattern: &str, name: &[u8]) -> bool {
    let mut re = String::from("(?s)^");
    for c in pattern.chars() {
        match c {
            '*' => re += ".*",
            '?' => re.push('.'),
            '[' | ']' => re.push(c),
            c => re += &regex::escape(&c.to_string()),
        }
    }
    Regex::new(&(re + "$")).is_ok_and(|r| r.is_match(name))
}

struct Search {
    o: Options,
    re: Regex,
    out: BufWriter<io::Stdout>,
    found: bool,
    failed: bool,
    /// Something was printed, so the next group of lines needs a separator.
    printed: bool,
}

impl Search {
    fn error(&mut self, path: &Path, e: &io::Error) {
        self.failed = true;
        if !self.o.silent {
            let _ = self.out.flush();
            let what = match e.kind() {
                io::ErrorKind::NotFound => "No such file or directory".into(),
                io::ErrorKind::PermissionDenied => "Permission denied".into(),
                _ => e.to_string(),
            };
            eprintln!("grep: {}: {what}", path.display());
        }
    }

    fn path(&mut self, path: &Path, given: bool, names: bool) {
        // Links are followed only where they were named.
        let meta = if given { fs::metadata(path) } else { fs::symlink_metadata(path) };
        let meta = match meta {
            Ok(m) => m,
            Err(e) => return self.error(path, &e),
        };
        let name = path.file_name().unwrap_or(path.as_os_str()).as_bytes().to_vec();
        if meta.is_dir() {
            if !self.o.recursive {
                self.failed = true;
                if !self.o.silent {
                    eprintln!("grep: {}: Is a directory", path.display());
                }
                return;
            }
            if !given && self.o.exclude_dir.iter().any(|g| glob(g, &name)) {
                return;
            }
            let mut inside: Vec<PathBuf> = match fs::read_dir(path) {
                Ok(d) => d.flatten().map(|e| e.path()).collect(),
                Err(e) => return self.error(path, &e),
            };
            inside.sort();
            if given && self.o.implied {
                inside.iter_mut().for_each(|p| *p = p.strip_prefix(".").unwrap_or(p).to_path_buf());
            }
            for p in inside {
                self.path(&p, false, names);
            }
            return;
        }
        let o = &self.o;
        if (!given && !meta.is_file())
            || o.exclude.iter().any(|g| glob(g, &name))
            || (!o.include.is_empty() && !o.include.iter().any(|g| glob(g, &name)))
        {
            return;
        }
        let r = File::open(path).and_then(|f| self.input(BufReader::with_capacity(1 << 16, f), path.as_os_str().as_bytes(), names));
        if let Err(e) = r {
            self.error(path, &e);
        }
    }

    /// Whether to select a line, before `-v`.
    fn matches(&self, line: &[u8]) -> bool {
        self.re.is_match(line)
    }

    fn input(&mut self, mut from: impl BufRead, name: &[u8], names: bool) -> io::Result<()> {
        // A file with a zero byte near the start is not text.
        let binary = from.fill_buf()?.contains(&0);
        let names = self.o.with_name.unwrap_or(names);
        let mut selected = 0;
        let mut number = 0u64;
        let mut earlier: std::collections::VecDeque<(u64, Vec<u8>)> = Default::default();
        let mut after = 0;
        let mut last_printed = 0;
        let context = self.o.before > 0 || self.o.after > 0;
        let mut line = Vec::new();
        while selected < self.o.max || after > 0 {
            line.clear();
            if from.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            number += 1;
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            let hit = selected < self.o.max && self.matches(&line) != self.o.invert;
            if hit {
                self.found = true;
                selected += 1;
                if self.o.quiet {
                    self.finish();
                }
                if self.o.names.is_some() {
                    break;
                }
                if self.o.count {
                    continue;
                }
                if binary {
                    self.out.flush()?;
                    eprintln!("grep: {}: binary file matches", String::from_utf8_lossy(name));
                    return Ok(());
                }
            }
            if self.o.count || self.o.names.is_some() {
                continue;
            }
            if hit {
                let first = earlier.front().map_or(number, |e| e.0);
                if context && self.printed && (last_printed == 0 || first > last_printed + 1) {
                    self.out.write_all(b"--\n")?;
                }
                for (n, l) in std::mem::take(&mut earlier) {
                    self.print(name, names, n, b'-', &l)?;
                }
                if self.o.only {
                    if !self.o.invert {
                        let found: Vec<_> = self.re.find_iter(&line).filter(|m| !m.is_empty()).map(|m| m.range()).collect();
                        for m in found {
                            self.print(name, names, number, b':', &line[m])?;
                        }
                    }
                } else {
                    self.print(name, names, number, b':', &line)?;
                }
                last_printed = number;
                self.printed = true;
                after = self.o.after;
            } else if after > 0 {
                after -= 1;
                if !self.o.only {
                    self.print(name, names, number, b'-', &line)?;
                }
                last_printed = number;
            } else if self.o.before > 0 {
                if earlier.len() == self.o.before {
                    earlier.pop_front();
                }
                earlier.push_back((number, line.clone()));
            }
        }
        if let Some(matching) = self.o.names {
            if (selected > 0) == matching {
                self.out.write_all(name)?;
                self.out.write_all(b"\n")?;
            }
        } else if self.o.count {
            if names {
                self.out.write_all(name)?;
                self.out.write_all(b":")?;
            }
            writeln!(self.out, "{selected}")?;
        }
        Ok(())
    }

    fn print(&mut self, name: &[u8], names: bool, number: u64, separator: u8, line: &[u8]) -> io::Result<()> {
        if names {
            self.out.write_all(name)?;
            self.out.write_all(&[separator])?;
        }
        if self.o.number {
            write!(self.out, "{number}")?;
            self.out.write_all(&[separator])?;
        }
        self.out.write_all(line)?;
        self.out.write_all(b"\n")
    }

    fn finish(&mut self) -> ! {
        let written = self.out.flush().is_ok();
        // As in GNU grep, a match counts more than an error with -q.
        let failed = (self.failed && !(self.o.quiet && self.found)) || !written;
        exit(if failed { 2 } else { !self.found as i32 })
    }
}

fn main() {
    let mut o = Options {
        syntax: Syntax::Basic,
        ignore_case: false,
        invert: false,
        word: false,
        line: false,
        count: false,
        number: false,
        only: false,
        quiet: false,
        silent: false,
        names: None,
        with_name: None,
        recursive: false,
        implied: false,
        max: usize::MAX,
        before: 0,
        after: 0,
        include: vec![],
        exclude: vec![],
        exclude_dir: vec![],
    };
    let mut patterns: Option<Vec<String>> = None;
    let mut rest: Vec<OsString> = Vec::new();
    let mut args = std::env::args_os().skip(1);
    let number = |v: &str| v.parse::<usize>().unwrap_or_else(|_| fail(format!("{v}: invalid number")));
    let from_file = |f: &str| {
        let text = if f == "-" { io::read_to_string(io::stdin()) } else { fs::read_to_string(f) };
        text.unwrap_or_else(|e| fail(format!("{f}: {e}"))).lines().map(str::to_string).collect::<Vec<_>>()
    };
    while let Some(arg) = args.next() {
        let bytes = arg.as_bytes();
        if bytes == b"--" {
            rest.extend(args.by_ref());
            break;
        }
        if bytes.len() < 2 || bytes[0] != b'-' {
            rest.push(arg);
            continue;
        }
        let text = arg.to_string_lossy().into_owned();
        let mut value = |inline: &str| {
            if inline.is_empty() {
                args.next().map(|v| v.to_string_lossy().into_owned()).unwrap_or_else(|| fail(format!("option {text} needs a value\n{USAGE}")))
            } else {
                inline.to_string()
            }
        };
        // Long options become short ones.
        let short = if let Some(long) = text.strip_prefix("--") {
            let (name, v) = long.split_once('=').unwrap_or((long, ""));
            match name {
                "include" => { o.include.push(value(v)); continue }
                "exclude" => { o.exclude.push(value(v)); continue }
                "exclude-dir" => { o.exclude_dir.push(value(v)); continue }
                "color" | "colour" | "line-buffered" => continue,
                "help" => { println!("{USAGE}"); return }
                "version" => { println!("grep (WorkerOS) {}", env!("CARGO_PKG_VERSION")); return }
                "regexp" => format!("e{}", value(v)),
                "file" => format!("f{}", value(v)),
                "max-count" => format!("m{}", value(v)),
                "after-context" => format!("A{}", value(v)),
                "before-context" => format!("B{}", value(v)),
                "context" => format!("C{}", if v.is_empty() { "2" } else { v }),
                "extended-regexp" => "E".into(),
                "fixed-strings" => "F".into(),
                "basic-regexp" => "G".into(),
                "ignore-case" => "i".into(),
                "invert-match" => "v".into(),
                "word-regexp" => "w".into(),
                "line-regexp" => "x".into(),
                "count" => "c".into(),
                "line-number" => "n".into(),
                "only-matching" => "o".into(),
                "quiet" | "silent" => "q".into(),
                "no-messages" => "s".into(),
                "files-with-matches" => "l".into(),
                "files-without-match" => "L".into(),
                "with-filename" => "H".into(),
                "no-filename" => "h".into(),
                "recursive" | "dereference-recursive" => "r".into(),
                "text" => "a".into(),
                _ => fail(format!("unrecognized option '{text}'\n{USAGE}")),
            }
        } else {
            text[1..].to_string()
        };
        if short.bytes().all(|b| b.is_ascii_digit()) {
            (o.before, o.after) = (number(&short), number(&short));
            continue;
        }
        let letters = short.char_indices();
        for (at, c) in letters {
            let inline = &short[at + c.len_utf8()..];
            match c {
                'E' => o.syntax = Syntax::Extended,
                'F' => o.syntax = Syntax::Fixed,
                'G' => o.syntax = Syntax::Basic,
                'i' | 'y' => o.ignore_case = true,
                'v' => o.invert = true,
                'w' => o.word = true,
                'x' => o.line = true,
                'c' => o.count = true,
                'n' => o.number = true,
                'o' => o.only = true,
                'q' => o.quiet = true,
                's' => o.silent = true,
                'l' => o.names = Some(true),
                'L' => o.names = Some(false),
                'H' => o.with_name = Some(true),
                'h' => o.with_name = Some(false),
                'r' | 'R' => o.recursive = true,
                'a' | 'I' => {}
                'e' | 'f' | 'm' | 'A' | 'B' | 'C' => {
                    // The long forms already have their value, which may be empty.
                    let v = if text.starts_with("--") { inline.to_string() } else { value(inline) };
                    match c {
                        'e' => patterns.get_or_insert_default().extend(v.split('\n').map(str::to_string)),
                        'f' => patterns.get_or_insert_default().extend(from_file(&v)),
                        'm' => o.max = number(&v),
                        'A' => o.after = number(&v),
                        'B' => o.before = number(&v),
                        _ => (o.before, o.after) = (number(&v), number(&v)),
                    }
                    break;
                }
                c => fail(format!("invalid option -- '{c}'\n{USAGE}")),
            }
        }
    }
    let patterns = patterns.unwrap_or_else(|| {
        if rest.is_empty() {
            fail(USAGE);
        }
        String::from_utf8_lossy(&rest.remove(0).into_vec()).split('\n').map(str::to_string).collect()
    });
    let parts: Result<Vec<_>, _> = patterns.iter().map(|p| translate(p, o.syntax).map(|p| format!("(?:{p})"))).collect();
    // No patterns at all, from an empty file, match nothing.
    let mut whole = if patterns.is_empty() { r"[^\s\S]".into() } else { parts.unwrap_or_else(|e| fail(e)).join("|") };
    if o.line {
        whole = format!("^(?:{whole})$");
    } else if o.word {
        whole = format!(r"(?:\b{{start-half}})(?:{whole})(?:\b{{end-half}})");
    }
    let re = RegexBuilder::new(&whole).case_insensitive(o.ignore_case).size_limit(64 << 20).build();
    let re = re.unwrap_or_else(|e| fail(e.to_string().lines().last().unwrap_or("invalid pattern")));

    if rest.is_empty() {
        o.implied = o.recursive;
        rest.push(if o.recursive { "." } else { "-" }.into());
    }
    let names = rest.len() > 1 || o.recursive;
    let mut s = Search { o, re, out: BufWriter::new(io::stdout()), found: false, failed: false, printed: false };
    if s.o.max == 0 {
        exit(1);
    }
    for f in &rest {
        if f == "-" {
            if let Err(e) = s.input(io::stdin().lock(), b"(standard input)", names) {
                s.error(Path::new("(standard input)"), &e);
            }
        } else {
            s.path(Path::new(f), true, names);
        }
    }
    s.finish();
}
