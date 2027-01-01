use super::*;

// ------------------------------------------------------------------ set

// Prefix '+' = default on, '-' = default off (packed into one &str to avoid static pointer/reloc tables).
const SHOPT_MISC: &str = "-extglob +checkwinsize -histappend -histverify +extquote +progcomp +promptvars +sourcepath +globasciiranges +cmdhist +complete_fullquote +force_fignore +hostcomplete +interactive_comments +patsub_replacement -shift_verbose -assoc_expand_once -localvar_inherit -extdebug -gnu_errfmt -dirspell -cdspell -autocd -cdable_vars -checkhash -checkjobs -direxpand -execfail +globskipdots -huponexit -lithist -login_shell -mailwarn -no_empty_cmd_completion -noexpand_translation -posix_path +progcomp_alias -restricted_shell -strict_line_endings";

pub fn shopt_is_enabled(opts: &crate::shell::Opts, name: &str) -> bool {
    match name {
        "login_shell" => opts.login_shell,
        "interactive_comments" => !opts.no_interactive_comments,
        "strict_line_endings" => opts.strict_line_endings,
        "nullglob" => opts.nullglob,
        "dotglob" => opts.dotglob,
        "globstar" => opts.globstar,
        "nocasematch" => opts.nocasematch,
        "failglob" => opts.failglob,
        "nocaseglob" => opts.nocaseglob,
        "inherit_errexit" => opts.inherit_errexit,
        "lastpipe" => opts.lastpipe,
        "localvar_unset" => opts.localvar_unset,
        "varredir_close" => opts.varredir_close,
        "xpg_echo" => opts.xpg_echo,
        "expand_aliases" => opts.expand_aliases,
        _ => match SHOPT_MISC.split(' ').find(|e| &e[1..] == name) {
            Some(entry) => (entry.as_bytes()[0] == b'+') ^ opts.misc_shopt.iter().any(|x| x == name),
            None => false,
        },
    }
}

fn set_opt_entries(sh: &Shell) -> [(&'static str, bool); 27] {
    [
        ("allexport", sh.opts.allexport),
        ("braceexpand", !sh.opts.nobraceexpand),
        ("emacs", sh.opts.edit_mode.emacs(sh.opts.interactive)),
        ("errexit", sh.opts.errexit),
        ("errtrace", sh.opts.errtrace),
        ("functrace", sh.opts.functrace),
        ("hashall", !sh.opts.nohash),
        ("histexpand", sh.opts.histexpand),
        ("history", sh.opts.history_enabled()),
        ("ignoreeof", sh.opts.ignoreeof),
        ("interactive-comments", !sh.opts.no_interactive_comments),
        ("keyword", sh.opts.keyword),
        ("monitor", sh.opts.monitor),
        ("noclobber", sh.opts.noclobber),
        ("noexec", sh.opts.noexec),
        ("noglob", sh.opts.noglob),
        ("nolog", sh.opts.nolog),
        ("notify", sh.opts.notify),
        ("nounset", sh.opts.nounset),
        ("onecmd", sh.opts.onecmd),
        ("physical", sh.opts.physical),
        ("pipefail", sh.opts.pipefail),
        ("posix", sh.opts.posix),
        ("privileged", false),
        ("verbose", sh.opts.verbose),
        ("vi", sh.opts.edit_mode == crate::interactive::EditMode::Vi),
        ("xtrace", sh.opts.xtrace),
    ]
}

pub fn shellopts_string(sh: &Shell) -> String {
    let mut out = String::new();
    for (n, v) in set_opt_entries(sh) {
        if v {
            if !out.is_empty() { out.push(':'); }
            out.push_str(n);
        }
    }
    out
}

pub fn bashopts_string(sh: &Shell) -> String {
    let mut names: Vec<&str> = Vec::new();
    for (n, v) in [
        ("dotglob", sh.opts.dotglob),
        ("failglob", sh.opts.failglob),
        ("globstar", sh.opts.globstar),
        ("inherit_errexit", sh.opts.inherit_errexit),
        ("lastpipe", sh.opts.lastpipe),
        ("localvar_unset", sh.opts.localvar_unset),
        ("nocaseglob", sh.opts.nocaseglob),
        ("nocasematch", sh.opts.nocasematch),
        ("nullglob", sh.opts.nullglob),
        ("varredir_close", sh.opts.varredir_close),
        ("xpg_echo", sh.opts.xpg_echo),
        ("expand_aliases", sh.opts.expand_aliases),
    ] {
        if v { names.push(n); }
    }
    for e in SHOPT_MISC.split(' ') {
        let name = &e[1..];
        if shopt_is_enabled(&sh.opts, name) {
            names.push(name);
        }
    }
    crate::runtime::sort_cold(&mut names, |a, b| a.cmp(b));
    names.join(":")
}

pub fn option_error(name: &str) -> &'static str {
    match name {
        "r" | "restricted" | "restricted_shell" => "restricted mode is not supported",
        "p" | "privileged" => "privileged mode is not supported",
        _ if name.len() == 1 => "invalid option",
        _ => "invalid option name",
    }
}

pub fn set_opt(sh: &mut Shell, name: &str, on: bool) -> bool {
    use crate::interactive::EditMode;
    match name {
        "interactive-comments" => sh.opts.no_interactive_comments = !on,
        "privileged" | "p" if !on => {}
        "hashall" | "h" => sh.opts.nohash = !on,
        "histexpand" | "H" => sh.opts.histexpand = on,
        "errexit" | "e" => sh.opts.errexit = on,
        "errtrace" | "E" => sh.opts.errtrace = on,
        "functrace" | "T" => sh.opts.functrace = on,
        "nounset" | "u" => sh.opts.nounset = on,
        "notify" | "b" => sh.opts.notify = on,
        "monitor" | "m" => sh.opts.monitor = on,
        "physical" | "P" => sh.opts.physical = on,
        "keyword" | "k" => sh.opts.keyword = on,
        "onecmd" | "t" => sh.opts.onecmd = on,
        "verbose" | "v" => sh.opts.verbose = on,
        "emacs" if on => sh.opts.edit_mode = EditMode::Emacs,
        "vi" if on => sh.opts.edit_mode = EditMode::Vi,
        "emacs" => { if sh.opts.edit_mode.emacs(sh.opts.interactive) { sh.opts.edit_mode = EditMode::Off; } }
        "vi" => { if sh.opts.edit_mode == EditMode::Vi { sh.opts.edit_mode = EditMode::Off; } }
        "history" => sh.opts.history = Some(on),
        "ignoreeof" => sh.opts.ignoreeof = on,
        "pipefail" => sh.opts.pipefail = on,
        "xtrace" | "x" => sh.opts.xtrace = on,
        "noglob" | "f" => sh.opts.noglob = on,
        "noclobber" | "C" => sh.opts.noclobber = on,
        "allexport" | "a" => sh.opts.allexport = on,
        "noexec" | "n" => sh.opts.noexec = on,
        "braceexpand" | "B" => sh.opts.nobraceexpand = !on,
        "posix" => {
            sh.opts.posix = on;
            if on { sh.opts.inherit_errexit = true; }
        }
        "nolog" => sh.opts.nolog = on,
        _ => return false,
    }
    true
}

#[inline(never)]
pub(super) fn set_builtin(sh: &mut Shell, args: &[String], io: &Io) -> R<i32> {
    if args.is_empty() {
        for (k, v) in sorted_vars(sh) {
            if let Some(s) = v.scalar() {
                io.outf(format_args!("{}={}\n", k, shell_quote(&s)));
            }
        }
        return Ok(0);
    }
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            sh.pos = args[i + 1..].to_vec();
            sh.pos_replaced = true;
            return Ok(0);
        }
        if a == "-" {
            sh.opts.xtrace = false;
            if i + 1 < args.len() {
                sh.pos = args[i + 1..].to_vec();
                sh.pos_replaced = true;
            }
            return Ok(0);
        }
        if (a.starts_with('-') || a.starts_with('+')) && a.len() > 1 {
            let on = a.starts_with('-');
            for c in a[1..].chars() {
                if c == 'o' {
                    i += 1;
                    match args.get(i) {
                        Some(name) => {
                            if !set_opt(sh, name, on) {
                                sh.err_kv2(io, "set", name, option_error(name));
                                return Ok(2);
                            }
                        }
                        None => {
                            for (n, v) in set_opt_entries(sh) {
                                if on {
                                    io.outf(format_args!("{:<15}\t{}\n", n, if v { "on" } else { "off" }));
                                } else {
                                    io.outf(format_args!("set {}o {}\n", if v { "-" } else { "+" }, n));
                                }
                            }
                        }
                    }
                } else if !set_opt(sh, c.encode_utf8(&mut [0; 4]), on) {
                    sh.errf(io, format_args!("set: -{}: {}", c, option_error(c.encode_utf8(&mut [0; 4]))));
                    return Ok(2);
                }
            }
            i += 1;
            continue;
        }
        sh.pos = args[i..].to_vec();
        sh.pos_replaced = true;
        return Ok(0);
    }
    Ok(0)
}

#[inline(never)]
pub fn shopt(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut on = None;
    let mut seen_s = false;
    let mut seen_u = false;
    let mut quiet = false;
    let mut print_reusable = false;
    let mut use_set_o = false;
    let mut names: Vec<&str> = vec![];
    let mut opts_done = false;
    for a in args {
        if !opts_done && a == "--" {
            opts_done = true;
            continue;
        }
        if !opts_done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    's' => { seen_s = true; on = Some(true); }
                    'u' => { seen_u = true; on = Some(false); }
                    'q' => quiet = true,
                    'p' => print_reusable = true,
                    'o' => use_set_o = true,
                    _ => return usage_opt(sh, io, "shopt", c),
                }
            }
        } else {
            opts_done = true;
            names.push(a.as_str());
        }
    }
    if seen_s && seen_u {
        sh.errmsg(io, "shopt: cannot set and unset shell options simultaneously");
        return 1;
    }
    let print_opt = |n: &str, v: bool, reusable: bool, is_set_o: bool| {
        if reusable {
            if is_set_o {
                io.outf(format_args!("set {}o {}\n", if v { "-" } else { "+" }, n));
            } else {
                io.outf(format_args!("shopt {} {}\n", if v { "-s" } else { "-u" }, n));
            }
        } else {
            io.outf(format_args!("{:<15}\t{}\n", n, if v { "on" } else { "off" }));
        }
    };
    if use_set_o {
        if names.is_empty() {
            if !quiet {
                for (n, v) in set_opt_entries(sh) {
                    if on.is_none_or(|want| want == v) {
                        print_opt(n, v, print_reusable, true);
                    }
                }
            }
            return 0;
        }
        let mut st = 0;
        for n in names {
            if let Some(v) = on {
                if !set_opt(sh, n, v) {
                    sh.err_kv2(io, "shopt", &n, option_error(n));
                    st = 1;
                }
                continue;
            }
            let found = set_opt_entries(sh).into_iter().find(|(k, _)| *k == n);
            match found {
                Some((_, v)) => {
                    if !quiet {
                        print_opt(n, v, print_reusable, true);
                    }
                    if !v { st = 1; }
                }
                None => {
                    sh.err_kv2(io, "shopt", &n, option_error(n));
                    st = 1;
                }
            }
        }
        return st;
    }
    if names.is_empty() {
        let mut list: Vec<(&str, bool)> = vec![
            ("dotglob", sh.opts.dotglob),
            ("failglob", sh.opts.failglob),
            ("globstar", sh.opts.globstar),
            ("inherit_errexit", sh.opts.inherit_errexit),
            ("lastpipe", sh.opts.lastpipe),
            ("localvar_unset", sh.opts.localvar_unset),
            ("nocaseglob", sh.opts.nocaseglob),
            ("nocasematch", sh.opts.nocasematch),
            ("nullglob", sh.opts.nullglob),
            ("varredir_close", sh.opts.varredir_close),
            ("xpg_echo", sh.opts.xpg_echo),
            ("expand_aliases", sh.opts.expand_aliases),
        ];
        for e in SHOPT_MISC.split(' ') {
            let n = &e[1..];
            let v = shopt_is_enabled(&sh.opts, n);
            list.push((n, v));
        }
        crate::runtime::sort_cold(&mut list, |a, b| a.0.cmp(b.0));
        if !quiet {
            for (n, v) in list {
                if on.is_none_or(|want| want == v) {
                    print_opt(n, v, print_reusable, false);
                }
            }
        }
        return 0;
    }
    let mut st = 0;
    for n in names {
        let slot: Option<&mut bool> = match n {
            "nullglob" => Some(&mut sh.opts.nullglob),
            "strict_line_endings" => Some(&mut sh.opts.strict_line_endings),
            "dotglob" => Some(&mut sh.opts.dotglob),
            "globstar" => Some(&mut sh.opts.globstar),
            "nocasematch" => Some(&mut sh.opts.nocasematch),
            "failglob" => Some(&mut sh.opts.failglob),
            "nocaseglob" => Some(&mut sh.opts.nocaseglob),
            "inherit_errexit" => Some(&mut sh.opts.inherit_errexit),
            "lastpipe" => Some(&mut sh.opts.lastpipe),
            "localvar_unset" => Some(&mut sh.opts.localvar_unset),
            "varredir_close" => Some(&mut sh.opts.varredir_close),
            "xpg_echo" => Some(&mut sh.opts.xpg_echo),
            "expand_aliases" => Some(&mut sh.opts.expand_aliases),
            _ => None,
        };
        let v = if let Some(s) = slot {
            if let Some(v) = on {
                *s = v;
                continue;
            }
            *s
        } else if let Some(entry) = SHOPT_MISC.split(' ').find(|e| &e[1..] == n) {
            let default_on = entry.as_bytes()[0] == b'+';
            if n == "login_shell" && on.is_some() {
                sh.err_kv2(io, "shopt", &n, "cannot set option");
                st = 1;
                continue;
            }
            if let Some(v) = on {
                if n == "interactive_comments" {
                    sh.opts.no_interactive_comments = !v;
                    continue;
                }
                if n == "restricted_shell" {
                    if v {
                        sh.err_kv2(io, "shopt", &n, option_error(n));
                        st = 1;
                    }
                    continue;
                }
                if path::IS_WIN && n == "posix_path" && v != sh.opts.shopt_enabled(n) {
                    if let Some(value) = sh.get_str("PATH") {
                        let converted = path::path_style(&value, v);
                        if let Some(var) = sh.lookup_mut_raw("PATH") {
                            if var.readonly || !matches!(var.val, crate::shell::Value::Str(_)) {
                                sh.err_kv(io, "shopt", "posix_path requires a writable scalar PATH");
                                st = 1;
                                continue;
                            }
                            var.val = crate::shell::Value::Str(converted);
                            sh.clear_command_hash();
                        }
                    }
                }
                if n == "extdebug" {
                    sh.opts.functrace = v;
                    sh.opts.errtrace = v;
                }
                if n == "extglob" {
                    crate::parser::EXTGLOB.store(v, std::sync::atomic::Ordering::Relaxed);
                }
                sh.opts.misc_shopt.retain(|x| x != n);
                if v != default_on { sh.opts.misc_shopt.push(n.into()); }
                continue;
            }
            shopt_is_enabled(&sh.opts, n)
        } else {
            sh.err_kv2(io, "shopt", &(n), "invalid shell option name");
            st = 1;
            continue;
        };
        if !quiet {
            print_opt(n, v, print_reusable, false);
        }
        if !v {
            st = 1;
        }
    }
    st
}
