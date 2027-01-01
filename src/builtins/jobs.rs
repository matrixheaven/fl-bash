use super::*;

// ----------------------------------------------------------------- trap

fn trap_name(s: &str) -> Option<String> {
    let u = s.to_ascii_uppercase();
    let u = u.strip_prefix("SIG").unwrap_or(&u).to_string();
    match u.as_str() {
        "0" | "EXIT" => return Some("EXIT".into()),
        "ERR" | "DEBUG" | "RETURN" => return Some(u),
        _ => {}
    }
    crate::jobs::sig_num(&u).filter(|&n| n > 0).and_then(crate::jobs::sig_name).map(|n| n.to_string())
}

fn trap_sort_key(n: &str) -> (i32, &str) {
    match n {
        "EXIT" => (0, ""),
        "DEBUG" => (100, ""),
        "ERR" => (101, ""),
        "RETURN" => (102, ""),
        _ => (crate::jobs::sig_num(n).unwrap_or(99), n),
    }
}

fn trap_display(n: &str) -> String {
    if matches!(n, "EXIT" | "DEBUG" | "ERR" | "RETURN") {
        n.to_string()
    } else {
        format!("SIG{}", n)
    }
}

#[inline(never)]
pub(super) fn trap(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut args: Vec<String> = args.to_vec();
    let had_dd = args.first().is_some_and(|a| a == "--");
    if had_dd {
        args.remove(0);
    }
    if args.is_empty() || (!had_dd && (args[0] == "-p" || args[0] == "-P")) {
        let mut p_args: &[String] = if args.is_empty() { &[] } else { &args[1..] };
        if p_args.first().is_some_and(|a| a == "--") {
            p_args = &p_args[1..];
        }
        let mut want: Vec<String> = Vec::new();
        let mut st = 0;
        for a in p_args {
            match trap_name(a) {
                Some(n) => want.push(n),
                None => {
                    sh.err_kv2(io, "trap", &(a), "invalid signal specification");
                    st = 1;
                }
            }
        }
        let src_map = if sh.subshell > 0 {
            sh.rare.as_deref().filter(|r| !r.subshell_traps.is_empty()).map(|r| &r.subshell_traps).unwrap_or(&sh.traps)
        } else {
            &sh.traps
        };
        let mut v: Vec<(&String, &String)> = if p_args.is_empty() {
            src_map.iter().collect()
        } else {
            src_map.iter().filter(|(k, _)| want.contains(k)).collect()
        };
        crate::runtime::sort_cold(&mut v, |a, b| trap_sort_key(a.0).cmp(&trap_sort_key(b.0)));
        let mut out = String::new();
        for (sig, cmd) in v {
            use std::fmt::Write as _;
            let _ = writeln!(out, "trap -- '{}' {}", cmd.replace('\'', "'\\''"), trap_display(sig));
        }
        if !out.is_empty() && write_stdout(sh, "trap", io, out.as_bytes()) != 0 {
            st = 1;
        }
        return st;
    }
    if !had_dd && args[0] == "-l" {
        list_signals(io);
        return 0;
    }
    if let Some(r) = sh.rare.as_deref_mut() {
        r.subshell_traps.clear();
    }
    // `trap N...` with a number first means "reset these"
    let reset_form = args.len() == 1 || args[0].parse::<i32>().is_ok() && trap_name(&args[0]).is_some();
    let (action, sigs): (Option<String>, &[String]) = if reset_form {
        (None, &args[..])
    } else if args[0] == "-" {
        (None, &args[1..])
    } else {
        (Some(args[0].clone()), &args[1..])
    };
    let mut st = 0;
    for s in sigs {
        match trap_name(s) {
            Some(name) => {
                if name == "DEBUG" && (action.is_some() || sh.traps.contains_key("DEBUG")) {
                    sh.trap_debug_gen = sh.trap_debug_gen.wrapping_add(1);
                } else if name == "ERR" && (action.is_some() || sh.traps.contains_key("ERR")) {
                    sh.trap_err_gen = sh.trap_err_gen.wrapping_add(1);
                }
                match &action {
                    None => {
                        sh.traps.remove(&name);
                    }
                    Some(a) => {
                        sh.traps.insert(name, a.clone());
                    }
                }
                sh.sync_proc_traps();
            }
            None => {
                sh.err_kv2(io, "trap", &(s), "invalid signal specification");
                st = 1;
            }
        }
    }
    st
}

// -------------------------------------------------------------- getopts

#[inline(never)]
pub(super) fn getopts(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let args = if args.first().is_some_and(|a| a == "--") { &args[1..] } else { args };
    if args.len() < 2 {
        sh.errmsg(io, "getopts: usage: getopts optstring name [arg ...]");
        return 2;
    }
    let optstring = &args[0];
    let var = &args[1];
    let params = if args.len() > 2 { &args[2..] } else { &sh.pos };
    let silent = optstring.starts_with(':');
    let spec = if silent { &optstring[1..] } else { optstring.as_str() };
    let double_colon = spec.starts_with(':');
    let opterr = sh.get_str("OPTERR").map_or(true, |s| s != "0");
    let mut optind: usize = sh.get_str("OPTIND").and_then(|s| s.parse().ok()).unwrap_or(1).max(1);
    let max_optind = params.len() + 1;
    let assign_var = |sh: &mut Shell, val: String, ok_rc: i32| -> i32 {
        if !crate::parser::is_name(var) {
            sh.errf(io, format_args!("getopts: `{}': not a valid identifier", var));
            return 1;
        }
        if let Err(e) = sh.set_var(var, val) {
            sh.errmsg(io, &e);
            return 2;
        }
        ok_rc
    };
    let set_optarg = |sh: &mut Shell, val: Option<String>| {
        let r = match val {
            Some(v) => sh.set_var("OPTARG", v),
            None => sh.unset_var("OPTARG"),
        };
        if let Err(e) = r {
            sh.errmsg(io, &e);
        }
    };
    let finish = |sh: &mut Shell, optind: usize| -> i32 {
        let clamped = optind.min(max_optind);
        let _ = sh.set_var("OPTIND", clamped.to_string());
        sh.getopts_sub = 1;
        set_optarg(sh, None);
        assign_var(sh, "?".into(), 1)
    };
    let arg = match params.get(optind - 1) {
        Some(a) => a,
        None => return finish(sh, optind),
    };
    if sh.getopts_sub == 1 {
        if arg == "--" {
            return finish(sh, optind + 1);
        }
        if !arg.starts_with('-') || arg == "-" {
            return finish(sh, optind);
        }
    }
    // Bash scans getopts option characters byte-by-byte even in UTF-8 locales.
    let arg_bytes = crate::shell::decode_raw_bytes(arg);
    let spec_bytes = crate::shell::decode_raw_bytes(spec);
    let Some(&cb) = arg_bytes.get(sh.getopts_sub) else {
        return finish(sh, optind);
    };
    let c_str = crate::shell::encode_raw_bytes(&[cb]);
    let arg_len = arg_bytes.len();
    let mut next_sub = sh.getopts_sub + 1;
    let pos = spec_bytes.iter().position(|&b| b == cb);
    let takes = pos.map(|p| spec_bytes.get(p + 1) == Some(&b':')).unwrap_or(false);
    let (var_val, optarg_val) = if pos.is_none() || cb == b':' {
        if silent {
            ("?".to_string(), Some(c_str))
        } else {
            if opterr {
                sh.errf(io, format_args!("illegal option -- {}", c_str));
            }
            ("?".to_string(), None)
        }
    } else if takes {
        if next_sub < arg_len {
            let v = crate::shell::encode_raw_bytes(&arg_bytes[next_sub..]);
            next_sub = arg_len;
            (c_str, Some(v))
        } else if let Some(nx) = params.get(optind) {
            let v = nx.clone();
            optind += 1;
            next_sub = arg_len;
            (c_str, Some(v))
        } else {
            optind += 1;
            next_sub = 1;
            let _ = sh.set_var("OPTIND", optind.to_string());
            sh.getopts_sub = next_sub;
            if silent {
                set_optarg(sh, Some(if double_colon { String::new() } else { c_str }));
                return assign_var(sh, ":".into(), 0);
            } else {
                if opterr {
                    sh.errf(io, format_args!("option requires an argument -- {}", c_str));
                }
                set_optarg(sh, None);
                return assign_var(sh, "?".into(), 0);
            }
        }
    } else {
        (c_str, None)
    };
    if next_sub >= arg_len {
        optind += 1;
        next_sub = 1;
    }
    let _ = sh.set_var("OPTIND", optind.to_string());
    sh.getopts_sub = next_sub;
    set_optarg(sh, optarg_val);
    assign_var(sh, var_val, 0)
}

#[inline(never)]
pub(super) fn wait_builtin(sh: &mut Shell, mut args: &[String], io: &mut Io) -> R<i32> {
    crate::shell::flush_out();
    let (mut any, mut force, mut dest) = (false, false, None);
    while let Some((arg, rest)) = args.split_first() {
        if !arg.starts_with('-') || arg == "-" { break; }
        args = rest;
        if arg == "--" { break; }
        let mut opts = arg[1..].chars();
        while let Some(c) = opts.next() {
            match c {
                'n' => any = true,
                'f' => force = true,
                'p' => {
                    dest = Some(if !opts.as_str().is_empty() { opts.as_str() }
                        else if let Some((v, rest)) = args.split_first() { args = rest; v.as_str() }
                        else { return Ok(usage(sh, io, "wait: -p: option requires an argument")); });
                    break;
                }
                _ => return Ok(usage_opt(sh, io, "wait", c)),
            }
        }
    }
    let dest_target = if let Some(name) = dest {
        let t = match sh.elem_target(name, io)? {
            Ok(t @ (crate::expand::ElemTarget::Var(_) | crate::expand::ElemTarget::Elem(..))) => t,
            Ok(crate::expand::ElemTarget::All) | Err(crate::expand::TargetErr::Invalid) => {
                sh.errf(io, format_args!("wait: '{}': not a valid identifier", name));
                return Ok(1);
            }
            Err(crate::expand::TargetErr::BadSub) => return Ok(1),
        };
        match &t {
            crate::expand::ElemTarget::Var(n) => {
                if let Err(e) = sh.unset_var(n) {
                    sh.err_kv(io, "wait", &(e));
                    return Ok(1);
                }
            }
            crate::expand::ElemTarget::Elem(n, _, _) => {
                if sh.binding(n, false).is_some_and(|v| v.readonly) {
                    sh.err_kv2(io, "wait", &(n), "readonly variable");
                    return Ok(1);
                }
            }
            crate::expand::ElemTarget::All => {}
        }
        Some(t)
    } else {
        None
    };
    crate::shell::flush_out();
    sh.jobs.own_jobs();
    let mut result = None;
    if any {
        // The job table belongs to this shell. Indices stay valid until we
        // remove the winning job, so resolve filters once, not once per poll.
        let mut indices = Vec::new();
        for id in args {
            if let Some(i) = sh.jobs.find(id) {
                indices.push(i);
            } else if sh.jobs.completed(id).is_none() {
                sh.errf(io, format_args!("wait: '{}': not a pid or valid job spec", id));
            }
        }
        result = sh.jobs.take_reported(args);
        if result.is_none() && (sh.jobs.list.is_empty() || (!args.is_empty() && indices.is_empty())) { return Ok(127); }
        while result.is_none() {
            let ready = if args.is_empty() {
                sh.jobs.list.iter_mut().position(crate::jobs::Entry::poll)
            } else {
                indices.iter().copied().find(|&i| sh.jobs.list[i].poll())
            };
            if let Some(i) = ready {
                let res = sh.jobs.reap(i);
                result = Some(res);
                break;
            }
            let mut selected = sh.jobs.list.iter().enumerate()
                .filter(|(i, _)| args.is_empty() || indices.contains(i));
            if !force && selected.all(|(_, entry)| entry.stopped()) { return Ok(127); }
            if let Some(sig) = crate::proc::peek_unignored_signal() {
                sh.check_pending_signals(io)?;
                return Ok(128 + sig);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    } else if args.is_empty() {
        while !sh.jobs.list.is_empty() {
            if let Some(sig) = crate::proc::peek_unignored_signal() {
                sh.check_pending_signals(io)?;
                return Ok(128 + sig);
            }
            let mut progressed = false;
            let mut i = 0;
            while i < sh.jobs.list.len() {
                if sh.jobs.list[i].poll() {
                    let _ = sh.jobs.reap(i);
                    progressed = true;
                } else {
                    i += 1;
                }
            }
            if !force && sh.jobs.list.iter().all(crate::jobs::Entry::stopped) { break; }
            if !sh.jobs.list.is_empty() && !progressed {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        sh.jobs.clear_done();
        sh.close_coprocs_after_wait(io, None);
        return Ok(0);
    } else {
        for id in args {
            result = if let Some(i) = sh.jobs.find(id) {
                loop {
                    if let Some(sig) = crate::proc::peek_unignored_signal() {
                        sh.check_pending_signals(io)?;
                        return Ok(128 + sig);
                    }
                    if sh.jobs.list[i].poll() {
                        break Some(sh.jobs.reap(i));
                    }
                    if !force {
                        if let Some(status) = sh.jobs.list[i].stop_status() { return Ok(status); }
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            } else {
                sh.jobs.completed(id)
            };
            if let Some((pid, _)) = result {
                sh.close_coprocs_after_wait(io, Some(pid));
                if sh.opts.posix { sh.jobs.forget(pid); } else { sh.jobs.mark_waited(pid); }
            } else if id.starts_with('%') {
                sh.err_kv2(io, "wait", &(id), "no such job");
            } else if id.parse::<u32>().is_ok() {
                sh.errf(io, format_args!("wait: pid {} is not a child of this shell", id));
            } else {
                sh.errf(io, format_args!("wait: '{}': not a pid or valid job spec", id));
            }
        }
    }
    let Some((pid, status)) = result else { return Ok(127) };
    if any && sh.opts.posix { sh.jobs.forget(pid); }
    sh.close_coprocs_after_wait(io, Some(pid));
    if let Some(t) = dest_target {
        let r = match t {
            crate::expand::ElemTarget::Var(n) => sh.set_var_int(&n, pid as i64),
            crate::expand::ElemTarget::Elem(n, k, idx) => sh.set_elem(&n, &k, idx, pid.to_string()),
            crate::expand::ElemTarget::All => Ok(()),
        };
        if let Err(e) = r {
            sh.errmsg(io, &e);
            return Ok(1);
        }
    }
    Ok(status)
}

pub(super) fn foreground_job(sh: &mut Shell, args: &[String], io: &mut Io) -> R<i32> {
    if !sh.opts.interactive || crate::jobs::current().is_some() {
        return Ok(usage(sh, io, "fg: no interactive job control"));
    }
    if args.len() > 1 { return Ok(usage(sh, io, "fg: expected one job")); }
    let spec = args.first().map(String::as_str).unwrap_or("%+");
    let Some(index) = sh.jobs.find(spec).filter(|&i| !sh.jobs.list[i].procsub) else {
        sh.err_kv2(io, "fg", &spec, "no such job");
        return Ok(1);
    };
    let job = &sh.jobs.list[index];
    #[cfg(windows)]
    if job.input_detached() {
        io.err("fg: native job started with closed console input; waiting only (stdin cannot be reattached)\n");
    }
    let _terminal_input = job.ctl.foreground.as_ref().map(|flag| {
        flag.store(true, std::sync::atomic::Ordering::Release);
        crate::jobs::ForegroundPipe(std::sync::Arc::clone(flag))
    });
    job.resume();
    io.outf(format_args!("{}\n", job.cmd.trim_end_matches(" &")));
    crate::shell::flush_out();
    loop {
        if let Some(sig) = crate::proc::peek_unignored_signal() {
            crate::jobs::signal_entry(&sh.jobs.list[index], sig);
            // A delivered interrupt is not an exit acknowledgment. Reap a
            // prompt exit before returning the editor to the user, but keep
            // a job that ignores the signal visible and controllable.
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
            while !sh.jobs.list[index].poll() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
            if sh.jobs.list[index].status.is_some() {
                let (pid, _) = sh.jobs.reap(index);
                sh.close_coprocs_after_wait(io, Some(pid));
            }
            return Ok(128 + sig);
        }
        if sh.jobs.list[index].poll() {
            let (pid, status) = sh.jobs.reap(index);
            sh.close_coprocs_after_wait(io, Some(pid));
            return Ok(status);
        }
        if let Some(status) = sh.jobs.list[index].stop_status() {
            let job = &sh.jobs.list[index];
            io.errf(format_args!("\n[{}]+  Stopped                 {}\n", job.num, job.cmd));
            return Ok(status);
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
}

pub(super) fn background_job(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    if !sh.opts.interactive || crate::jobs::current().is_some() { return usage(sh, io, "bg: no interactive job control"); }
    let mut status = 0;
    for spec in args.iter().map(String::as_str).chain(args.is_empty().then_some("%+")) {
        if let Some(job) = sh.jobs.find(spec).map(|i| &sh.jobs.list[i]).filter(|job| !job.procsub) {
            if job.resume() {
                sh.last_bg = Some(job.pid);
                io.outf(format_args!("[{}]+ {}\n", job.num, job.cmd));
            }
            else { sh.err_kv2(io, "bg", spec, "job is running or does not support cooperative resumption"); status = 1; }
        } else { sh.err_kv2(io, "bg", spec, "no such job"); status = 1; }
    }
    status
}

pub(super) fn jobs_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut only_pid = false;
    let mut long = false;
    let mut running_only = false;
    let mut stopped_only = false;
    let mut changed_only = false;
    let mut specs = vec![];
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'p' => only_pid = true,
                    'l' => long = true,
                    'r' => running_only = true,
                    's' => stopped_only = true,
                    'n' => changed_only = true,
                    _ => {
                        sh.errf(io, format_args!("jobs: -{}: invalid option", c));
                        return 2;
                    }
                }
            }
        } else {
            specs.push(a.clone());
        }
    }
    let j = &mut sh.jobs;
    let (newest, previous) = {
        let mut marks = j.current_indices();
        (marks.next(), marks.next())
    };
    let n = j.list.len();
    let mut out = String::new();
    let mut done = vec![];
    for i in 0..n {
        if j.list[i].procsub {
            continue;
        }
        if !specs.is_empty() && !specs.iter().any(|s| j.find(s) == Some(i)) {
            continue;
        }
        let finished = j.list[i].poll();
        let e = &j.list[i];
        let stopped = e.stopped();
        if (running_only && (finished || stopped)) || (stopped_only && !stopped)
            || (changed_only && !finished && e.reported_stopped == Some(stopped)) {
            continue;
        }
        if only_pid {
            use std::fmt::Write as _;
            let _ = writeln!(out, "{}", e.pid);
            if changed_only {
                if finished { done.push(i); } else { j.list[i].reported_stopped = Some(stopped); }
            }
            continue;
        }
        let mark = if newest == Some(i) { '+' } else if previous == Some(i) { '-' } else { ' ' };
        let state = match e.status {
            None if stopped => "Stopped".to_string(),
            None => "Running".to_string(),
            Some(0) => "Done".to_string(),
            Some(s) if s > 128 => crate::jobs::sig_name(s - 128).map_or(format!("Exit {}", s), |n| match n {
                "TERM" => "Terminated".into(),
                "KILL" => "Killed".into(),
                "INT" => "Interrupt".into(),
                "HUP" => "Hangup".into(),
                other => other.to_string(),
            }),
            Some(s) => format!("Exit {}", s),
        };
        let cmd = if finished { e.cmd.trim_end_matches(" &").to_string() } else { e.cmd.clone() };
        use std::fmt::Write as _;
        if long {
            let _ = writeln!(out, "[{}]{} {:>5} {:<24}{}", e.num, mark, e.pid, state, cmd);
        } else {
            let _ = writeln!(out, "[{}]{}  {:<24}{}", e.num, mark, state, cmd);
        }
        if finished {
            done.push(i);
        } else {
            j.list[i].reported_stopped = Some(stopped);
        }
    }
    // Hide reported jobs, but keep their status for an explicit wait PID.
    for i in done.into_iter().rev() {
        j.report(i);
    }
    io.out(&out);
    0
}

#[inline(never)]
fn list_signals(io: &Io) {
    use std::fmt::Write as _;
    let mut s = String::new();
    for (k, (n, name)) in crate::jobs::SIGNALS.iter().enumerate() {
        let _ = write!(s, "{:>2}) SIG{}", n, name);
        s.push(if k % 5 == 4 { '\n' } else { '\t' });
    }
    if !s.ends_with('\n') {
        s.push('\n');
    }
    io.out(&s);
}

pub(super) fn kill(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    use crate::jobs;
    let mut st = 0;
    let mut sig = 15;
    let mut i = 0;
    let mut list = false;
    let mut targets = vec![];
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            targets.extend(args[i + 1..].iter().cloned());
            break;
        }
        if a == "-l" || a == "-L" {
            list = true;
        } else if a == "-s" || a == "-n" {
            i += 1;
            let v = args.get(i).cloned().unwrap_or_default();
            match jobs::sig_num(&v) {
                Some(n) => sig = n,
                None => {
                    sh.err_kv2(io, "kill", &(v), "invalid signal specification");
                    return 1;
                }
            }
        } else if a.starts_with('-') && a.len() > 1 && !list {
            match jobs::sig_num(&a[1..]) {
                Some(n) => sig = n,
                None => {
                    sh.err_kv2(io, "kill", &(&a[1..]), "invalid signal specification");
                    return 1;
                }
            }
        } else {
            targets.push(a.clone());
        }
        i += 1;
    }
    if list {
        if targets.is_empty() {
            list_signals(io);
            return 0;
        }
        for t in &targets {
            if let Ok(n) = t.parse::<i32>() {
                let n = if n > 128 { n - 128 } else { n };
                match jobs::sig_name(n) {
                    Some(name) => {
                        io.outf(format_args!("{}\n", name));
                    }
                    None => {
                        sh.err_kv2(io, "kill", &(t), "invalid signal specification");
                        st = 1;
                    }
                }
            } else {
                match jobs::sig_num(t) {
                    Some(n) => {
                        io.outf(format_args!("{}\n", n));
                    }
                    None => {
                        sh.err_kv2(io, "kill", &(t), "invalid signal specification");
                        st = 1;
                    }
                }
            }
        }
        return st;
    }
    if targets.is_empty() {
        sh.errmsg(io, "kill: usage: kill [-s sigspec | -n signum | -sigspec] pid | jobspec ... or kill -l [sigspec]");
        return 2;
    }
    for t in &targets {
        // our own jobs first (pid or %spec)
        {
            let j = &sh.jobs;
            if let Some(k) = j.find(t) {
                if !jobs::signal_entry(&j.list[k], sig) {
                    if jobs::is_stop_or_continue(sig) {
                        sh.err_kv2(io, "kill", t, "job does not support this stop or continue signal");
                    } else if sig != 0 {
                        sh.errf(io, format_args!("kill: ({}) - No such process", t));
                    }
                    st = 1;
                }
                continue;
            }
        }
        if t.starts_with('%') {
            sh.err_kv2(io, "kill", &(t), "no such job");
            st = 1;
            continue;
        }
        let pid: u32 = match t.parse() {
            Ok(p) => p,
            Err(_) => {
                sh.err_kv2(io, "kill", &(t), "arguments must be process or job IDs");
                st = 1;
                continue;
            }
        };
        if cfg!(windows) && pid == sh.shell_pid && jobs::is_stop_or_continue(sig) {
            sh.err_kv2(io, "kill", t, "the Windows shell process cannot be suspended");
            st = 1;
            continue;
        }
        // the shell itself or the current subshell: behave like a delivered signal
        if pid == sh.bashpid || pid == sh.shell_pid && sh.subshell == 0 {
            if sig == 0 {
                continue;
            }
            let name = jobs::sig_name(sig).unwrap_or("");
            match sh.traps.get(name).cloned() {
                Some(cmd) if cmd.is_empty() => continue, // ignored
                Some(cmd) => {
                    crate::shell::SIG_TRAP_PENDING.with(|p| p.borrow_mut().push(cmd));
                    crate::shell::SELF_SIG_ANY.store(true, std::sync::atomic::Ordering::Relaxed);
                    continue;
                }
                None => {
                    if matches!(sig, 17 | 18 | 23 | 28) {
                        continue; // CHLD CONT URG WINCH: ignored by default
                    }
                    crate::shell::SELF_SIGNAL.with(|s| s.set(sig));
                    crate::shell::SELF_SIG_ANY.store(true, std::sync::atomic::Ordering::Relaxed);
                    continue;
                }
            }
        }
        if pid == sh.shell_pid {
            // `kill $$` from a subshell thread: signal the whole shell process
            crate::shell::flush_out();
            #[cfg(unix)]
            {
                if pid > 0 && pid <= i32::MAX as u32 {
                    unsafe {
                        libc::kill(pid as i32, sig);
                    }
                }
                continue;
            }
            #[cfg(windows)]
            crate::proc::kill_all_and_exit(128 + sig, None);
        }
        if !jobs::signal_pid(pid, sig) {
            if cfg!(windows) && jobs::is_stop_or_continue(sig) {
                sh.err_kv2(io, "kill", t, "native processes do not support this stop or continue signal");
            } else if sig != 0 {
                sh.errf(io, format_args!("kill: ({}) - No such process", pid));
            }
            st = 1;
        }
    }
    st
}
