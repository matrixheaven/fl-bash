use super::*;

// ----------------------------------------------------------------- test

pub fn test_unary(sh: &Shell, io: &Io, op: &str, a: &str) -> bool {
    match op {
        "-n" => return !a.is_empty(),
        "-z" => return a.is_empty(),
        "-t" | "-o" | "-v" | "-R" => {}
        _ if a.is_empty() => return false,
        _ => {}
    }
    #[cfg(windows)]
    {
        if matches!(a, "/dev/null" | "/dev/zero" | "/dev/urandom" | "/dev/random") {
            return matches!(op, "-e" | "-a" | "-c" | "-r" | "-w");
        }
        let dev_fd = match a {
            "/dev/stdin" => Some(0usize),
            "/dev/stdout" => Some(1usize),
            "/dev/stderr" => Some(2usize),
            _ => a.strip_prefix("/dev/fd/").and_then(|n| n.parse::<usize>().ok()),
        };
        if let Some(fd_num) = dev_fd {
            let Some(f) = io.get_fd(fd_num) else {
                return false;
            };
            use std::os::windows::io::AsRawHandle;
            let ftype = unsafe {
                windows_sys::Win32::Storage::FileSystem::GetFileType(f.as_raw_handle() as _)
            };
            return match op {
                "-e" | "-a" => true,
                "-f" => ftype == 1 /* FILE_TYPE_DISK */,
                "-c" => ftype == 2 /* FILE_TYPE_CHAR */,
                "-p" => ftype == 3 /* FILE_TYPE_PIPE */,
                "-s" => ftype == 1 && f.metadata().map(|m| m.len() > 0).unwrap_or(false),
                "-r" => fd_num == 0 || (fd_num >= 3 && (ftype == 1 || ftype == 3)),
                "-w" => fd_num == 1 || fd_num == 2 || (fd_num >= 3 && f.metadata().map(|m| !m.permissions().readonly()).unwrap_or(true)),
                _ => false,
            };
        }
    }
    #[cfg(unix)]
    if matches!(op, "-e" | "-a" | "-b" | "-c" | "-d" | "-f" | "-p" | "-s" | "-S") {
        use std::os::unix::fs::FileTypeExt;
        let fd = match a {
            "/dev/stdin" => Some(0),
            "/dev/stdout" => Some(1),
            "/dev/stderr" => Some(2),
            _ => a.strip_prefix("/dev/fd/").and_then(|n| n.parse::<usize>().ok()),
        };
        if let Some(fd) = fd {
            return io.get_fd(fd).and_then(|file| file.metadata().ok()).is_some_and(|m| match op {
                "-e" | "-a" => true,
                "-b" => m.file_type().is_block_device(),
                "-c" => m.file_type().is_char_device(),
                "-d" => m.is_dir(),
                "-f" => m.is_file(),
                "-p" => m.file_type().is_fifo(),
                "-S" => m.file_type().is_socket(),
                _ => m.len() > 0,
            });
        }
    }
    let p = || path::resolve(&sh.cwd, a);
    match op {
        "-e" | "-a" => p().exists(),
        "-f" => p().is_file(),
        "-d" => p().is_dir(),
        "-s" => p().metadata().map(|m| m.len() > 0).unwrap_or(false),
        "-L" | "-h" => p().symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false),
        "-r" => {
            let pp = p();
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                std::ffi::CString::new(pp.as_os_str().as_bytes())
                    .map_or(false, |cs| unsafe { libc::access(cs.as_ptr(), libc::R_OK) == 0 })
            }
            #[cfg(not(unix))]
            {
                pp.exists() && (std::fs::File::open(&pp).is_ok() || pp.is_dir())
            }
        }
        "-w" => {
            let pp = p();
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                std::ffi::CString::new(pp.as_os_str().as_bytes())
                    .map_or(false, |cs| unsafe { libc::access(cs.as_ptr(), libc::W_OK) == 0 })
            }
            #[cfg(not(unix))]
            {
                pp.metadata().map(|m| !m.permissions().readonly()).unwrap_or(false)
            }
        }
        "-x" => {
            let pp = p();
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                std::ffi::CString::new(pp.as_os_str().as_bytes())
                    .map_or(false, |cs| unsafe { libc::access(cs.as_ptr(), libc::X_OK) == 0 })
            }
            #[cfg(not(unix))]
            {
                if pp.is_dir() {
                    return true;
                }
                let ext = pp.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                pp.is_file() && (matches!(ext.as_str(), "exe" | "bat" | "cmd" | "com" | "ps1" | "sh") || {
                    let mut b = [0u8; 2];
                    std::fs::File::open(&pp).and_then(|mut f| f.read_exact(&mut b)).is_ok() && &b == b"#!"
                })
            }
        }
        "-p" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                p().metadata().map(|m| m.file_type().is_fifo()).unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                false
            }
        }
        "-S" | "-b" | "-c" | "-u" | "-g" | "-k" | "-G" | "-N" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::{FileTypeExt, MetadataExt};
                let m = match p().metadata() {
                    Ok(m) => m,
                    Err(_) => return false,
                };
                match op {
                    "-S" => m.file_type().is_socket(),
                    "-b" => m.file_type().is_block_device(),
                    "-c" => m.file_type().is_char_device(),
                    "-u" => m.mode() & 0o4000 != 0,
                    "-g" => m.mode() & 0o2000 != 0,
                    "-k" => m.mode() & 0o1000 != 0,
                    "-G" => m.gid() == unsafe { libc::getegid() },
                    _ => m.mtime() > m.atime(),
                }
            }
            #[cfg(not(unix))]
            {
                op == "-c" && a == "/dev/null"
            }
        }
        "-O" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                p().metadata().map(|m| m.uid() == unsafe { libc::geteuid() }).unwrap_or(false)
            }
            #[cfg(not(unix))]
            {
                p().exists()
            }
        }
        "-t" => {
            use std::io::IsTerminal;
            match a.parse::<usize>() {
                Ok(n) => io.get_fd(n).is_some_and(|f| f.is_terminal()),
                _ => false,
            }
        }
        "-o" => match a {
            "allexport" => sh.opts.allexport,
            "braceexpand" => !sh.opts.nobraceexpand,
            "errexit" => sh.opts.errexit,
            "errtrace" => sh.opts.errtrace,
            "posix" => sh.opts.posix,
            "functrace" => sh.opts.functrace,
            "hashall" => !sh.opts.nohash,
            "histexpand" => sh.opts.histexpand,
            "interactive-comments" => !sh.opts.no_interactive_comments,
            "history" => sh.opts.history_enabled(),
            "ignoreeof" => sh.opts.ignoreeof,
            "emacs" => sh.opts.edit_mode.emacs(sh.opts.interactive),
            "vi" => sh.opts.edit_mode == crate::interactive::EditMode::Vi,
            "keyword" => sh.opts.keyword,
            "verbose" => sh.opts.verbose,
            "onecmd" => sh.opts.onecmd,
            "monitor" => sh.opts.monitor,
            "notify" => sh.opts.notify,
            "physical" => sh.opts.physical,
            "noclobber" => sh.opts.noclobber,
            "noexec" => sh.opts.noexec,
            "noglob" => sh.opts.noglob,
            "nounset" => sh.opts.nounset,
            "pipefail" => sh.opts.pipefail,
            "xtrace" => sh.opts.xtrace,
            _ => false,
        },
        // `-v 'a[SUB]'` was evaluated before the test ran (test_v_elems)
        "-v" if a.contains('[') => sh.rare.as_deref().and_then(|r| r.test_v.iter().find(|(n, _)| n == a)).is_some_and(|(_, b)| *b),
        "-v" => sh.is_set(a),
        "-R" => sh.is_nameref(a),
        _ => false,
    }
}

/// `test -v 'a[SUB]'`: evaluate each array-element operand up front with the shell writable
/// (arithmetic errors end the script like bash's), so the read-only test can look it up.
pub(super) fn test_v_elems(sh: &mut Shell, args: &[String], io: &Io) -> R<()> {
    if let Some(r) = sh.rare.as_deref_mut() {
        r.test_v.clear();
    }
    for w in args.windows(2) {
        if w[0] == "-v" && w[1].contains('[') && !sh.rare.as_deref().is_some_and(|r| r.test_v.iter().any(|(n, _)| n == &w[1])) {
            let b = sh.var_test_set(&w[1], io, false)?;
            sh.rare.get_or_insert_with(Default::default).test_v.push((w[1].clone(), b));
        }
    }
    Ok(())
}

pub fn test_binary(sh: &Shell, op: &str, l: &str, r: &str) -> Option<bool> {
    let int = |s: &str| -> Option<i64> { s.trim().parse::<i64>().ok() };
    Some(match op {
        "=" | "==" => l == r,
        "!=" => l != r,
        "<" => l < r,
        ">" => l > r,
        "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
            let (a, b) = (int(l)?, int(r)?);
            match op {
                "-eq" => a == b,
                "-ne" => a != b,
                "-lt" => a < b,
                "-le" => a <= b,
                "-gt" => a > b,
                _ => a >= b,
            }
        }
        "-nt" | "-ot" => {
            let m = |s: &str| {
                if s.is_empty() { return None; }
                path::resolve(&sh.cwd, s).metadata().and_then(|m| m.modified()).ok()
            };
            match (m(l), m(r)) {
                (Some(a), Some(b)) => {
                    if op == "-nt" {
                        a > b
                    } else {
                        a < b
                    }
                }
                (Some(_), None) => op == "-nt",
                (None, Some(_)) => op == "-ot",
                _ => false,
            }
        }
        "-ef" => {
            if l.is_empty() || r.is_empty() {
                false
            } else {
                let pl = path::resolve(&sh.cwd, l);
                let pr = path::resolve(&sh.cwd, r);
                crate::runtime::files::same_file_id(&pl, &pr, true, true)
            }
        }
        _ => return None,
    })
}

const UNARY: &[&str] = &[
    "-n", "-z", "-e", "-a", "-f", "-d", "-s", "-L", "-h", "-r", "-w", "-x", "-p", "-S", "-b", "-c", "-u", "-g", "-k", "-G",
    "-N", "-O", "-t", "-o", "-v", "-R",
];
const BINARY: &[&str] = &["=", "==", "!=", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "-nt", "-ot", "-ef"];

struct TestP<'a> {
    a: &'a [String],
    i: usize,
    err: Option<String>,
}

pub(super) fn test_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let r = test_eval(sh, io, args);
    match r {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            sh.err_kv(io, "test", &(e));
            2
        }
    }
}

fn test_eval(sh: &Shell, io: &Io, a: &[String]) -> Result<bool, String> {
    let s = |i: usize| a[i].as_str();
    match a.len() {
        0 => return Ok(false),
        1 => return Ok(!a[0].is_empty()),
        2 => {
            if s(0) == "!" {
                return Ok(a[1].is_empty());
            }
            if UNARY.contains(&s(0)) {
                return Ok(test_unary(sh, io, s(0), s(1)));
            }
            return Err(format!("{}: unary operator expected", s(0)));
        }
        3 => {
            if BINARY.contains(&s(1)) {
                return test_binary(sh, s(1), s(0), s(2)).ok_or_else(|| format!("{}: integer expression expected", if s(0).trim().parse::<i64>().is_err() { s(0) } else { s(2) }));
            }
            if s(1) == "-a" || s(1) == "-o" {
                let (l, r) = (!a[0].is_empty(), !a[2].is_empty());
                return Ok(if s(1) == "-a" { l && r } else { l || r });
            }
            if s(0) == "!" {
                return test_eval(sh, io, &a[1..]).map(|b| !b);
            }
            if s(0) == "(" && s(2) == ")" {
                return Ok(!a[1].is_empty());
            }
            return Err(format!("{}: binary operator expected", s(1)));
        }
        4 if s(0) == "!" => return test_eval(sh, io, &a[1..]).map(|b| !b),
        4 if s(0) == "(" && s(3) == ")" => return test_eval(sh, io, &a[1..3]),
        _ => {}
    }
    let mut p = TestP { a, i: 0, err: None };
    let v = test_or(sh, io, &mut p);
    if let Some(e) = p.err {
        return Err(e);
    }
    if p.i < a.len() {
        return Err("too many arguments".into());
    }
    Ok(v)
}

fn test_or(sh: &Shell, io: &Io, p: &mut TestP) -> bool {
    let mut v = test_and(sh, io, p);
    while p.i < p.a.len() && p.a[p.i] == "-o" {
        p.i += 1;
        let r = test_and(sh, io, p);
        v = v || r;
    }
    v
}
fn test_and(sh: &Shell, io: &Io, p: &mut TestP) -> bool {
    let mut v = test_not(sh, io, p);
    while p.i < p.a.len() && p.a[p.i] == "-a" {
        p.i += 1;
        let r = test_not(sh, io, p);
        v = v && r;
    }
    v
}
fn test_not(sh: &Shell, io: &Io, p: &mut TestP) -> bool {
    if p.i < p.a.len() && p.a[p.i] == "!" {
        p.i += 1;
        return !test_not(sh, io, p);
    }
    test_prim(sh, io, p)
}
fn test_prim(sh: &Shell, io: &Io, p: &mut TestP) -> bool {
    let a = p.a;
    if p.i >= a.len() {
        p.err = Some("argument expected".into());
        return false;
    }
    if a[p.i] == "(" {
        p.i += 1;
        let v = test_or(sh, io, p);
        if p.i < a.len() && a[p.i] == ")" {
            p.i += 1;
        } else {
            p.err = Some("`)' expected".into());
        }
        return v;
    }
    if p.i + 2 < a.len() + 0 && p.i + 2 <= a.len() - 1 && BINARY.contains(&a[p.i + 1].as_str()) {
        let r = test_binary(sh, &a[p.i + 1], &a[p.i], &a[p.i + 2]);
        p.i += 3;
        return match r {
            Some(b) => b,
            None => {
                p.err = Some("integer expression expected".into());
                false
            }
        };
    }
    if UNARY.contains(&a[p.i].as_str()) && p.i + 1 < a.len() {
        let v = test_unary(sh, io, &a[p.i], &a[p.i + 1]);
        p.i += 2;
        return v;
    }
    let v = !a[p.i].is_empty();
    p.i += 1;
    v
}
