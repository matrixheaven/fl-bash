use super::*;

fn fmt_dir_entry(sh: &Shell, d: &Path, long: bool) -> String {
    let s = path::to_posix(d);
    if !long {
        if let Some(h) = sh.get_str("HOME") {
            let h = h.trim_end_matches('/');
            if !h.is_empty() {
                if s == h {
                    return "~".to_string();
                }
                if let Some(rest) = s.strip_prefix(h) {
                    if rest.starts_with('/') {
                        return format!("~{}", rest);
                    }
                }
            }
        }
    }
    s
}

fn dir_stack_entries(sh: &Shell) -> Vec<PathBuf> {
    let mut v = vec![sh.cwd.clone()];
    if let Some(r) = sh.rare.as_deref() {
        for d in r.dir_stack.iter().rev() {
            v.push(d.clone());
        }
    }
    v
}

#[inline(never)]
fn print_dirs(sh: &Shell, io: &Io) {
    let v: Vec<String> = dir_stack_entries(sh).iter().map(|d| fmt_dir_entry(sh, d, false)).collect();
    io.out(&v.join(" "));
    io.out("\n");
}

fn parse_stack_offset(arg: &str) -> Option<(bool /* from_top */, usize)> {
    let (from_top, rest) = if let Some(r) = arg.strip_prefix('+') {
        (true, r)
    } else if let Some(r) = arg.strip_prefix('-') {
        (false, r)
    } else {
        return None;
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok().map(|n| (from_top, n))
}

fn resolve_stack_index(from_top: bool, n: usize, len: usize) -> Option<usize> {
    if n >= len {
        None
    } else if from_top {
        Some(n)
    } else {
        Some(len - 1 - n)
    }
}

#[inline(never)]
pub(super) fn pushd_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut no_cd = false;
    let mut operands: Vec<&str> = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && a == "-n" {
            no_cd = true;
            continue;
        }
        if !done && a.starts_with('-') && a.len() > 1 && parse_stack_offset(a).is_none() {
            sh.err_kv2(io, "pushd", &(a), "invalid option");
            return 2;
        }
        operands.push(a.as_str());
    }
    if operands.len() > 1 {
        sh.errmsg(io, "pushd: too many arguments");
        return 1;
    }
    if operands.is_empty() {
        let len = 1 + sh.rare.as_deref().map(|r| r.dir_stack.len()).unwrap_or(0);
        if len < 2 {
            sh.errmsg(io, "pushd: no other directory");
            return 1;
        }
        if no_cd {
            return 0;
        }
        let target_path = sh.rare.as_deref().and_then(|r| r.dir_stack.last()).unwrap();
        let target_str = path::to_posix(target_path);
        let old = sh.cwd.clone();
        let st = cd_impl(sh, &target_str, false, false, "pushd", io);
        if st != 0 {
            return st;
        }
        *sh.rare.as_deref_mut().unwrap().dir_stack.last_mut().unwrap() = old;
        print_dirs(sh, io);
        return 0;
    }
    let op = operands[0];
    if !done {
        if let Some((from_top, n)) = parse_stack_offset(op) {
            let mut full = dir_stack_entries(sh);
            let Some(idx) = resolve_stack_index(from_top, n, full.len()) else {
                sh.err_kv2(io, "pushd", &(op), "directory stack index out of range");
                return 1;
            };
            full.rotate_left(idx);
            if no_cd {
                // Keep cwd as slot 0; store rotated slots 1.. in dir_stack (reversed), no output (matches Bash).
                let new_stack: Vec<PathBuf> = full[1..].iter().rev().cloned().collect();
                sh.rare.get_or_insert_with(Default::default).dir_stack = new_stack;
                return 0;
            }
            let target_str = path::to_posix(&full[0]);
            let st = cd_impl(sh, &target_str, false, false, "pushd", io);
            if st != 0 {
                return st;
            }
            let new_stack: Vec<PathBuf> = full[1..].iter().rev().cloned().collect();
            sh.rare.get_or_insert_with(Default::default).dir_stack = new_stack;
            print_dirs(sh, io);
            return 0;
        }
    }
    if no_cd {
        // Bash `pushd -n dir` stores dir as-is at index 1 without changing cwd or checking existence.
        sh.rare.get_or_insert_with(Default::default).dir_stack.push(PathBuf::from(op));
        print_dirs(sh, io);
        return 0;
    }
    let old = sh.cwd.clone();
    let st = cd_impl(sh, op, false, true, "pushd", io);
    if st == 0 {
        sh.rare.get_or_insert_with(Default::default).dir_stack.push(old);
        print_dirs(sh, io);
    }
    st
}

#[inline(never)]
pub(super) fn popd_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut no_cd = false;
    let mut offset: Option<(&str, bool, usize)> = None;
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && a == "-n" {
            no_cd = true;
            continue;
        }
        if let Some((from_top, n)) = parse_stack_offset(a) {
            offset = Some((a.as_str(), from_top, n));
            continue;
        }
        if !done && a.starts_with('-') && a.len() > 1 {
            sh.err_kv2(io, "popd", &(a), "invalid option");
            return 2;
        }
        sh.err_kv2(io, "popd", &(a), "invalid argument");
        return 2;
    }
    let stack_len = sh.rare.as_deref().map(|r| r.dir_stack.len()).unwrap_or(0);
    if stack_len == 0 {
        sh.errmsg(io, "popd: directory stack empty");
        return 1;
    }
    let total_len = 1 + stack_len;
    let (raw, from_top, n) = offset.unwrap_or(("+0", true, 0));
    let Some(idx) = resolve_stack_index(from_top, n, total_len) else {
        sh.err_kv2(io, "popd", &(raw), "directory stack index out of range");
        return 1;
    };
    if idx == 0 {
        if no_cd {
            // `popd -n` / `popd -n +0`: drop entry 1 without changing cwd.
            sh.rare.as_deref_mut().unwrap().dir_stack.pop();
            print_dirs(sh, io);
            return 0;
        }
        let target = sh.rare.as_deref().unwrap().dir_stack.last().unwrap().clone();
        let target_str = path::to_posix(&target);
        let st = cd_impl(sh, &target_str, false, false, "popd", io);
        if st != 0 {
            return st;
        }
        sh.rare.as_deref_mut().unwrap().dir_stack.pop();
        print_dirs(sh, io);
        return 0;
    }
    // idx > 0: remove entry at index idx from stack (dir_stack is stored reversed).
    let rev_pos = stack_len - idx;
    sh.rare.as_deref_mut().unwrap().dir_stack.remove(rev_pos);
    print_dirs(sh, io);
    0
}

#[inline(never)]
pub(super) fn dirs_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let (mut clear, mut long, mut per_line, mut verbose) = (false, false, false, false);
    let mut offset: Option<(&str, bool, usize)> = None;
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && (a.starts_with('+') || a.starts_with('-')) {
            if let Some((from_top, n)) = parse_stack_offset(a) {
                offset = Some((a.as_str(), from_top, n));
                continue;
            }
            if a.starts_with('-') && a.len() > 1 {
                for c in a[1..].chars() {
                    match c {
                        'c' => clear = true,
                        'l' => long = true,
                        'p' => per_line = true,
                        'v' => {
                            verbose = true;
                            per_line = true;
                        }
                        _ => {
                            sh.errf(io, format_args!("dirs: -{}: invalid option", c));
                            return 2;
                        }
                    }
                }
                continue;
            }
        }
        sh.err_kv2(io, "dirs", &(a), "invalid number");
        return 1;
    }
    if clear {
        if let Some(r) = sh.rare.as_deref_mut() {
            r.dir_stack.clear();
        }
        return 0;
    }
    let full = dir_stack_entries(sh);
    let mut out = String::new();
    if let Some((raw, from_top, n)) = offset {
        let Some(idx) = resolve_stack_index(from_top, n, full.len()) else {
            sh.err_kv2(io, "dirs", &(raw), "directory stack index out of range");
            return 1;
        };
        let disp = fmt_dir_entry(sh, &full[idx], long);
        use std::fmt::Write as _;
        if verbose {
            let _ = writeln!(out, "{:2}  {}", idx, disp);
        } else {
            let _ = writeln!(out, "{}", disp);
        }
        return write_stdout(sh, "dirs", io, out.as_bytes());
    }
    if per_line {
        use std::fmt::Write as _;
        for (i, d) in full.iter().enumerate() {
            let disp = fmt_dir_entry(sh, d, long);
            if verbose {
                let _ = writeln!(out, "{:2}  {}", i, disp);
            } else {
                let _ = writeln!(out, "{}", disp);
            }
        }
    } else {
        let v: Vec<String> = full.iter().map(|d| fmt_dir_entry(sh, d, long)).collect();
        out.push_str(&v.join(" "));
        out.push('\n');
    }
    write_stdout(sh, "dirs", io, out.as_bytes())
}

// -------------------------------------------------------------------- cd

fn canonicalize_clean(p: &Path) -> std::io::Result<PathBuf> {
    let c = std::fs::canonicalize(p)?;
    #[cfg(windows)]
    {
        let s = c.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            if !stripped.starts_with("UNC\\") {
                return Ok(PathBuf::from(stripped));
            }
        }
    }
    Ok(c)
}

pub(crate) fn pwd_value(sh: &Shell, args: &[String]) -> std::io::Result<String> {
    let physical = args.iter().rev().find_map(|arg| match arg.as_str() {
        "-P" => Some(true),
        "-L" => Some(false),
        _ => None,
    }).unwrap_or(sh.opts.physical);
    if physical {
        Ok(path::to_posix(&canonicalize_clean(&sh.cwd)?))
    } else {
        Ok(path::to_posix(&sh.cwd))
    }
}

fn cd_allows_cdpath(target: &str) -> bool {
    if target.is_empty() || target == "-" || target == "." || target == ".." {
        return false;
    }
    if target.starts_with('/') || target.starts_with("./") || target.starts_with("../") {
        return false;
    }
    if path::IS_WIN {
        let b = target.as_bytes();
        if target.starts_with('\\') || target.starts_with(".\\") || target.starts_with("..\\") {
            return false;
        }
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return false;
        }
    }
    true
}

fn cd_logical_path(cwd: &Path, target: &str) -> Result<PathBuf, &'static str> {
    let raw = path::resolve(cwd, target);
    let mut cur = PathBuf::new();
    for comp in raw.components() {
        use std::path::Component::*;
        match comp {
            Prefix(_) | RootDir => cur.push(comp.as_os_str()),
            CurDir => {}
            Normal(s) => cur.push(s),
            ParentDir => {
                match std::fs::metadata(&cur) {
                    Ok(m) if m.is_dir() => {
                        cur.pop();
                    }
                    Ok(_) => return Err("Not a directory"),
                    Err(e) if cur == cwd && target == ".." && e.kind() == std::io::ErrorKind::NotFound => {
                        cur.pop();
                    }
                    Err(_) => return Err("No such file or directory"),
                }
            }
        }
    }
    if cur.as_os_str().is_empty() {
        cur.push(".");
    }
    Ok(cur)
}

fn cd_target(sh: &Shell, target: &str, physical: bool, resolved: Option<std::path::PathBuf>)
    -> Result<std::path::PathBuf, &'static str>
{
    let mut err_why: Option<&'static str> = None;
    let p = match resolved {
        Some(dir) => dir,
        None => {
            let cand = path::resolve(&sh.cwd, target);
            if physical {
                match path::resolve_checked(&sh.cwd, target).and_then(|p| canonicalize_clean(&p)) {
                    Ok(c) => c,
                    Err(e) => {
                        err_why = Some(match e.kind() {
                            std::io::ErrorKind::NotADirectory => "Not a directory",
                            std::io::ErrorKind::PermissionDenied => "Permission denied",
                            _ => "No such file or directory",
                        });
                        path::normalize(&cand)
                    }
                }
            } else {
                match cd_logical_path(&sh.cwd, target) {
                    Ok(norm) if norm.is_dir() => norm,
                    Ok(norm) => {
                        // Logical target did not resolve to a directory (e.g. `link/../sub`):
                        // Bash falls back to physical resolution before failing.
                        if let Ok(phys) = canonicalize_clean(&cand) {
                            if phys.is_dir() {
                                phys
                            } else {
                                norm
                            }
                        } else {
                            norm
                        }
                    }
                    Err(why) => {
                        err_why = Some(why);
                        path::normalize(&cand)
                    }
                }
            }
        }
    };
    if err_why.is_some() || !p.is_dir() {
        let why = err_why.unwrap_or_else(|| if p.exists() { "Not a directory" } else { "No such file or directory" });
        return Err(why);
    }
    std::fs::read_dir(&p).map_err(|_| "Permission denied")?;
    Ok(p)
}

fn cd_impl(sh: &mut Shell, target: &str, physical: bool, use_cdpath: bool, cmd_name: &str, io: &Io) -> i32 {
    let mut print = false;
    let mut resolved: Option<PathBuf> = None;

    if use_cdpath && cd_allows_cdpath(target) {
        if let Some(cdpath) = sh.get_str("CDPATH") {
            if !cdpath.is_empty() {
                for entry in &crate::shell::split_path_list(&cdpath) {
                    let base = if entry.is_empty() { sh.cwd.clone() } else { path::resolve(&sh.cwd, entry) };
                    let cand = path::resolve(&base, target);
                    let check = if physical {
                        path::resolve_checked(&base, target).and_then(|p| canonicalize_clean(&p)).ok()
                    } else {
                        match cd_logical_path(&base, target) {
                            Ok(norm) if norm.is_dir() => Some(norm),
                            _ => canonicalize_clean(&cand).ok().filter(|d| d.is_dir()),
                        }
                    };
                    if let Some(dir) = check {
                        if dir.is_dir() && std::fs::read_dir(&dir).is_ok() {
                            if !entry.is_empty() {
                                print = true;
                            }
                            resolved = Some(dir);
                            break;
                        }
                    }
                }
            }
        }
    }

    let p = match cd_target(sh, target, physical, resolved) {
        Ok(dir) => dir,
        Err(why) => {
            // A variable is a literal fallback, never a second CDPATH search.
            if cmd_name == "cd" && use_cdpath && sh.opts.shopt_enabled("cdable_vars") {
                if let Some(value) = sh.get_str(target) {
                    if let Ok(dir) = cd_target(sh, &value, physical, None) {
                        if !sh.set_cwd(dir, io) { return 1; }
                        io.outf(format_args!("{}\n", value));
                        return 0;
                    }
                }
            }
            if cmd_name == "cd" && use_cdpath && sh.opts.interactive && sh.opts.shopt_enabled("cdspell")
                && why == "No such file or directory" {
                let choices = crate::dirspell::directories(&sh.cwd, target, None);
                match choices.as_slice() {
                    [corrected] => {
                        if let Ok(dir) = cd_target(sh, corrected, physical, None) {
                            if !sh.set_cwd(dir, io) { return 1; }
                            io.outf(format_args!("{}\n", corrected));
                            return 0;
                        }
                    }
                    [] => {}
                    _ => {
                        sh.errf(io, format_args!("cd: {}: ambiguous directory", target));
                        return 1;
                    }
                }
            }
            sh.errf(io, format_args!("{}: {}: {}", cmd_name, target, why));
            return 1;
        }
    };
    let cwd_ok = sh.set_cwd(p, io);
    if print {
        io.outf(format_args!("{}\n", path::to_posix(&sh.cwd)));
    }
    if cwd_ok { 0 } else { 1 }
}

#[inline(never)]
pub(crate) fn auto_cd(sh: &mut Shell, argv: &[String], io: &Io) -> i32 {
    let mut args = vec!["--".to_owned()];
    args.extend_from_slice(argv);
    let display = args.iter().map(|a| crate::shell::quote_for_trace(a)).collect::<Vec<_>>().join(" ");
    io.errf(format_args!("cd {display}\n"));
    cd(sh, &args, io)
}

#[inline(never)]
pub(super) fn cd(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut physical = sh.opts.physical;
    let mut operands: Vec<&String> = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'L' => physical = false,
                    'P' => physical = true,
                    'e' | '@' => {}
                    _ => {
                        sh.errf(io, format_args!("cd: -{}: invalid option", c));
                        return 2;
                    }
                }
            }
            continue;
        }
        operands.push(a);
    }
    let mut print = false;
    let mut use_cdpath = true;
    let target = match operands.first() {
        None => {
            use_cdpath = false;
            match sh.get_str("HOME") {
                Some(h) => h,
                None => {
                    sh.errmsg(io, "cd: HOME not set");
                    return 1;
                }
            }
        }
        Some(a) if a.as_str() == "-" => {
            use_cdpath = false;
            match sh.get_str("OLDPWD") {
                Some(o) => {
                    print = true;
                    o
                }
                None => {
                    sh.errmsg(io, "cd: OLDPWD not set");
                    return 1;
                }
            }
        }
        Some(a) => (*a).clone(),
    };
    if operands.len() > 1 {
        sh.errmsg(io, "cd: too many arguments");
        return 2;
    }
    if operands.first().is_some_and(|a| a.is_empty()) {
        sh.err_kv2(io, "cd", "", "No such file or directory");
        return 1;
    }
    let st = cd_impl(sh, &target, physical, use_cdpath, "cd", io);
    if st == 0 && print {
        io.outf(format_args!("{}\n", path::to_posix(&sh.cwd)));
    }
    st
}
