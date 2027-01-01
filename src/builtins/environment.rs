use super::*;

// ------------------------------------------------------------- declare

pub(super) fn sorted_vars(sh: &Shell) -> Vec<(&String, &Var)> {
    let mut names: Vec<_> = sh.globals.iter().collect();
    for frame in sh.locals.iter().flatten() {
        names.retain(|(n, _)| !frame.contains_key(*n));
        names.extend(frame);
    }
    crate::runtime::sort_cold(&mut names, |a, b| a.0.cmp(b.0));
    names
}

pub fn declare(sh: &mut Shell, cmd: &str, args: Vec<DeclArg<'_>>, io: &Io) -> R<i32> {
    let mut flags_on = String::new();
    let mut flags_off = String::new();
    let mut items = vec![];
    let mut opts_done = false;
    let allow_plus = !matches!(cmd, "export" | "readonly");
    for a in args {
        match a {
            DeclArg::Word(w)
                if !opts_done
                    && w.len() > 1
                    && (w.starts_with('-') || (allow_plus && w.starts_with('+'))) =>
            {
                if w == "--" {
                    opts_done = true;
                    continue;
                }
                let is_minus = w.starts_with('-');
                for c in w[1..].chars() {
                    let valid = match cmd {
                        "export" | "readonly" => matches!(c, 'a' | 'A' | 'f' | 'n' | 'p'),
                        _ => matches!(
                            c,
                            'a' | 'A' | 'c' | 'f' | 'F' | 'g' | 'i' | 'I' | 'l' | 'n' | 'p' | 'r' | 't' | 'u' | 'x'
                        ),
                    };
                    if !valid {
                        let pfx = if is_minus { '-' } else { '+' };
                        sh.errf(io, format_args!("{}: {}{}: invalid option", cmd, pfx, c));
                        return Ok(2);
                    }
                    if is_minus {
                        flags_on.push(c);
                    } else {
                        flags_off.push(c);
                    }
                }
            }
            other => {
                opts_done = true;
                items.push(other)
            }
        }
    }
    if matches!(cmd, "declare" | "typeset" | "local") && flags_on.contains('a') && flags_on.contains('A') {
        sh.errf(io, format_args!("{}: -a: invalid option", cmd));
        return Ok(2);
    }
    let is_local = cmd == "local" || ((cmd == "declare" || cmd == "typeset") && !flags_on.contains('g') && sh.func_depth > 0);
    if cmd == "local" && sh.func_depth == 0 {
        sh.errmsg(io, "local: can only be used in a function");
        return Ok(1);
    }
    let export = cmd == "export" || flags_on.contains('x');
    let unexport = flags_off.contains('x') || (cmd == "export" && flags_on.contains('n'));
    let readonly = cmd == "readonly" || flags_on.contains('r');
    if flags_on.contains('f') || flags_on.contains('F') {
        let mut_func_flags = (cmd == "export" || cmd == "readonly" || flags_on.contains('x') || flags_on.contains('r')
            || flags_off.contains('x') || flags_off.contains('r'))
            && !flags_on.contains('F')
            && !flags_on.contains('p');
        let func_flag_str = |e: &crate::shell::FuncEntry| -> String {
            let mut fl = String::from("-f");
            if e.readonly { fl.push('r'); }
            if e.exported { fl.push('x'); }
            fl
        };
        if mut_func_flags && !items.is_empty() {
            let mut st = 0;
            for i in &items {
                if let DeclArg::Word(w) = i {
                    if let Some(e) = sh.funcs.get_mut(w) {
                        if flags_off.contains('r') && e.readonly {
                            sh.err_kv2(io, cmd, w, "readonly function");
                            st = 1;
                            continue;
                        }
                        if readonly {
                            std::sync::Arc::make_mut(e).readonly = true;
                        }
                        if export || unexport {
                            std::sync::Arc::make_mut(e).exported = !unexport;
                        }
                    } else {
                        if cmd == "readonly" || cmd == "export" {
                            sh.err_kv2(io, cmd, w, "not a function");
                        }
                        st = 1;
                    }
                }
            }
            return Ok(st);
        }
        // list functions
        let mut names: Vec<String> = sh.funcs.keys().cloned().collect();
        crate::runtime::sort_strs(&mut names);
        let mut st = 0;
        let mut out = String::new();
        use std::fmt::Write as _;
        if items.is_empty() {
            for n in names {
                if let Some(e) = sh.funcs.get(&n) {
                    if export && !e.exported { continue; }
                    if readonly && !e.readonly { continue; }
                    if flags_on.contains('F') {
                        let _ = writeln!(out, "declare {} {}", func_flag_str(e), n);
                    } else {
                        out.push_str(&format_func_entry(&n, e));
                        if e.exported || e.readonly || cmd == "export" || cmd == "readonly" {
                            let _ = writeln!(out, "declare {} {}", func_flag_str(e), n);
                        }
                    }
                }
            }
        } else {
            for i in &items {
                if let DeclArg::Word(w) = i {
                    if let Some(e) = sh.funcs.get(w) {
                        if flags_on.contains('F') {
                            let _ = writeln!(out, "{}", w);
                        } else {
                            out.push_str(&format_func_entry(w, e));
                            if flags_on.contains('p') && (e.exported || e.readonly) {
                                let _ = writeln!(out, "declare {} {}", func_flag_str(e), w);
                            }
                        }
                    } else {
                        st = 1;
                    }
                }
            }
        }
        if !out.is_empty() && write_stdout(sh, cmd, io, out.as_bytes()) != 0 {
            st = 1;
        }
        return Ok(st);
    }
    if items.is_empty() {
        let mut out = String::new();
        if cmd == "local" {
            // Print ONLY variables in the current function's local frame (never globals/env).
            if let Some(Some(frame)) = sh.locals.last() {
                let mut vars: Vec<(&String, &Var)> = frame.iter().collect();
                crate::runtime::sort_cold(&mut vars, |a, b| a.0.cmp(b.0));
                for (k, v) in vars {
                    if export && !v.exported { continue; }
                    if readonly && !v.readonly { continue; }
                    out.push_str(&describe_var(k, v));
                    out.push('\n');
                }
            }
            return Ok(write_stdout(sh, cmd, io, out.as_bytes()));
        }
        // print variables
        for (k, v) in sorted_vars(sh) {
            if (export || cmd == "export") && !v.exported {
                continue;
            }
            if readonly && !v.readonly {
                continue;
            }
            out.push_str(&describe_var(k, v));
            out.push('\n');
        }
        return Ok(write_stdout(sh, cmd, io, out.as_bytes()));
    }
    enum AssignRef<'a> { Borrow(&'a Assign), Owned(Assign) }
    impl<'a> AssignRef<'a> {
        fn get(&self) -> &Assign { match self { Self::Borrow(a) => a, Self::Owned(a) => a } }
    }
    let temp_env = if sh.temp_frame { sh.locals.pop() } else { None };
    let res: R<i32> = (|| {
    let mut st = 0;
    for it in items {
        let (name, assign): (String, Option<AssignRef<'_>>) = match it {
            DeclArg::Word(w) if cmd == "local" && w == "-" => {
                sh.local_opts.get_or_insert(sh.opts.set);
                continue;
            }
            DeclArg::Assign(a) => (a.name.clone(), Some(AssignRef::Borrow(a))),
            DeclArg::Word(w) => {
                if let Some(eq) = w.find('=') {
                    let (n, v) = w.split_at(eq);
                    let (n, append) = match n.strip_suffix('+') {
                        Some(x) => (x.to_string(), true),
                        None => (n.to_string(), false),
                    };
                    let (n, index) = match n.find('[') {
                        Some(o) => (n[..o].to_string(), Some(crate::ast::Word { parts: vec![crate::ast::WordPart::SQ(n[o + 1..].trim_end_matches(']').to_string())] })),
                        None => (n, None),
                    };
                    let a = Assign {
                        name: n.clone(),
                        index,
                        append,
                        value: crate::ast::AssignValue::Scalar(crate::ast::Word { parts: vec![crate::ast::WordPart::SQ(v[1..].to_string())] }),
                    };
                    (n, Some(AssignRef::Owned(a)))
                } else {
                    (w, None)
                }
            }
        };
        if !crate::parser::is_name(&name) {
            sh.errf(io, format_args!("{}: `{}': not a valid identifier", cmd, name));
            st = 1;
            continue;
        }
        if flags_on.contains('p') || flags_off.contains('p') {
            match temp_env.as_ref().and_then(|o| o.as_ref()).and_then(|m| m.get(&name)).or_else(|| sh.lookup_raw(&name)) {
                Some(v) => {
                    let line = format!("{}\n", describe_var(&name, v));
                    if write_stdout(sh, cmd, io, line.as_bytes()) != 0 {
                        st = 1;
                    }
                }
                None => {
                    sh.err_kv2(io, "declare", &(name), "not found");
                    st = 1;
                }
            }
            continue;
        }
        // Bash 5.3 still resolves a subscripted assignment through the visible
        // array. Whole-array and scalar declarations with -g target globals.
        let global = flags_on.contains('g') && matches!(cmd, "declare" | "typeset")
            && !assign.as_ref().is_some_and(|a| a.get().index.is_some());
        if is_local && sh.globals.get(&name).is_some_and(|v| v.readonly) {
            sh.err_kv2(io, cmd, &(name), "readonly variable");
            st = 1;
            continue;
        }
        if name == "PIPESTATUS" {
            sh.pipestatus_zero = false;
        }
        if is_local {
            let exists_here = sh.locals.last().and_then(|o| o.as_ref()).map_or(false, |f| f.contains_key(&name));
            if !exists_here {
                let inherit = flags_on.contains('I') || sh.opts.misc_shopt.iter().any(|x| x == "localvar_inherit");
                sh.declare_local_inherit(&name, inherit);
            }
        }
        if flags_off.contains('n') && !flags_on.contains('n') && cmd != "export" {
            if let Some(binding) = if global { sh.globals.get_mut(&name) } else { sh.lookup_mut_raw(&name) } {
                if binding.readonly && assign.is_some() {
                    sh.errf(io, format_args!("{}: readonly variable", name));
                    st = 1;
                    continue;
                }
                binding.nref = false;
            }
        }
        if flags_on.contains('n') && cmd != "export" {
            // nameref: store the target name itself, never resolved through
            let existing_ro = if global {
                sh.globals.get(&name).is_some_and(|v| v.readonly)
            } else {
                sh.lookup_mut_raw(&name).is_some_and(|v| v.readonly)
            };
            if existing_ro && assign.is_some() {
                sh.errf(io, format_args!("{}: readonly variable", name));
                st = 1;
                continue;
            }
            let target = match &assign {
                Some(a) => match &a.get().value {
                    crate::ast::AssignValue::Scalar(w) => sh.expand_nosplit(w, io)?,
                    _ => String::new(),
                },
                None => String::new(),
            };
            if assign.is_some() {
                if target.is_empty() {
                    sh.errf(io, format_args!("{}: `': not a valid identifier", cmd));
                    st = 1;
                    continue;
                }
                let valid_tgt = if crate::parser::is_name(&target) {
                    true
                } else if let Some((base, rest)) = target.split_once('[') {
                    crate::parser::is_name(base) && rest.ends_with(']') && rest.len() > 1
                } else {
                    false
                };
                if !valid_tgt {
                    sh.errf(io, format_args!("{}: `{}': invalid variable name for name reference", cmd, target));
                    st = 1;
                    continue;
                }
                let base = target.split('[').next().unwrap_or(&target);
                if base == name && !is_local {
                    sh.errf(io, format_args!("{}: {}: nameref variable self references not allowed", cmd, name));
                    st = 1;
                    continue;
                }
            }
            let binding_opt = if global { sh.globals.get_mut(&name) } else { sh.lookup_mut_raw(&name) };
            if let Some(binding) = binding_opt {
                binding.nref = true;
                if assign.is_some() {
                    binding.val = Value::Str(target);
                    binding.unset = false;
                }
                if export || unexport { binding.exported = !unexport; }
                binding.readonly |= readonly;
            } else {
                let mut v = Var { nref: true, unset: assign.is_none(), ..Var::new(target) };
                if export || unexport { v.exported = !unexport; }
                v.readonly |= readonly;
                sh.globals.insert(name.clone(), v);
            }
            sh.has_nref = true;
            continue;
        }
        if flags_off.contains('r') && !flags_on.contains('r') && sh.binding(&name, global).is_some_and(|v| v.readonly) {
            sh.err_kv2(io, cmd, &(name), "readonly variable");
            st = 1;
            continue;
        }
        if assign.is_some() && sh.binding(&name, global).is_some_and(|v| v.readonly) {
            sh.errf(io, format_args!("{}: readonly variable", name));
            st = 1;
            continue;
        }
        if flags_on.contains(['a', 'A', 'i', 'l', 'u', 'c']) || flags_off.contains(['i', 'l', 'u', 'c']) {
            if let Some(existing) = sh.binding(&name, global) {
                if flags_on.contains('A') && matches!(existing.val, Value::Arr(_)) {
                    sh.errf(io, format_args!("{}: {}: cannot convert indexed to associative array", cmd, name));
                    st = 1;
                    continue;
                }
                if flags_on.contains('a') && matches!(existing.val, Value::Assoc(_)) {
                    sh.errf(io, format_args!("{}: {}: cannot convert associative to indexed array", cmd, name));
                    st = 1;
                    continue;
                }
            }
            if sh.binding(&name, global).is_none() {
                sh.globals.insert(name.clone(), Var { unset: true, ..Var::new(String::new()) });
            }
            if let Some(v) = sh.binding_mut(&name, global) {
                if flags_on.contains('A') && !matches!(v.val, Value::Assoc(_)) {
                    v.val = Value::Assoc(crate::shell::AMap::default());
                } else if flags_on.contains('a') {
                    if let Value::Str(s) = &mut v.val {
                        let mut m = BTreeMap::new();
                        if !v.unset { m.insert(0, std::mem::take(s)); }
                        v.val = Value::Arr(m);
                    } else if let Value::Int(n) = v.val {
                        let mut m = BTreeMap::new();
                        if !v.unset { m.insert(0, n.to_string()); }
                        v.val = Value::Arr(m);
                    }
                }
                if flags_on.contains('i') { v.integer = true; }
                if flags_off.contains('i') { v.integer = false; }
                let (on_u, on_l, on_c) = (flags_on.contains('u'), flags_on.contains('l'), flags_on.contains('c'));
                match (on_u, on_l, on_c) {
                    (true, false, false) => v.case = b'u',
                    (false, true, false) => v.case = b'l',
                    (false, false, true) => v.case = b'c',
                    (false, false, false) => {
                        if v.case != 0 && flags_off.contains(v.case as char) {
                            v.case = 0;
                        }
                    }
                    _ => v.case = 0,
                }
            }
        }
        if let Some(a) = assign {
            let mut reparsed_prog: Option<crate::ast::Program> = None;
            if (flags_on.contains('a') || flags_on.contains('A')) && a.get().index.is_none() {
                if let crate::ast::AssignValue::Scalar(w) = &a.get().value {
                    let s = sh.expand_nosplit(w, io)?;
                    if s.starts_with('(') && s.ends_with(')') {
                        let eq = if a.get().append { "+=" } else { "=" };
                        let src = format!("{}{}{}", name, eq, s);
                        if let Ok(prog) = crate::parser::parse_script(&src) {
                            let is_arr = prog.items.first().and_then(|it| {
                                if let crate::ast::Command::Simple(sc) = &*it.cmd.first.cmds[0] {
                                    sc.assigns.first().map(|pa| matches!(pa.value, crate::ast::AssignValue::Array(_)))
                                } else {
                                    None
                                }
                            }).unwrap_or(false);
                            if is_arr {
                                reparsed_prog = Some(prog);
                            }
                        }
                    }
                }
            }
            let assign_ref = match &reparsed_prog {
                Some(prog) => {
                    let crate::ast::Command::Simple(sc) = &*prog.items[0].cmd.first.cmds[0] else { unreachable!() };
                    &sc.assigns[0]
                }
                None => a.get(),
            };
            match sh.do_assign(assign_ref, io, global)? {
                Ok(()) => {}
                Err(e) => {
                    // an integer variable's arithmetic failing ends the script like bash
                    // (`declare: 5/0: division by 0 ...`, status 1)
                    if crate::arith::is_expr_err(&e) {
                        sh.errf(io, format_args!("{}: {}", cmd, e));
                        return Err(crate::shell::Flow::IntArith(1));
                    }
                    sh.errmsg(io, &e);
                    if crate::arith::is_unbound(&e) {
                        return Err(crate::shell::Flow::Exit(sh.fatal_status()));
                    }
                    st = 1;
                    continue;
                }
            }
        } else if let Some(tv) = temp_env.as_ref().and_then(|o| o.as_ref()).and_then(|m| m.get(&name)) {
            // Prefix assignment (`K=inner export K` / `readonly K` / `declare -x K` / `local K`):
            // promote the temporary binding into the target scope (exported for non-local).
            if sh.binding(&name, global).is_some_and(|v| v.readonly) {
                sh.errf(io, format_args!("{}: readonly variable", name));
                st = 1;
                continue;
            }
            let promote_export = !is_local;
            if let Some(v) = sh.binding_mut(&name, global) {
                v.val = tv.val.clone();
                v.unset = false;
                if promote_export { v.exported = true; }
            } else {
                let mut nv = tv.clone();
                nv.exported = promote_export;
                sh.globals.insert(name.clone(), nv);
            }
        } else if (export || readonly) && sh.binding(&name, global).is_none() {
            sh.globals.insert(name.clone(), Var { unset: true, ..Var::new(String::new()) });
        }
        if export || unexport || readonly {
            if let Some(v) = if global { sh.globals.get_mut(&name) } else { sh.lookup_mut_raw(&name) } {
                if export || unexport { v.exported = !unexport; }
                v.readonly |= readonly;
            }
        }
    }
    Ok(st)
    })();
    if let Some(te) = temp_env {
        sh.locals.push(te);
    }
    res
}

#[inline(never)]
fn describe_var(name: &str, v: &Var) -> String {
    use std::fmt::Write as _;
    let fl = v.flags();
    let mut out = String::with_capacity(name.len() + 24);
    out.push_str("declare ");
    if fl.is_empty() {
        out.push_str("--");
    } else {
        out.push('-');
        out.push_str(&fl);
    }
    out.push(' ');
    out.push_str(name);
    if v.unset {
        return out;
    }
    out.push('=');
    match &v.val {
        Value::Str(s) => {
            out.push('"');
            for c in s.chars() {
                if matches!(c, '\\' | '"' | '$' | '`') {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        }
        Value::Int(n) => {
            let _ = write!(out, "\"{}\"", n);
        }
        Value::Arr(m) => {
            out.push('(');
            for (idx, (k, v)) in m.iter().enumerate() {
                if idx > 0 { out.push(' '); }
                let _ = write!(out, "[{}]=\"", k);
                for c in v.chars() {
                    if matches!(c, '\\' | '"' | '$' | '`') { out.push('\\'); }
                    out.push(c);
                }
                out.push('"');
            }
            out.push(')');
        }
        Value::Assoc(m) => {
            out.push('(');
            for (idx, (k, v)) in m.iter().enumerate() {
                if idx > 0 { out.push(' '); }
                out.push('[');
                out.push_str(&crate::expand::quote_key(k));
                out.push_str("]=\"");
                for c in v.chars() {
                    if matches!(c, '\\' | '"' | '$' | '`') { out.push('\\'); }
                    out.push(c);
                }
                out.push('"');
            }
            if m.is_empty() {
                out.push(')');
            } else {
                out.push_str(" )");
            }
        }
    }
    out
}
