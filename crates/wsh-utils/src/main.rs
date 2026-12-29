//! WorkerOS coreutils from uutils, as one multicall binary.
//!
//! Dispatches on the invoked name (the basename of argv[0]); `coreutils NAME
//! ARGS...` is the explicit form. Each `uumain` expects the command name first,
//! so argv passes through unchanged.

use std::ffi::OsString;
use std::process::exit;

/// One dispatch arm per vendored utility; adding a utility is one Cargo
/// dependency line plus one row here.
macro_rules! dispatch {
    ($name:expr, $args:expr, { $($util:literal => $krate:ident),+ $(,)? }) => {
        match $name {
            $($util => Some($krate::uumain($args)),)+
            _ => None,
        }
    };
}

fn run(name: &str, args: impl Iterator<Item = OsString> + 'static) -> Option<i32> {
    dispatch!(name, args, {
        "base32" => uu_base32,
        "base64" => uu_base64,
        "basename" => uu_basename,
        "cat" => uu_cat,
        "chmod" => uu_chmod,
        "cksum" => uu_cksum,
        "comm" => uu_comm,
        "cp" => uu_cp,
        "cut" => uu_cut,
        "date" => uu_date,
        "dd" => uu_dd,
        "dirname" => uu_dirname,
        "echo" => uu_echo,
        "env" => uu_env,
        "expand" => uu_expand,
        "false" => uu_false,
        "fold" => uu_fold,
        "head" => uu_head,
        "join" => uu_join,
        "ln" => uu_ln,
        "ls" => uu_ls,
        "mkdir" => uu_mkdir,
        "mktemp" => uu_mktemp,
        "mv" => uu_mv,
        "nl" => uu_nl,
        "od" => uu_od,
        "paste" => uu_paste,
        "printf" => uu_printf,
        "pwd" => uu_pwd,
        "readlink" => uu_readlink,
        "realpath" => uu_realpath,
        "rm" => uu_rm,
        "rmdir" => uu_rmdir,
        "seq" => uu_seq,
        "shuf" => uu_shuf,
        "sleep" => uu_sleep,
        "sort" => uu_sort,
        "split" => uu_split,
        "tail" => uu_tail,
        "tee" => uu_tee,
        "touch" => uu_touch,
        "tr" => uu_tr,
        "true" => uu_true,
        "truncate" => uu_truncate,
        "uname" => uu_uname,
        "unexpand" => uu_unexpand,
        "uniq" => uu_uniq,
        "wc" => uu_wc,
        "yes" => uu_yes,
    })
}

fn basename(path: &OsString) -> String {
    let s = path.to_string_lossy();
    s.rsplit('/').next().unwrap_or(&s).to_string()
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().collect();
    let invoked = args.first().map(basename).unwrap_or_default();

    // Invoked as a utility name (via its /bin symlink): pass argv through.
    if invoked != "coreutils" {
        match run(&invoked, args.clone().into_iter()) {
            Some(code) => exit(code),
            None => {
                eprintln!("coreutils: '{invoked}' is not a vendored utility");
                exit(127);
            }
        }
    }

    // Explicit form: `coreutils NAME ARGS…` (argv[0] becomes the utility name).
    if args.len() < 2 {
        eprintln!("usage: coreutils NAME [ARGS]…");
        exit(2);
    }
    let name = basename(&args[1]);
    match run(&name, args.into_iter().skip(1)) {
        Some(code) => exit(code),
        None => {
            eprintln!("coreutils: '{name}' is not a vendored utility");
            exit(127);
        }
    }
}
