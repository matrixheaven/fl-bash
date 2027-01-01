//! Shell builtins (commands that run inside the shell process).
mod help;

use crate::ast::Assign;
use crate::path;
use crate::shell::{Flow, Io, Shell, Value, Var, R};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

macro_rules! builtin_names {
    () => { ": true false echo printf cd pwd export unset local declare typeset readonly set shift exit return break continue eval source . test [ read type command which hash wait trap getopts let shopt exec pushd popd dirs umask alias unalias mapfile readarray builtin kill jobs fg bg ulimit disown help times caller enable history fc complete compgen compopt bind" };
}
#[cfg(windows)]
pub const BUILTINS: &str = concat!(builtin_names!(), " clear cls");
#[cfg(not(windows))]
pub const BUILTINS: &str = builtin_names!();

pub fn is_special_builtin(name: &str) -> bool {
    matches!(
        name,
        ":" | "." | "break" | "continue" | "eval" | "exec" | "exit" | "export" | "readonly" | "return" | "set" | "shift" | "times" | "trap" | "unset"
    )
}

pub fn is_builtin(name: &str) -> bool {
    // asked for every simple command: a `match` (compiled to length + byte compares) instead of
    // walking the builtin list
    #[cfg(windows)]
    if matches!(name, "clear" | "cls") { return true; }
    matches!(
        name,
        ":" | "true" | "false" | "echo" | "printf" | "cd" | "pwd" | "export" | "unset" | "local" | "declare" | "typeset" | "readonly"
            | "set" | "shift" | "exit" | "return" | "break" | "continue" | "eval" | "source" | "." | "test" | "[" | "read" | "type"
            | "command" | "which" | "hash" | "wait" | "trap" | "getopts" | "let" | "shopt" | "exec" | "pushd" | "popd" | "dirs"
            | "umask" | "alias" | "unalias" | "mapfile" | "readarray" | "builtin" | "kill" | "jobs" | "ulimit" | "disown" | "help"
            | "times" | "caller" | "enable" | "history" | "fc" | "fg" | "bg" | "complete" | "compgen" | "compopt" | "bind"
    )
}

pub enum DeclArg<'a> {
    Word(String),
    Assign(&'a Assign),
}

#[cold]
#[inline(never)]
fn usage(sh: &Shell, io: &Io, msg: &str) -> i32 {
    sh.errmsg(io, msg);
    2
}

#[cold]
#[inline(never)]
fn usage_opt(sh: &Shell, io: &Io, cmd: &str, c: char) -> i32 {
    sh.errf(io, format_args!("{}: -{}: invalid option", cmd, c));
    2
}

pub fn run(sh: &mut Shell, argv: &[String], io: &mut Io) -> R<i32> {
    let name = argv[0].as_str();
    let args = &argv[1..];
    Ok(match name {
        ":" | "true" => 0,
        "false" => 1,
        "history" => crate::interactive::history::builtin(sh, args, io),
        "fc" => return crate::interactive::history::fc(sh, args, io),
        "echo" => echo(sh, args, io),
        "printf" => return printf_builtin(sh, args, io),
        "cd" => cd(sh, args, io),
        #[cfg(windows)]
        "clear" | "cls" => {
            let sequence = match args {
                [] => "\x1b[H\x1b[2J\x1b[3J",
                [opt] if opt == "-x" => "\x1b[H\x1b[2J",
                _ => return Ok(usage(sh, io, &format!("usage: {name} [-x]"))),
            };
            crate::shell::flush_out();
            match io.get_fd(1).and_then(|fd| crate::interactive::write_vt(fd, sequence)) {
                Some(ok) => i32::from(!ok),
                None => write_stdout(sh, name, io, sequence.as_bytes()),
            }
        }
        "pwd" => {
            let value = match pwd_value(sh, args) {
                Ok(value) => value,
                Err(e) => {
                    sh.errmsg(io, &format!("pwd: {e}"));
                    return Ok(1);
                }
            };
            let line = format!("{value}\n");
            write_stdout(sh, "pwd", io, line.as_bytes())
        }
        "export" | "local" | "declare" | "typeset" | "readonly" => {
            let dargs: Vec<DeclArg> = args.iter().map(|a| DeclArg::Word(a.clone())).collect();
            return declare(sh, name, dargs, io);
        }
        "unset" => return unset_builtin(sh, args, io),
        "set" => {
            let st = set_builtin(sh, args, io)?;
            // The source is already parsed. Unwind even a loop or an && list immediately.
            if sh.opts.noexec { return Err(Flow::Exit(st)); }
            st
        }
        "shift" => {
            let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
            let n: usize = match args.first() {
                None => 1,
                Some(a) => match a.trim().parse::<i64>() {
                    Ok(_) if args.len() > 1 => {
                        sh.err_kv(io, "shift", "too many arguments");
                        return Err(Flow::Exit(1));
                    }
                    Ok(k) if k < 0 => {
                        sh.err_kv2(io, "shift", a, "shift count out of range");
                        return Ok(1);
                    }
                    Ok(k) => k as usize,
                    Err(_) => return Ok(usage(sh, io, &format!("shift: {}: numeric argument required", a))),
                },
            };
            if n > sh.pos.len() {
                if sh.opts.shopt_enabled("shift_verbose") {
                    if let Some(arg) = args.first() {
                        sh.err_kv2(io, "shift", arg, "shift count out of range");
                    } else {
                        sh.err_kv(io, "shift", "shift count out of range");
                    }
                }
                1
            } else {
                sh.pos.drain(..n);
                0
            }
        }
        "exit" => {
            let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
            let code = match args.first() {
                None => sh.rare.as_ref().and_then(|r| r.exit_trap_status).unwrap_or(sh.status),
                Some(a) => match a.trim().parse::<i64>() {
                    Ok(n) => {
                        if args.len() > 1 {
                            sh.err_kv(io, "exit", "too many arguments");
                            return Err(Flow::Exit(1));
                        }
                        (n & 0xff) as i32
                    }
                    Err(_) => {
                        sh.err_kv2(io, "exit", &(a), "numeric argument required");
                        2
                    }
                },
            };
            if sh.opts.interactive && sh.subshell == 0 && sh.opts.shopt_enabled("checkjobs")
                && sh.jobs.check_exit(io) {
                return Err(Flow::CmdAbort(1));
            }
            sh.status = code;
            if sh.func_depth == 0 {
                sh.restore_temp_redirs(0, io);
            }
            let code = sh.run_exit_trap(io).unwrap_or(code);
            return Err(Flow::Exit(code));
        }
        "return" => {
            let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
            let code = match args.first() {
                None => sh.rare.as_ref().and_then(|r| r.exit_trap_status).unwrap_or(sh.status),
                Some(a) => match a.trim().parse::<i64>() {
                    Ok(n) => {
                        if args.len() > 1 {
                            sh.err_kv(io, "return", "too many arguments");
                            return Err(Flow::Exit(1));
                        }
                        (n & 0xff) as i32
                    }
                    Err(_) => {
                        sh.err_kv2(io, "return", &(a), "numeric argument required");
                        2
                    }
                },
            };
            if sh.func_depth == 0 && sh.source_depth == 0 {
                sh.errmsg(io, "return: can only `return' from a function or sourced script");
                return if sh.opts.posix { Err(Flow::Exit(2)) } else { Ok(2) };
            }
            return Err(Flow::Return(code));
        }
        "break" | "continue" => {
            let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
            let n: usize = match args.first() {
                None => 1,
                Some(a) => match a.trim().parse::<i64>() {
                    Ok(_) if args.len() > 1 => {
                        sh.err_kv(io, name, "too many arguments");
                        return Err(Flow::Exit(1));
                    }
                    Ok(k) if k >= 1 => k as usize,
                    Ok(_) => {
                        sh.err_kv2(io, name, a, "loop count out of range");
                        if sh.loop_depth > 0 {
                            return Err(Flow::BreakErr(sh.loop_depth));
                        }
                        return Ok(1);
                    }
                    Err(_) => {
                        sh.err_kv2(io, name, a, "numeric argument required");
                        return Err(Flow::Exit(2));
                    }
                },
            };
            if sh.loop_depth == 0 {
                sh.errf(io, format_args!("{}: only meaningful in a `for', `while', or `until' loop", name));
                return Ok(0);
            }
            let n = n.min(sh.loop_depth);
            return Err(if name == "break" { Flow::Break(n) } else { Flow::Continue(n) });
        }
        "eval" => {
            let mut args = args;
            if let Some(first) = args.first() {
                if first == "--" {
                    args = &args[1..];
                } else if first.starts_with('-') && first.len() > 1 {
                    let bad = first.chars().nth(1).unwrap_or('?');
                    sh.errf(io, format_args!("eval: -{}: invalid option", bad));
                    return Ok(2);
                }
            }
            let src = args.join(" ");
            if src.trim().is_empty() {
                return Ok(0);
            }
            return sh.run_source_incremental(&src, io, false, false, Some("eval"));
        }
        "source" | "." => return source(sh, args, io),
        "test" => {
            test_v_elems(sh, args, io)?;
            test_builtin(sh, args, io)
        }
        "[" => {
            if args.last().map(|s| s.as_str()) != Some("]") {
                sh.errmsg(io, "[: missing `]'");
                2
            } else {
                test_v_elems(sh, &args[..args.len() - 1], io)?;
                test_builtin(sh, &args[..args.len() - 1], io)
            }
        }
        "read" => {
            crate::shell::flush_out();
            let st = read_builtin(sh, args, io)?;
            if let Some(c) = sh.pending_exit.take() {
                return Err(Flow::Exit(c));
            }
            st
        }
        "jobs" => jobs_builtin(sh, args, io),
        "complete" | "compgen" | "compopt" => return Ok(crate::interactive::completion_builtin(sh, name, args, io)),
        "bind" => return Ok(crate::interactive::bind_builtin(sh, args, io)),
        "fg" => return foreground_job(sh, args, io),
        "bg" => background_job(sh, args, io),
        "type" | "which" => type_builtin(sh, name, args, io),
        "command" => return command_builtin(sh, args, io),
        "builtin" => {
            let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
            if args.is_empty() {
                0
            } else if sh.is_builtin_enabled(&args[0]) {
                return run(sh, args, io);
            } else {
                sh.err_kv2(io, "builtin", &(args[0]), "not a shell builtin");
                1
            }
        }
        "hash" => hash_builtin(sh, args, io),
        "disown" => {
            let mut all = false;
            let mut running = false;
            let mut specs = Vec::new();
            let mut options = true;
            for arg in args {
                if options {
                    match arg.as_str() {
                        "--" => { options = false; continue; }
                        "-a" => { all = true; continue; }
                        "-r" => { running = true; continue; }
                        "-h" => return Ok(usage(sh, io, "disown: -h is not supported")),
                        _ if arg.starts_with('-') => return Ok(usage(sh, io, "disown: invalid option")),
                        _ => options = false,
                    }
                }
                specs.push(arg.as_str());
            }
            sh.jobs.own_jobs();
            let mut status = 0;
            if specs.is_empty() && (all || running) {
                for i in (0..sh.jobs.list.len()).rev() {
                    let entry = &mut sh.jobs.list[i];
                    if !entry.procsub && (!running || !entry.stopped() && !entry.poll()) { sh.jobs.detach(i); }
                }
            } else {
                if specs.is_empty() { specs.push("%+"); }
                for spec in specs {
                    if let Some(i) = sh.jobs.find(spec).filter(|&i| !sh.jobs.list[i].procsub) {
                        sh.jobs.detach(i);
                    } else {
                        sh.err_kv2(io, "disown", spec, "no such job");
                        status = 1;
                    }
                }
            }
            status
        }
        "alias" => alias_builtin(sh, args, io),
        "unalias" => unalias_builtin(sh, args, io),
        "enable" => enable_builtin(sh, args, io),
        "caller" => caller_builtin(sh, args, io),
        "times" => times_builtin(io),
        "ulimit" => ulimit_builtin(sh, args, io),
        "umask" => umask_builtin(sh, args, io),
        "help" => help::run(sh, args, io),
        "wait" => return wait_builtin(sh, args, io),
        "trap" => trap(sh, args, io),
        "getopts" => getopts(sh, args, io),
        "let" => {
            let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
            let mut v = 0;
            if args.is_empty() {
                sh.errmsg(io, "let: expression expected");
                return Ok(1);
            }
            for a in args {
                let res = crate::arith::eval_cmd(a, sh);
                sh.flush_arith_warns(io);
                match res {
                    Ok(x) => v = x,
                    Err((e, is_sub)) => {
                        if !is_sub && crate::arith::is_expr_err(&e) {
                            sh.err_kv(io, "let", &(e));
                        } else {
                            sh.errmsg(io, &e);
                        }
                        if crate::arith::is_unbound(&e) {
                            return Err(crate::shell::Flow::Exit(sh.fatal_status()));
                        }
                        if is_sub && crate::arith::is_expr_err(&e) {
                            return Err(crate::shell::Flow::IntArith(1));
                        }
                        return Ok(1);
                    }
                }
            }
            if v == 0 {
                1
            } else {
                0
            }
        }
        "shopt" => shopt(sh, args, io),
        "pushd" => pushd_builtin(sh, args, io),
        "popd" => popd_builtin(sh, args, io),
        "dirs" => dirs_builtin(sh, args, io),
        "mapfile" | "readarray" => return mapfile(sh, args, io),
        "kill" => kill(sh, args, io),
        "exec" => return sh.exec_builtin(argv, vec![], io, None),
        _ => 127,
    })
}

// --------------------------------------------------------------- source

#[inline(never)]
fn source(sh: &mut Shell, args: &[String], io: &mut Io) -> R<i32> {
    let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
    let file = match args.first() {
        Some(f) => f,
        None => {
            sh.errmsg(io, "source: filename argument required");
            return if sh.opts.posix { Err(Flow::Exit(2)) } else { Ok(2) };
        }
    };
    let dev_fd = if file == "/dev/stdin" {
        Some(0usize)
    } else {
        file.strip_prefix("/dev/fd/").and_then(|n| n.parse::<usize>().ok())
    };
    let src = if let Some(fd_num) = dev_fd {
        match io.get_fd(fd_num) {
            Some(f) => {
                let mut buf = Vec::new();
                match (&**f).read_to_end(&mut buf) {
                    Ok(_) => match crate::shell::script_text(buf) {
                        Ok(text) => text,
                        Err(msg) => { sh.err_kv(io, file, msg); return Ok(126); }
                    },
                    Err(e) => {
                        sh.errf(io, format_args!("{}: {}", file, crate::shell::io_err_text(&e)));
                        return if sh.opts.posix { Err(Flow::Exit(1)) } else { Ok(1) };
                    }
                }
            }
            None => {
                sh.errf(io, format_args!("{}: Bad file descriptor", file));
                return if sh.opts.posix { Err(Flow::Exit(1)) } else { Ok(1) };
            }
        }
    } else {
        let mut p = path::resolve(&sh.cwd, file);
        let file_dec = path::decode_path(file);
        let has_sep = file_dec.contains('/') || (path::IS_WIN && file_dec.contains('\\'));
        if !p.is_file() && !has_sep && sh.opts.shopt_enabled("sourcepath") {
            let pathv = sh.get_str("PATH").unwrap_or_default();
            for d in crate::shell::split_path_list(&pathv) {
                let dir_p = path::resolve(&sh.cwd, &d);
                let c = path::join_raw(&dir_p, file);
                if c.is_file() {
                    p = c;
                    break;
                }
            }
        }
        match std::fs::read(&p) {
            Ok(b) => match crate::shell::script_text(b) {
                Ok(text) => text,
                Err(msg) => { sh.err_kv(io, file, msg); return Ok(126); }
            },
            Err(e) => {
                sh.errf(io, format_args!("{}: {}", file, crate::shell::io_err_text(&e)));
                return if sh.opts.posix { Err(Flow::Exit(1)) } else { Ok(1) };
            }
        }
    };
    if sh.source_depth >= 128 {
        sh.errf(io, format_args!("{}: maximum source nesting level exceeded", file));
        return Ok(1);
    }
    let saved = if args.len() > 1 { Some(std::mem::replace(&mut sh.pos, args[1..].to_vec())) } else { None };
    let prev_replaced = std::mem::replace(&mut sh.pos_replaced, false);
    let call_line = sh.line;
    let saved_debug = if !sh.opts.functrace {
        sh.traps.remove("DEBUG").map(|cmd| (cmd, sh.trap_debug_gen))
    } else { None };
    sh.source_depth += 1;
    sh.call_frames.push(crate::shell::CallFrame::Script {
        func: "source",
        source: std::sync::Arc::from(file.as_str()),
        call_line: sh.line,
    });
    let mut r = sh.run_source_incremental(&src, io, true, false, Some(file));
    // RETURN from source runs at the caller's location.
    sh.call_frames.pop();
    sh.source_depth -= 1;
    sh.line = call_line;
    if let Some((cmd, generation)) = saved_debug {
        if sh.trap_debug_gen == generation {
            sh.traps.insert("DEBUG".into(), cmd);
        }
    }
    if sh.traps.contains_key("RETURN") && !sh.in_trap && !matches!(r, Err(Flow::Exit(_) | Flow::CmdAbort(_) | Flow::ArithAbort(_) | Flow::IntArith(_))) {
        if let Ok(s) = &r {
            sh.status = *s;
        }
        if let Err(e) = sh.run_trap("RETURN", io) {
            r = Err(e);
        }
    }
    let replaced = std::mem::replace(&mut sh.pos_replaced, prev_replaced);
    if let Some(s) = saved {
        if !replaced || sh.func_depth > 0 {
            sh.pos = s;
        }
    }
    match r {
        Err(Flow::Return(n)) => Ok(n),
        other => other,
    }
}

fn quote_alias_val(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    out.push('\'');
    for c in v.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

#[inline(never)]
fn alias_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut i = 0;
    let mut print_all = false;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if a == "-p" {
            print_all = true;
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            sh.err_kv2(io, "alias", a, "invalid option");
            return 2;
        } else {
            break;
        }
    }
    let rest = &args[i..];
    if rest.is_empty() || print_all {
        if let Some(r) = sh.rare.as_deref() {
            let mut pairs: Vec<(&String, &String)> = r.aliases.iter().collect();
            crate::runtime::sort_cold(&mut pairs, |a, b| a.0.cmp(b.0));
            for (k, v) in pairs {
                io.outf(format_args!("alias {}={}\n", k, quote_alias_val(v)));
            }
        }
        if rest.is_empty() {
            return 0;
        }
    }
    let mut st = 0;
    for a in rest {
        if let Some(eq) = a.find('=') {
            if eq > 0 {
                let name = &a[..eq];
                let val = &a[eq + 1..];
                if name.contains('/') || name.contains('$') || name.contains('`') || name.contains('\'') || name.contains('"') {
                    sh.err_kv2(io, "alias", name, "invalid alias name");
                    st = 1;
                } else {
                    sh.rare
                        .get_or_insert_with(Default::default)
                        .aliases
                        .insert(name.to_string(), val.to_string());
                }
                continue;
            }
        }
        match sh.rare.as_deref().and_then(|r| r.aliases.get(a)) {
            Some(v) => {
                io.outf(format_args!("alias {}={}\n", a, quote_alias_val(v)));
            }
            None => {
                sh.err_kv2(io, "alias", a, "not found");
                st = 1;
            }
        }
    }
    st
}

#[inline(never)]
fn unalias_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut i = 0;
    let mut clear_all = false;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            i += 1;
            break;
        }
        if a == "-a" {
            clear_all = true;
            i += 1;
        } else if a.starts_with('-') && a.len() > 1 {
            sh.err_kv2(io, "unalias", a, "invalid option");
            return 2;
        } else {
            break;
        }
    }
    if clear_all {
        if let Some(r) = sh.rare.as_deref_mut() {
            r.aliases.clear();
        }
        return 0;
    }
    let rest = &args[i..];
    if rest.is_empty() {
        sh.errmsg(io, "unalias: usage: unalias [-a] name [name ...]");
        return 2;
    }
    let mut st = 0;
    for a in rest {
        let removed = sh
            .rare
            .as_deref_mut()
            .and_then(|r| r.aliases.remove(a))
            .is_some();
        if !removed {
            sh.err_kv2(io, "unalias", a, "not found");
            st = 1;
        }
    }
    st
}

#[cfg(test)]
mod builtin_table_tests {
    #[test]
    fn is_builtin_matches_list() {
        let mut count = 0;
        for b in super::BUILTINS.split(' ') {
            assert!(super::is_builtin(b), "{}", b);
            count += 1;
        }
        assert_eq!(count, if cfg!(windows) { 62 } else { 60 });
        for name in ["clear", "cls"] {
            assert_eq!(super::is_builtin(name), cfg!(windows), "{}", name);
        }
        assert!(!super::is_builtin("ls") && !super::is_builtin("") && !super::is_builtin("[["));
    }
}

mod directories;
pub(crate) use directories::*;
mod printing;
pub(crate) use printing::*;
mod environment;
pub(crate) use environment::*;
mod options;
pub(crate) use options::*;
mod conditions;
pub(crate) use conditions::*;
mod input;
pub(crate) use input::*;
mod commands;
use commands::*;
mod jobs;
use jobs::*;
