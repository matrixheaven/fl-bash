use super::*;

// ------------------------------------------------------------ type etc.

pub(super) fn format_func_entry(name: &str, entry: &crate::shell::FuncEntry) -> String {
    let raw = entry.src.trim();
    if let Some(inner) = raw.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        let mut s = format!("{} () \n{{ \n", name);
        if !inner.contains('\n') {
            let line = inner.trim().trim_end_matches(';').trim_end();
            if !line.is_empty() {
                s.push_str("    ");
                s.push_str(line);
                s.push('\n');
            }
        } else {
            for line in inner.lines() {
                let t = line.trim();
                if !t.is_empty() {
                    s.push_str("    ");
                    s.push_str(t);
                    s.push('\n');
                }
            }
        }
        s.push_str("}\n");
        return s;
    }
    if !raw.is_empty() {
        return format!("{} () \n{}\n", name, raw);
    }
    format!("{} () \n{{ \n    {}\n}}\n", name, crate::jobs::command_src(&entry.body))
}

pub(super) fn caller_builtin(sh: &Shell, args: &[String], io: &Io) -> i32 {
    let k_opt: Option<usize> = if args.is_empty() {
        None
    } else {
        match args[0].trim().parse() {
            Ok(k) => Some(k),
            Err(_) => {
                sh.err_kv2(io, "caller", &args[0], "invalid number");
                return 2;
            }
        }
    };
    if sh.func_depth == 0 && sh.source_depth == 0 {
        return 1;
    }
    let frames = &sh.call_frames;
    if frames.is_empty() {
        return 1;
    }
    let n = frames.len();
    let Some(k) = k_opt else {
        let top = &frames[n - 1];
        let src = if n >= 2 { frames[n - 2].def_source() } else { "NULL" };
        io.outf(format_args!("{} {}\n", top.call_line(), src));
        return 0;
    };
    if k + 2 > n {
        return 1;
    }
    let top = &frames[n - 1 - k];
    let caller_fr = &frames[n - 2 - k];
    io.outf(format_args!("{} {} {}\n", top.call_line(), caller_fr.func_name(), caller_fr.def_source()));
    0
}

pub(super) fn times_builtin(io: &Io) -> i32 {
    let ((su, ss), (cu, cs)) = crate::shell::cpu_times_pair();
    let fmt = |v: f64| {
        let m = (v / 60.0).floor() as u64;
        let sec = v - (m as f64) * 60.0;
        format!("{}m{:.3}s", m, sec)
    };
    io.outf(format_args!("{} {}\n{} {}\n", fmt(su), fmt(ss), fmt(cu), fmt(cs)));
    0
}

fn describe_cmd_ex(sh: &Shell, n: &str, skip_funcs: bool, check_aliases: bool, display: bool) -> Option<(String, String)> {
    // (kind, path-ish or alias value)
    if check_aliases && sh.opts.expand_aliases {
        if let Some(val) = sh.rare.as_deref().and_then(|r| r.aliases.get(n)) {
            return Some(("alias".into(), val.clone()));
        }
    }
    const KW: &[&str] = &["if", "then", "else", "elif", "fi", "case", "esac", "for", "while", "until", "do", "done", "function", "[[", "]]", "{", "}", "!", "in", "time"];
    if KW.contains(&n) {
        return Some(("keyword".into(), n.into()));
    }
    if !skip_funcs && sh.funcs.contains_key(n) {
        return Some(("function".into(), n.into()));
    }
    if sh.is_builtin_enabled(n) {
        return Some(("builtin".into(), n.into()));
    }
    // Scripts use command -v as a lookup primitive. Keep the resolver's
    // original path there. Human descriptions can afford a second lookup.
    let file = |p| {
        let p = if display { crate::discovery::spelling(p) } else { p };
        ("file".to_owned(), path::to_posix(&p))
    };
    match sh.resolve_command(n) {
        crate::shell::Resolved::Path(p) => Some(file(p)),
        crate::shell::Resolved::SelfShell => std::env::current_exe().ok().map(file),
        crate::shell::Resolved::NotFound => None,
    }
}

#[inline(never)]
pub(super) fn hash_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    if sh.opts.nohash {
        sh.err_kv(io, "hash", "hashing disabled");
        return 1;
    }
    let (mut clear, mut delete, mut list, mut print_t) = (false, false, false, false);
    let mut set_path: Option<String> = None;
    let mut names: Vec<&str> = Vec::new();
    let mut i = 0;
    let mut done = false;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            let mut cs = a[1..].chars();
            while let Some(c) = cs.next() {
                match c {
                    'r' => clear = true,
                    'd' => delete = true,
                    'l' => list = true,
                    't' => print_t = true,
                    'p' => {
                        let v = if !cs.as_str().is_empty() {
                            cs.as_str().to_string()
                        } else {
                            i += 1;
                            match args.get(i) {
                                Some(s) => s.clone(),
                                None => return usage(sh, io, "hash: -p: option requires an argument"),
                            }
                        };
                        set_path = Some(v);
                        break;
                    }
                    _ => return usage_opt(sh, io, "hash", c),
                }
            }
        } else {
            names.push(a);
        }
        i += 1;
    }
    if clear {
        sh.clear_command_hash();
    }
    let mut st = 0;
    if let Some(p) = set_path {
        for n in names {
            sh.record_command(n, PathBuf::from(&p));
        }
        return 0;
    }
    if delete {
        for n in names {
            let removed = sh.command_hash_mut().remove(n).is_some();
            if !removed {
                sh.err_kv2(io, "hash", &(n), "not found");
                st = 1;
            }
        }
        return st;
    }
    if print_t {
        if names.is_empty() {
            return usage(sh, io, "hash: -t: option requires an argument");
        }
        let multi = names.len() > 1;
        for n in names {
            match sh.command_hash().and_then(|tbl| tbl.get(n)) {
                Some(p) => {
                    let ps = path::to_posix(Path::new(p));
                    if multi {
                        io.outf(format_args!("{}\t{}\n", n, ps));
                    } else {
                        io.outf(format_args!("{}\n", ps));
                    }
                }
                None => {
                    sh.err_kv2(io, "hash", &(n), "not found");
                    st = 1;
                }
            }
        }
        return st;
    }
    if names.is_empty() {
        if !clear {
            let mut entries: Vec<(String, String)> = sh
                .command_hash()
                .map(|tbl| tbl.iter().map(|(k, v)| (k.clone(), path::to_posix(v))).collect())
                .unwrap_or_default();
            if entries.is_empty() {
                if !list {
                    io.out("hash: hash table empty\n");
                }
            } else {
                crate::runtime::sort_cold(&mut entries, |a, b| a.0.cmp(&b.0));
                for (k, v) in entries {
                    if list {
                        io.outf(format_args!("builtin hash -p {} {}\n", v, k));
                    } else {
                        io.outf(format_args!("{}\t{}\n", k, v));
                    }
                }
            }
        }
        return 0;
    }
    for n in names {
        if sh.is_builtin_enabled(n) || sh.funcs.contains_key(n) {
            continue;
        }
        if let Some(p) = sh.all_path_hits(n).into_iter().next() {
            sh.record_command(n, p);
        } else {
            sh.err_kv2(io, "hash", &(n), "not found");
            st = 1;
        }
    }
    st
}

#[inline(never)]
pub(super) fn type_builtin(sh: &mut Shell, name: &str, args: &[String], io: &Io) -> i32 {
    let mut st = 0;
    let (mut tflag, mut pflag, mut pforce, mut aflag, mut fflag) = (false, false, false, false, false);
    let mut ai = 0;
    while ai < args.len() {
        let a = args[ai].as_str();
        if a == "--" {
            ai += 1;
            break;
        }
        if !a.starts_with('-') || a.len() == 1 {
            break;
        }
        for c in a[1..].chars() {
            match c {
                't' => tflag = true,
                'p' => { pflag = true; pforce = false; }
                'P' => { pflag = true; pforce = true; }
                'a' => aflag = true,
                'f' => fflag = true,
                _ => {
                    if name == "type" {
                        return usage_opt(sh, io, "type", c);
                    }
                }
            }
        }
        ai += 1;
    }
    let quiet_missing = name != "type" || tflag || pflag;
    let mut out = String::new();
    let emit = |out: &mut String, a: &str, kind: &str, p: &str, tflag: bool, pflag: bool, allow_which_fallback: bool| {
        if name == "which" || pflag {
            if kind == "file" {
                out.push_str(p);
                out.push('\n');
            } else if allow_which_fallback && name == "which" {
                out.push_str(a);
                out.push('\n');
            }
        } else if tflag {
            out.push_str(kind);
            out.push('\n');
        } else {
            out.push_str(a);
            if kind == "alias" {
                out.push_str(" is aliased to `");
                out.push_str(p);
                out.push_str("'\n");
                return;
            }
            out.push_str(match kind {
                "keyword" => " is a shell keyword\n",
                "function" => " is a function\n",
                "builtin" => " is a shell builtin\n",
                _ => " is ",
            });
            if kind == "function" {
                if let Some(entry) = sh.funcs.get(a) {
                    out.push_str(&format_func_entry(a, entry));
                }
            } else if !matches!(kind, "keyword" | "builtin") {
                out.push_str(p);
                out.push('\n');
            }
        }
    };
    for a in &args[ai..] {
        if pforce {
            let mut hits: Vec<String> = if path::is_explicit(&path::decode_path(a)) {
                match sh.resolve_command(a) {
                    crate::shell::Resolved::Path(p) => vec![path::to_posix(&crate::discovery::spelling(p))],
                    _ => vec![],
                }
            } else {
                sh.all_path_hits(a).into_iter().map(|p| path::to_posix(&crate::discovery::spelling(p))).collect()
            };
            if hits.is_empty() {
                st = 1;
            } else {
                if !aflag {
                    hits.truncate(1);
                }
                for p in hits {
                    if tflag {
                        out.push_str("file\n");
                    } else {
                        out.push_str(&p);
                        out.push('\n');
                    }
                }
            }
            continue;
        }
        if aflag {
            let mut all: Vec<(String, String)> = vec![];
            if name != "which" && sh.opts.expand_aliases {
                if let Some(val) = sh.rare.as_deref().and_then(|r| r.aliases.get(a.as_str())) {
                    all.push(("alias".into(), val.clone()));
                }
            }
            const KW: &str = "if then else elif fi case esac for while until do done function [[ ]] { } ! in time";
            if KW.split(' ').any(|x| x == a.as_str()) {
                all.push(("keyword".into(), a.clone()));
            }
            if !fflag && sh.funcs.contains_key(a.as_str()) {
                all.push(("function".into(), a.clone()));
            }
            if sh.is_builtin_enabled(a) {
                all.push(("builtin".into(), a.clone()));
            }
            let has_sep = path::is_explicit(&path::decode_path(a));
            if !has_sep {
                match sh.resolve_command(a) {
                    crate::shell::Resolved::SelfShell => {
                        if let Ok(p) = std::env::current_exe() {
                            all.push(("file".into(), path::to_posix(&crate::discovery::spelling(p))));
                        }
                    }
                    _ => {}
                }
                for p in sh.all_path_hits(a) {
                    let p = path::to_posix(&crate::discovery::spelling(p));
                    let dup = all.iter().any(|(k, q)| {
                        k == "file" && if path::IS_WIN { q.eq_ignore_ascii_case(&p) } else { *q == p }
                    });
                    if !dup {
                        all.push(("file".into(), p));
                    }
                }
            } else if let Some(d) = describe_cmd_ex(sh, a, fflag, false, true) {
                all.push(d);
            }
            if all.is_empty() {
                if !quiet_missing {
                    sh.err_kv2(io, "type", &(a), "not found");
                }
                st = 1;
            }
            for (kind, p) in all {
                emit(&mut out, a, &kind, &p, tflag, pflag, false);
            }
            continue;
        }
        match describe_cmd_ex(sh, a, fflag, name != "which", true) {
            None => {
                if !quiet_missing {
                    sh.err_kv2(io, "type", &(a), "not found");
                }
                st = 1;
            }
            Some((kind, p)) => emit(&mut out, a, &kind, &p, tflag, pflag, true),
        }
    }
    if !out.is_empty() && write_stdout(sh, name, io, out.as_bytes()) != 0 {
        st = 1;
    }
    st
}

#[inline(never)]
pub(super) fn command_builtin(sh: &mut Shell, args: &[String], io: &mut Io) -> R<i32> {
    let mut i = 0;
    let mut v = false;
    let mut vv = false;
    while i < args.len() && args[i].starts_with('-') && args[i].len() > 1 {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        for c in a[1..].chars() {
            match c {
                'v' => { v = true; vv = false; }
                'V' => { vv = true; v = false; }
                'p' => {}
                _ => {
                    sh.errf(io, format_args!("command: -{}: invalid option", c));
                    return Ok(2);
                }
            }
        }
        i += 1;
    }
    let rest = &args[i..];
    if rest.is_empty() {
        return Ok(0);
    }
    if v || vv {
        let mut any_found = false;
        for a in rest {
            match describe_cmd_ex(sh, a, false, true, vv) {
                Some((kind, p)) => {
                    any_found = true;
                    if vv {
                        if kind == "alias" {
                            io.outf(format_args!("{} is aliased to `{}'\n", a, p));
                        } else if kind == "function" {
                            io.outf(format_args!("{} is a function\n", a));
                            if let Some(entry) = sh.funcs.get(a) {
                                io.out(&format_func_entry(a, entry));
                            }
                        } else {
                            io.outf(format_args!("{} is {}\n", a, if kind == "file" { p } else { format!("a shell {}", kind) }));
                        }
                    } else if kind == "alias" {
                        io.outf(format_args!("alias {}={}\n", a, quote_alias_val(&p)));
                    } else {
                        io.outf(format_args!("{}\n", if kind == "file" { p } else { a.clone() }));
                    }
                }
                None => {
                    if vv {
                        sh.err_kv2(io, "command", &(a), "not found");
                    }
                }
            }
        }
        return Ok(if any_found { 0 } else { 1 });
    }
    // run skipping functions
    if sh.is_builtin_enabled(&rest[0]) {
        return run(sh, rest, io);
    }
    sh.run_external(rest, &[], io)
}

#[inline(never)]
pub(super) fn enable_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let (mut disable, mut all, mut print, mut special_only) = (false, false, false, false);
    let mut names: Vec<&str> = Vec::new();
    let mut i = 0;
    let mut done = false;
    while i < args.len() {
        let a = args[i].as_str();
        if !done && a == "--" {
            done = true;
        } else if !done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'n' => disable = true,
                    'a' => all = true,
                    'p' => print = true,
                    's' => special_only = true,
                    'f' | 'd' => {
                        sh.errf(io, format_args!("enable: -{}: dynamic loading not supported", c));
                        return 1;
                    }
                    _ => {
                        sh.errf(io, format_args!("enable: -{}: invalid option", c));
                        return 2;
                    }
                }
            }
        } else {
            done = true;
            names.push(a);
        }
        i += 1;
    }
    if names.is_empty() || print {
        let mut out = String::new();
        for b in BUILTINS.split_ascii_whitespace() {
            if special_only && !is_special_builtin(b) {
                continue;
            }
            let enabled = sh.is_builtin_enabled(b);
            if all || (disable && !enabled) || (!disable && enabled) {
                if enabled {
                    out.push_str("enable ");
                } else {
                    out.push_str("enable -n ");
                }
                out.push_str(b);
                out.push('\n');
            }
        }
        io.out(&out);
        return 0;
    }
    let mut st = 0;
    for n in names {
        if !is_builtin(n) {
            sh.err_kv2(io, "enable", n, "not a shell builtin");
            st = 1;
            continue;
        }
        if disable {
            let dis = &mut sh.rare.get_or_insert_with(Default::default).disabled_builtins;
            if !dis.iter().any(|x| x == n) {
                dis.push(n.to_string());
            }
        } else if let Some(r) = sh.rare.as_deref_mut() {
            r.disabled_builtins.retain(|x| x != n);
        }
    }
    st
}
