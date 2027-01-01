use super::*;

impl Shell {
    pub(super) fn run_simple(&mut self, sc: &SimpleCmd, io: &mut Io) -> R<i32> {
        self.line = sc.line;
        let defer_flow = if !self.traps.is_empty() {
            match self.maybe_debug_simple(sc, io)? {
                Some(Ok(true)) => return Ok(0),
                Some(Err(f)) => Some(f),
                _ => None,
            }
        } else {
            None
        };
        let r = self.run_simple_inner(sc, io);
        if let Some(f) = defer_flow {
            if r.is_ok() {
                return Err(f);
            }
        }
        r
    }

    fn run_assign_only(&mut self, sc: &SimpleCmd, io: &mut Io) -> R<i32> {
        // assignments only (+ redirections). `$?` inside still reads the previous status.
        if !sc.assigns.is_empty() {
            self.last_arg.clear();
        }
        let subs_before = self.cmdsubs;
        let mut st = 0;
        for a in &sc.assigns {
            if let Err(e) = self.do_assign(a, io, false)? {
                self.errmsg(io, &e);
                if crate::arith::is_unbound(&e) {
                    return Err(Flow::Exit(self.fatal_status()));
                }
                if crate::arith::is_expr_err(&e) {
                    return Err(Flow::IntArith(1));
                }
                if e.contains("readonly") || e.ends_with(": bad array subscript") || e.ends_with(": circular name reference") {
                    return Err(Flow::CmdAbort(1));
                }
                st = 1;
            }
        }
        if st == 0 && self.cmdsubs != subs_before {
            st = self.status;
        }
        if !sc.redirs.is_empty() {
            let redir_mark = match self.apply_temp_redirs(&sc.redirs, io) {
                Ok(m) => m,
                Err(e) => return self.redir_errmsg(io, e),
            };
            self.restore_temp_redirs(redir_mark, io);
        }
        if self.opts.xtrace && !sc.assigns.is_empty() {
            let mut t = String::new();
            for a in &sc.assigns {
                if !t.is_empty() { t.push(' '); }
                t.push_str(&a.name);
                t.push('=');
                if let Some(v) = self.get_str(&a.name) {
                    t.push_str(&quote_for_trace(&v));
                }
            }
            self.trace(io, &t);
        }
        Ok(st)
    }

    /// Outlined zero-allocation fast path for `printf -v VAR [--] FMT args...` with plain literals,
    /// scalar variables, `"pre$var"`, and pure `$((...))` expressions.
    #[inline(never)]
    fn try_fast_printf_v(&mut self, sc: &SimpleCmd, io: &mut Io) -> R<Option<i32>> {
        let vname = match sc.words[2].parts.as_slice() {
            [WordPart::SQ(v)] => v.as_str(),
            [WordPart::Lit(v)] if v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => v.as_str(),
            _ => return Ok(None),
        };
        let (fmt_idx, allow_dash_fmt) = match sc.words[3].parts.as_slice() {
            [WordPart::Lit(s)] if s == "--" && sc.words.len() >= 5 => (4usize, true),
            _ => (3usize, false),
        };
        let fmt_s: &str = match sc.words[fmt_idx].parts.as_slice() {
            [WordPart::Lit(f)]
                if (allow_dash_fmt || !f.starts_with('-'))
                    && !f.as_bytes().iter().any(|&b| matches!(b, b'{' | b'*' | b'?' | b'[')) =>
            {
                f.as_str()
            }
            [WordPart::SQ(f)] if allow_dash_fmt || !f.starts_with('-') => f.as_str(),
            [WordPart::DQ(parts)] => match parts.as_slice() {
                [] => "",
                [WordPart::SQ(f)] | [WordPart::Lit(f)] if allow_dash_fmt || !f.starts_with('-') => f.as_str(),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let arg_words = &sc.words[fmt_idx + 1..];
        if arg_words.len() > 8 {
            return Ok(None);
        }
        let mut stack_buf = [0u8; 512];
        let mut stack_pos = 0usize;
        let mut arg_ranges = [(0usize, 0usize); 8];
        let mut is_stack = [false; 8];
        let mut borrowed = [""; 8];
        let nargs = arg_words.len();
        let mut default_ifs_cache: Option<bool> = None;
        let mut ok = true;
        for (idx, w) in arg_words.iter().enumerate() {
            let (simple_param, quoted): (Option<&str>, bool) = match w.parts.as_slice() {
                [WordPart::Param(pe)]
                    if matches!(pe.sub, Subscript::None) && matches!(pe.op, ParamOp::Plain) =>
                {
                    (Some(pe.name.as_str()), false)
                }
                [WordPart::DQ(inner)] => match inner.as_slice() {
                    [WordPart::Param(pe)]
                        if matches!(pe.sub, Subscript::None) && matches!(pe.op, ParamOp::Plain) =>
                    {
                        (Some(pe.name.as_str()), true)
                    }
                    _ => (None, true),
                },
                _ => (None, false),
            };
            if let Some(pn) = simple_param {
                let ifs_ok = quoted || *default_ifs_cache.get_or_insert_with(|| self.ifs_str() == " \t\n");
                if !self.has_nref && !may_be_special_read(pn) && ifs_ok {
                    match self.lookup(pn) {
                        Some(Var { val: Value::Int(nv), unset: false, .. }) if stack_pos + 24 <= stack_buf.len() => {
                            let len = fmt_i64_bytes(*nv, &mut stack_buf[stack_pos..]);
                            arg_ranges[idx] = (stack_pos, stack_pos + len);
                            stack_pos += len;
                            is_stack[idx] = true;
                            continue;
                        }
                        Some(Var { val: Value::Str(sv), unset: false, .. })
                            if stack_pos + sv.len() <= stack_buf.len()
                                && (quoted
                                    || (!sv.is_empty()
                                        && !sv.as_bytes().iter().any(|&b| {
                                            matches!(b, b' ' | b'\t' | b'\n' | b'*' | b'?' | b'[' | b'(')
                                        }))) =>
                        {
                            let len = sv.len();
                            stack_buf[stack_pos..stack_pos + len].copy_from_slice(sv.as_bytes());
                            arg_ranges[idx] = (stack_pos, stack_pos + len);
                            stack_pos += len;
                            is_stack[idx] = true;
                            continue;
                        }
                        _ => {}
                    }
                }
                ok = false;
                break;
            }
            match w.parts.as_slice() {
                [] => {
                    borrowed[idx] = "";
                }
                [WordPart::Lit(s)] if !s.as_bytes().iter().any(|&b| matches!(b, b'{' | b'*' | b'?' | b'[')) => {
                    borrowed[idx] = s.as_str();
                }
                [WordPart::SQ(s)] => {
                    borrowed[idx] = s.as_str();
                }
                [WordPart::Arith(aw)] => {
                    let ifs_ok = *default_ifs_cache.get_or_insert_with(|| self.ifs_str() == " \t\n");
                    if !self.has_nref && ifs_ok && stack_pos + 24 <= stack_buf.len() {
                        if let [WordPart::Lit(t)] = aw.parts.as_slice() {
                            if !t.contains('=') && !t.contains("++") && !t.contains("--") && !t.contains('[') {
                                if let Ok(n) = crate::arith::eval_cmd(t, self) {
                                    let len = fmt_i64_bytes(n, &mut stack_buf[stack_pos..]);
                                    arg_ranges[idx] = (stack_pos, stack_pos + len);
                                    stack_pos += len;
                                    is_stack[idx] = true;
                                    continue;
                                }
                            }
                        }
                    }
                    ok = false;
                    break;
                }
                [WordPart::DQ(inner)] => match inner.as_slice() {
                    [] => borrowed[idx] = "",
                    [WordPart::SQ(s)] | [WordPart::Lit(s)] => borrowed[idx] = s.as_str(),
                    [WordPart::Lit(pre) | WordPart::SQ(pre), WordPart::Param(pe)]
                        if !self.has_nref
                            && matches!(pe.sub, Subscript::None)
                            && matches!(pe.op, ParamOp::Plain)
                            && !may_be_special_read(&pe.name) =>
                    {
                        match self.lookup(&pe.name) {
                            Some(Var { val: Value::Int(nv), unset: false, .. })
                                if stack_pos + pre.len() + 24 <= stack_buf.len() =>
                            {
                                let start = stack_pos;
                                stack_buf[stack_pos..stack_pos + pre.len()].copy_from_slice(pre.as_bytes());
                                stack_pos += pre.len();
                                let nlen = fmt_i64_bytes(*nv, &mut stack_buf[stack_pos..]);
                                stack_pos += nlen;
                                arg_ranges[idx] = (start, stack_pos);
                                is_stack[idx] = true;
                            }
                            Some(Var { val: Value::Str(sv), unset: false, .. })
                                if stack_pos + pre.len() + sv.len() <= stack_buf.len() =>
                            {
                                let start = stack_pos;
                                stack_buf[stack_pos..stack_pos + pre.len()].copy_from_slice(pre.as_bytes());
                                stack_pos += pre.len();
                                stack_buf[stack_pos..stack_pos + sv.len()].copy_from_slice(sv.as_bytes());
                                stack_pos += sv.len();
                                arg_ranges[idx] = (start, stack_pos);
                                is_stack[idx] = true;
                            }
                            _ => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    [WordPart::Arith(aw)] if !self.has_nref && stack_pos + 24 <= stack_buf.len() => {
                        if let [WordPart::Lit(t)] = aw.parts.as_slice() {
                            if !t.contains('=') && !t.contains("++") && !t.contains("--") && !t.contains('[') {
                                if let Ok(n) = crate::arith::eval_cmd(t, self) {
                                    let len = fmt_i64_bytes(n, &mut stack_buf[stack_pos..]);
                                    arg_ranges[idx] = (stack_pos, stack_pos + len);
                                    stack_pos += len;
                                    is_stack[idx] = true;
                                    continue;
                                }
                            }
                        }
                        ok = false;
                        break;
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                },
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let mut slices = [""; 8];
            for idx in 0..nargs {
                slices[idx] = if is_stack[idx] {
                    let (s, e) = arg_ranges[idx];
                    std::str::from_utf8(&stack_buf[s..e]).unwrap()
                } else {
                    borrowed[idx]
                };
            }
            if builtins::printf_v_fast(self, vname, fmt_s, &slices[..nargs]) {
                self.last_arg.clear();
                self.last_arg.push_str(if nargs > 0 { slices[nargs - 1] } else { fmt_s });
                self.after_builtin(io)?;
                return Ok(Some(0));
            }
        }
        Ok(None)
    }

    pub(super) fn run_simple_inner(&mut self, sc: &SimpleCmd, io: &mut Io) -> R<i32> {
        if sc.words.is_empty() {
            return self.run_assign_only(sc, io);
        }
        if !sc.decl_assigns.is_empty() {
            // perf: `local a=$1 b=x` inside a function (plain scalar assignments only, no options,
            // no redirections) - the same steps `declare` takes, without building its argument list.
            if matches!(sc.words[0].parts.as_slice(), [WordPart::Lit(t)] if t == "local")
                && self.func_depth > 0
                && sc.redirs.is_empty()
                && !self.opts.xtrace
                && sc.decl_assigns.len() + 1 == sc.words.len()
                && sc.decl_assigns.iter().all(|(_, a)| a.index.is_none() && matches!(a.value, AssignValue::Scalar(_)))
                && !self.funcs.contains_key("local")
            {
                let mut st = 0;
                let inherit = !self.opts.misc_shopt.is_empty()
                    && self.opts.misc_shopt.iter().any(|x| x == "localvar_inherit");
                let top_idx = self.locals.len() - 1;
                for (_, a) in &sc.decl_assigns {
                    if !inherit
                        && !self.has_nref
                        && !self.opts.allexport
                        && !a.append
                        && a.name != "OPTIND"
                        && a.name != "FUNCNEST"
                        && !self.locals[top_idx].as_ref().is_some_and(|f| f.contains_key(&a.name))
                        && !self.globals.contains_key(&a.name)
                        && !self.locals[..top_idx].iter().flatten().any(|f| f.contains_key(&a.name))
                    {
                        if let AssignValue::Scalar(w) = &a.value {
                            let val_opt = match w.parts.as_slice() {
                                [WordPart::Param(pe)]
                                    if matches!(pe.sub, Subscript::None)
                                        && matches!(pe.op, ParamOp::Plain)
                                        && pe.name.len() == 1
                                        && matches!(pe.name.as_bytes()[0], b'1'..=b'9') =>
                                {
                                    let idx = (pe.name.as_bytes()[0] - b'1') as usize;
                                    match self.pos.get(idx) {
                                        Some(s) => Some(s.clone()),
                                        None if !self.opts.nounset => Some(String::new()),
                                        None => None,
                                    }
                                }
                                _ => None,
                            };
                            let val = match val_opt {
                                Some(v) => v,
                                None => self.expand_nosplit(w, io)?,
                            };
                            let top = self.locals[top_idx].get_or_insert_with(|| {
                                FRAME_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default()
                            });
                            top.insert(a.name.clone(), Var::new(val));
                            continue;
                        }
                    }
                    self.declare_local_inherit(&a.name, inherit);
                    if self.lookup(&a.name).map_or(false, |v| v.readonly) {
                        self.errf(io, format_args!("{}: readonly variable", a.name));
                        st = 1;
                        continue;
                    }
                    if let Err(e) = self.do_assign(a, io, false)? {
                        if crate::arith::is_expr_err(&e) {
                            self.errf(io, format_args!("local: {}", e));
                            return Err(Flow::IntArith(1));
                        }
                        self.errmsg(io, &e);
                        if crate::arith::is_unbound(&e) {
                            return Err(Flow::Exit(self.fatal_status()));
                        }
                        st = 1;
                    }
                }
                return Ok(st);
            }
            let first = self.expand_words(&sc.words[..1], io)?;
            if let Some(name) = first.first().cloned() {
                if matches!(name.as_str(), "local" | "declare" | "typeset" | "export" | "readonly") && !self.funcs.contains_key(&name) {
                    let mut dargs = vec![];
                    for (i, w) in sc.words.iter().enumerate().skip(1) {
                        if let Some((_, a)) = sc.decl_assigns.iter().find(|(j, _)| *j == i) {
                            dargs.push(builtins::DeclArg::Assign(a));
                        } else {
                            for s in self.expand_words(std::slice::from_ref(w), io)? {
                                dargs.push(builtins::DeclArg::Word(s));
                            }
                        }
                    }
                    if self.opts.xtrace {
                        self.trace(io, &format!("{} ...", name));
                    }
                    let temps = self.eval_prefix_assigns(&sc.assigns, io)?;
                    let redir_mark = match self.apply_temp_redirs(&sc.redirs, io) {
                        Ok(m) => m,
                        Err(e) => {
                            let st = self.redir_errmsg(io, e)?;
                            return if self.opts.posix && builtins::is_special_builtin(&name) {
                                Err(Flow::Exit(st))
                            } else {
                                Ok(st)
                            };
                        }
                    };
                    let r = if self.opts.posix && builtins::is_special_builtin(&name) {
                        let mut err_res = None;
                        for (k, v) in temps {
                            if let Err(e) = self.set_var(&k, v) {
                                self.errmsg(io, &e);
                                err_res = Some(Err(Flow::Exit(1)));
                                break;
                            }
                        }
                        match err_res {
                            Some(e) => e,
                            None => builtins::declare(self, &name, dargs, io),
                        }
                    } else {
                        self.with_temps(temps, |s| builtins::declare(s, &name, dargs, io))
                    };
                    self.restore_temp_redirs(redir_mark, io);
                    return r;
                }
            }
        }
        if sc.decl_assigns.is_empty()
            && sc.redirs.is_empty()
            && !self.opts.xtrace
            && !self.has_nref
            && !sc.words.is_empty()
            && sc.words.len() <= 16
            && matches!(sc.words[0].parts.as_slice(), [WordPart::Lit(t)] if t == "read")
            && (self.funcs.is_empty() || !self.funcs.contains_key("read"))
            && sc.assigns.len() <= 1
        {
            let plain_ifs: Option<Option<&str>> = if sc.assigns.is_empty() {
                Some(None)
            } else {
                let a = &sc.assigns[0];
                if a.name == "IFS"
                    && a.index.is_none()
                    && !a.append
                    && !self.lookup("IFS").is_some_and(|v| v.readonly)
                {
                    match &a.value {
                        AssignValue::Scalar(w) => match w.parts.as_slice() {
                            [] => Some(Some("")),
                            [WordPart::Lit(s)] | [WordPart::SQ(s)] => Some(Some(s.as_str())),
                            _ => None,
                        },
                        _ => None,
                    }
                } else {
                    None
                }
            };
            if let Some(ifs_ovr) = plain_ifs {
                let mut args_buf = [""; 15];
                let mut ok = true;
                let n = sc.words.len() - 1;
                for (i, w) in sc.words[1..].iter().enumerate() {
                    let s = match w.parts.as_slice() {
                        [] => "",
                        [WordPart::Lit(s)] | [WordPart::SQ(s)] => s.as_str(),
                        _ => {
                            ok = false;
                            break;
                        }
                    };
                    if ifs_ovr.is_some() && (s == "IFS" || s.starts_with("IFS[")) {
                        ok = false;
                        break;
                    }
                    args_buf[i] = s;
                }
                if ok {
                    self.last_arg.clear();
                    self.last_arg.push_str(if n > 0 { args_buf[n - 1] } else { "read" });
                    let r = builtins::read_fast(self, &args_buf[..n], ifs_ovr, io);
                    self.after_builtin(io)?;
                    return r;
                }
            }
        }
        if sc.assigns.is_empty() && sc.redirs.is_empty() && !self.opts.xtrace {
            // Fast path for no-op `:` / `true` / `false` (zero argv Vec allocation in loops).
            if sc.words.len() == 1 {
                if let [WordPart::Lit(cmd)] = sc.words[0].parts.as_slice() {
                    if (cmd == ":" || cmd == "true" || cmd == "false")
                        && (self.funcs.is_empty() || !self.funcs.contains_key(cmd.as_str()))
                    {
                        self.last_arg.clear();
                        self.last_arg.push_str(cmd);
                        return Ok(if cmd == "false" { 1 } else { 0 });
                    }
                }
            }
            // Zero-allocation fast path for common `[ LHS OP RHS ]` / `test LHS OP RHS` integer/string checks.
            if !self.has_nref && sc.words.len() >= 3 && sc.words.len() <= 5 {
                if let [WordPart::Lit(cmd)] = sc.words[0].parts.as_slice() {
                    let is_bracket = cmd == "[";
                    if (is_bracket || cmd == "test")
                        && (self.funcs.is_empty() || !self.funcs.contains_key(cmd.as_str()))
                        && (!is_bracket || matches!(sc.words.last().unwrap().parts.as_slice(), [WordPart::Lit(t)] if t == "]"))
                    {
                        let targs = if is_bracket {
                            &sc.words[1..sc.words.len() - 1]
                        } else {
                            &sc.words[1..]
                        };
                        let default_ifs = self.ifs_str() == " \t\n";
                        if targs.len() == 3 {
                            if let [WordPart::Lit(op)] = targs[1].parts.as_slice() {
                                if matches!(op.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge") {
                                    if let (Some(li), Some(ri)) = (
                                        self.try_word_as_i64(&targs[0], default_ifs),
                                        self.try_word_as_i64(&targs[2], default_ifs),
                                    ) {
                                        let ok = match op.as_str() {
                                            "-eq" => li == ri,
                                            "-ne" => li != ri,
                                            "-lt" => li < ri,
                                            "-le" => li <= ri,
                                            "-gt" => li > ri,
                                            _ => li >= ri,
                                        };
                                        self.last_arg.clear();
                                        if is_bracket {
                                            self.last_arg.push(']');
                                        } else {
                                            let mut b = [0u8; 24];
                                            let mut mag = ri.unsigned_abs();
                                            let mut pos = 24;
                                            if mag == 0 {
                                                pos -= 1;
                                                b[pos] = b'0';
                                            } else {
                                                while mag > 0 {
                                                    pos -= 1;
                                                    b[pos] = b'0' + (mag % 10) as u8;
                                                    mag /= 10;
                                                }
                                            }
                                            if ri < 0 {
                                                pos -= 1;
                                                b[pos] = b'-';
                                            }
                                            self.last_arg.push_str(std::str::from_utf8(&b[pos..]).unwrap());
                                        }
                                        return Ok(if ok { 0 } else { 1 });
                                    }
                                }
                            }
                        } else if targs.len() == 2 {
                            if let [WordPart::Lit(op)] = targs[0].parts.as_slice() {
                                if op == "-z" || op == "-n" {
                                    let empty_opt: Option<(bool, Option<&str>)> = match targs[1].parts.as_slice() {
                                        [WordPart::DQ(inner)] => match inner.as_slice() {
                                            [] => Some((true, Some(""))),
                                            [WordPart::SQ(s)] | [WordPart::Lit(s)] => Some((s.is_empty(), Some(s.as_str()))),
                                            [WordPart::Param(pe)]
                                                if matches!(pe.sub, Subscript::None)
                                                    && matches!(pe.op, ParamOp::Plain)
                                                    && !may_be_special_read(&pe.name) =>
                                            {
                                                match self.lookup_raw(&pe.name) {
                                                    Some(Var { val: Value::Str(s), unset: false, .. }) => {
                                                        Some((s.is_empty(), if is_bracket { None } else { Some(s.as_str()) }))
                                                    }
                                                    Some(Var { val: Value::Int(_), unset: false, .. }) if is_bracket => {
                                                        Some((false, None))
                                                    }
                                                    _ => None,
                                                }
                                            }
                                            _ => None,
                                        },
                                        _ => None,
                                    };
                                    if let Some((is_emp, last_s)) = empty_opt {
                                        let ok = if op == "-z" { is_emp } else { !is_emp };
                                        let last_copy = last_s.map(|s| s.to_owned());
                                        self.last_arg.clear();
                                        if is_bracket {
                                            self.last_arg.push(']');
                                        } else if let Some(ls) = last_copy {
                                            self.last_arg.push_str(&ls);
                                        }
                                        return Ok(if ok { 0 } else { 1 });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // Outlined zero-allocation fast path for `printf -v VAR [--] FMT args...`.
            if sc.words.len() >= 4
                && sc.words.len() <= 13
                && matches!(sc.words[0].parts.as_slice(), [WordPart::Lit(c)] if c == "printf")
                && matches!(sc.words[1].parts.as_slice(), [WordPart::Lit(f)] if f == "-v")
                && (self.funcs.is_empty() || !self.funcs.contains_key("printf"))
            {
                if let Some(st) = self.try_fast_printf_v(sc, io)? {
                    return Ok(st);
                }
            }
        }
        // Fast function-call path: avoids allocating argv[0] (the function name) and double-cloning argv[1..].
        if !self.funcs.is_empty()
            && sc.assigns.is_empty()
            && sc.redirs.is_empty()
            && sc.decl_assigns.is_empty()
            && !self.opts.xtrace
        {
            if let Some([WordPart::Lit(fname)]) = sc.words.first().map(|w| w.parts.as_slice()) {
                if !fname.as_bytes().iter().any(|&b| matches!(b, b'{' | b'*' | b'?' | b'[' | b'~')) {
                    if let Some(entry) = self.funcs.get(fname).cloned() {
                        let mut pos = POS_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
                        if sc.words.len() == 2 && !self.has_nref {
                            let mut fast_pushed = false;
                            let (pe_opt, quoted) = match sc.words[1].parts.as_slice() {
                                [WordPart::Param(pe)] => (Some(pe), false),
                                [WordPart::DQ(inner)] => match inner.as_slice() {
                                    [WordPart::Param(pe)] => (Some(pe), true),
                                    _ => (None, true),
                                },
                                _ => (None, false),
                            };
                            if let Some(pe) = pe_opt {
                                if matches!(pe.sub, Subscript::None)
                                    && matches!(pe.op, ParamOp::Plain)
                                    && !may_be_special_read(&pe.name)
                                    && (quoted || self.ifs_str() == " \t\n")
                                {
                                    if let Some(Var { val: Value::Int(n), unset: false, .. }) = self.lookup(&pe.name) {
                                        let mut nb = [0u8; 24];
                                        let len = fmt_i64_bytes(*n, &mut nb);
                                        let ns = std::str::from_utf8(&nb[..len]).unwrap();
                                        if let Some(first) = pos.first_mut() {
                                            first.clear();
                                            first.push_str(ns);
                                            pos.truncate(1);
                                        } else {
                                            pos.push(ns.to_owned());
                                        }
                                        fast_pushed = true;
                                    }
                                }
                            }
                            if !fast_pushed {
                                pos.clear();
                                self.expand_words_into(&sc.words[1..], io, &mut pos)?;
                            }
                        } else if sc.words.len() > 1 {
                            pos.clear();
                            self.expand_words_into(&sc.words[1..], io, &mut pos)?;
                        } else {
                            pos.clear();
                        }
                        self.last_arg.clear();
                        self.last_arg.push_str(pos.last().map_or(fname.as_str(), String::as_str));
                        return self.call_function_owned(fname, entry, pos, io);
                    }
                }
            }
        }
        if let [WordPart::Lit(name)] = sc.words[0].parts.as_slice() {
            if matches!(name.as_str(), "head" | "cat" | "tee")
                && sc.assigns.is_empty()
                && !self.funcs.contains_key(name)
                && !redirs_may_mutate(&sc.redirs)
                && sc.words[1..].iter().any(|w| matches!(w.parts.as_slice(),
                    [WordPart::ProcSub(_, input)] if *input == (name != "tee")))
                && sc.words.len() <= 64
                // Dynamic substitutions can change PATH, define a function or
                // change directory. Expand those once on the normal path.
                && sc.words[1..].iter().all(|w| matches!(w.parts.as_slice(), [WordPart::ProcSub(..)])
                    || crate::expand::word_is_pure_for_cmdsub(w))
                && sc.redirs.iter().all(|r| r.fd_var.is_none() && r.fd.unwrap_or(0) <= 2
                    && crate::expand::word_is_pure_for_cmdsub(&r.target)
                    && r.heredoc.is_none())
                && (cfg!(windows) || (io.fds[3..].iter().filter(|fd| fd.is_some()).count()
                    + io.extra.as_deref().map_or(0, |fds| fds.len()) + sc.words.len() <= 64))
                && matches!(self.resolve_command(name), Resolved::Path(ref p)
                    if p.parent().and_then(|d| d.file_name()).is_some_and(|d| d.eq_ignore_ascii_case("bin"))
                    && crate::discovery::tool(p))
            {
                return self.run_stream_tool(name, sc, io);
            }
        }
        let mut argv = self.expand_words(&sc.words, io)?;
        if argv.is_empty() {
            return self.run_assign_only(sc, io);
        }
        if self.opts.xtrace {
            let mut t = String::new();
            for a in &argv {
                if !t.is_empty() { t.push(' '); }
                t.push_str(&quote_for_trace(a));
            }
            self.trace(io, &t);
        }
        let name: &str = &argv[0];
        // reuse the buffer instead of a new String per command
        self.last_arg.clear();
        self.last_arg.push_str(argv.last().map_or("", |s| s.as_str()));
        // temporary assignments (evaluated left-to-right so `K=1 M=$K cmd` sees `K=1`)
        let temps = self.eval_prefix_assigns(&sc.assigns, io)?;
        let func_entry = if self.funcs.is_empty() { None } else { self.funcs.get(name).cloned() };
        let unix_bin_bi: Option<String> = if func_entry.is_none() && path::IS_WIN {
            win_unix_bin_cmd(&path::decode_path(name))
                .filter(|c| {
                    matches!(*c, "echo" | "printf" | "true" | "false" | "pwd" | "test" | "[" | "kill")
                        && self.is_builtin_enabled(c)
                        && find_exe_variant(&path::resolve(&self.cwd, name), self).is_none()
                })
                .map(str::to_string)
        } else {
            None
        };
        let is_bi = func_entry.is_none() && (self.is_builtin_enabled(name) || unix_bin_bi.is_some());
        // Zero-syscall fast path for `read ... <<< ...` / `read ... << ...` on fd 0
        // (avoids creating an OS pipe + kernel ReadFile/WriteFile round-trip on every loop iteration).
        if is_bi
            && name == "read"
            && sc.redirs.len() == 1
            && matches!(sc.redirs[0].op, RedirOp::HereString | RedirOp::HereDoc)
            && sc.redirs[0].fd.unwrap_or(0) == 0
            && sc.redirs[0].fd_var.is_none()
            && !argv[1..].iter().any(|a| a.starts_with('-') && a.len() > 1 && (a.contains('u') || a.contains('t')))
        {
            let r = &sc.redirs[0];
            let text = if r.op == RedirOp::HereDoc {
                let w = r.heredoc.as_ref().and_then(|s| s.get().cloned()).unwrap_or(Word { parts: vec![] });
                self.expand_heredoc(&w, io)?
            } else {
                let mut s = self.expand_nosplit(&r.target, io)?;
                if let Some(z) = s.find('\0') {
                    s.truncate(z);
                }
                s.push('\n');
                s
            };
            let bytes = decode_raw_bytes(&text);
            let res = self.with_temps(temps, |s| builtins::read_from_slice(s, &argv[1..], &bytes, io));
            self.after_builtin(io)?;
            return res;
        }
        let exec_idx = self.exec_invocation_index(&argv, unix_bin_bi.as_deref());
        let is_posix_special = self.opts.posix
            && is_bi
            && builtins::is_special_builtin(unix_bin_bi.as_deref().unwrap_or(name));
        if func_entry.is_none() && !is_bi && !sc.redirs.is_empty() && redirs_may_mutate(&sc.redirs) {
            let mut io2 = match self.subshell_clone().apply_redirs(&sc.redirs, io) {
                Ok(x) => x,
                Err(e) => return self.redir_errmsg(io, e),
            };
            return self.run_path_command(&argv, &temps, &mut io2);
        }
        let redir_mark = match self.apply_temp_redirs(&sc.redirs, io) {
            Ok(m) => m,
            Err(e) => {
                let st = self.redir_errmsg(io, e)?;
                return if is_posix_special { Err(Flow::Exit(st)) } else { Ok(st) };
            }
        };
        if let Some(entry) = func_entry {
            let r = self.with_temps(temps, |s| s.call_function(name, entry, &argv, io));
            self.restore_temp_redirs(redir_mark, io);
            return r;
        }
        if is_bi {
            if let Some(bi_name) = unix_bin_bi {
                argv[0] = bi_name;
            }
            let name = argv[0].as_str();
            if !builtins::keeps_read_window(name) {
                builtins::note_other_reader();
            }
            if let Some(eidx) = exec_idx {
                if eidx == 0 && self.opts.posix {
                    for (k, v) in &temps {
                        if let Err(e) = self.set_var(k, v.clone()) {
                            self.errmsg(io, &e);
                            self.restore_temp_redirs(redir_mark, io);
                            return Err(Flow::Exit(1));
                        }
                    }
                }
                let r = self.exec_builtin(&argv[eidx..], temps, io, Some(redir_mark));
                self.restore_temp_redirs(redir_mark, io);
                return r;
            }
            let r = if self.opts.posix && builtins::is_special_builtin(name) {
                let mut err_res = None;
                for (k, v) in temps {
                    if let Err(e) = self.set_var(&k, v) {
                        self.errmsg(io, &e);
                        err_res = Some(Err(Flow::Exit(1)));
                        break;
                    }
                }
                match err_res {
                    Some(e) => e,
                    None => builtins::run(self, &argv, io),
                }
            } else {
                self.with_temps(temps, |s| builtins::run(s, &argv, io))
            };
            self.restore_temp_redirs(redir_mark, io);
            self.after_builtin(io)?;
            return r;
        }
        let r = self.run_path_command(&argv, &temps, io);
        self.restore_temp_redirs(redir_mark, io);
        r
    }

    // Only one-pass readers/writers in a matching image support this
    // contract. User functions and arbitrary PATH hits keep seekable files.
    #[cold]
    fn run_stream_tool(&mut self, name: &str, sc: &SimpleCmd, io: &mut Io) -> R<i32> {
        let scope = crate::proc::interactive_foreground().then(|| {
            crate::jobs::ForegroundPipe(Arc::new(std::sync::atomic::AtomicBool::new(true)))
        });
        let mark = self.rare.as_deref().map_or(0, |r| r.pipe_outsubs.len());
        let result = self.run_stream_tool_inner(name, sc, io, scope.as_ref());
        self.reap_pipe_outsubs_since(mark);
        result
    }

    fn run_stream_tool_inner(&mut self, name: &str, sc: &SimpleCmd, io: &mut Io,
                               scope: Option<&crate::jobs::ForegroundPipe>) -> R<i32> {
        let mut argv = vec![name.to_string()];
        let mut endpoints = Vec::new();
        let mut next_fd = if cfg!(windows) { 1024 } else { 512 };
        for word in &sc.words[1..] {
            if let [WordPart::ProcSub(prog, input)] = word.parts.as_slice() {
                if *input == (name != "tee") {
                    let (end, pid) = match self.start_pipe_procsub(prog, *input, io, scope.map(|s| Arc::clone(&s.0))) {
                        Ok(pair) => pair,
                        Err(e) => return self.redir_errmsg(io, e),
                    };
                    if !input {
                        self.rare.get_or_insert_with(Default::default).pipe_outsubs.push(pid);
                    }
                    // Use a private descriptor range for the child only. On
                    // Unix /dev/fd is backed by inherited descriptors.
                    while cfg!(unix) && io.get_fd(next_fd).is_some() { next_fd += 1; }
                    argv.push(format!("/dev/fd/{next_fd}"));
                    endpoints.push((next_fd, end));
                    next_fd += 1;
                    continue;
                }
            }
            self.expand_words_into(std::slice::from_ref(word), io, &mut argv)?;
        }

        self.last_arg.clone_from(argv.last().unwrap());
        let mark = self.temp_saved_mark();
        if let Err(e) = self.apply_temp_redirs(&sc.redirs, io) {
            self.restore_temp_redirs(mark, io);
            return self.redir_errmsg(io, e);
        }
        if self.opts.xtrace {
            self.trace(io, &argv.iter().map(|s| quote_for_trace(s)).collect::<Vec<_>>().join(" "));
        }
        #[cfg(unix)]
        let mut stream_io = io.clone();
        #[cfg(not(unix))]
        let mut stream_io = {
            let mut child = Io::default();
            child.fds[..3].clone_from_slice(&io.fds[..3]);
            child
        };
        for (fd, endpoint) in endpoints { stream_io.set_fd(fd, Some(endpoint)); }
        let result = self.run_path_command(&argv, &[], &mut stream_io);
        drop(stream_io);
        self.restore_temp_redirs(mark, io);
        result
    }

    fn run_path_command(&mut self, argv: &[String], temps: &[(String, String)], io: &mut Io) -> R<i32> {
        builtins::note_other_reader();
        self.run_external(argv, temps, io)
    }

    /// If `argv` invokes the `exec` builtin directly or through `command [-p]* [--] ...`,
    /// returns the index of `"exec"` in `argv`. Returns `None` if shadowed by a function,
    /// disabled, or called via `command -v`/`-V` or invalid options.
    fn exec_invocation_index(&self, argv: &[String], unix_bin_bi: Option<&str>) -> Option<usize> {
        if argv.is_empty() {
            return None;
        }
        let name0 = unix_bin_bi.unwrap_or(argv[0].as_str());
        if name0 == "exec" {
            return if !self.funcs.contains_key("exec") && self.is_builtin_enabled("exec") {
                Some(0)
            } else {
                None
            };
        }
        if name0 != "command" || self.funcs.contains_key("command") || !self.is_builtin_enabled("command") {
            return None;
        }
        let mut i = 0usize;
        while i < argv.len() && argv[i] == "command" && self.is_builtin_enabled("command") {
            i += 1;
            while i < argv.len() && argv[i].starts_with('-') && argv[i].len() > 1 {
                let a = argv[i].as_str();
                if a == "--" {
                    i += 1;
                    break;
                }
                if !a[1..].bytes().all(|b| b == b'p') {
                    return None;
                }
                i += 1;
            }
        }
        if i < argv.len() && argv[i] == "exec" && self.is_builtin_enabled("exec") {
            Some(i)
        } else {
            None
        }
    }

    fn eval_prefix_assigns(&mut self, assigns: &[Assign], io: &Io) -> R<Vec<(String, String)>> {
        if assigns.is_empty() {
            return Ok(vec![]);
        }
        if assigns.len() == 1 {
            let a = &assigns[0];
            let v = match &a.value {
                AssignValue::Scalar(w) => self.expand_nosplit(w, io)?,
                AssignValue::Array(ws) => self.expand_words(ws, io)?.join(" "),
            };
            return Ok(vec![(a.name.clone(), v)]);
        }
        let frame = FRAME_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
        self.locals.push(Some(frame));
        let mut temps = Vec::with_capacity(assigns.len());
        let res: R<()> = (|| {
            for a in assigns {
                let v = match &a.value {
                    AssignValue::Scalar(w) => self.expand_nosplit(w, io)?,
                    AssignValue::Array(ws) => self.expand_words(ws, io)?.join(" "),
                };
                if let Some(Some(f)) = self.locals.last_mut() {
                    let mut var = Var::new(v.clone());
                    var.exported = true;
                    f.insert(a.name.clone(), var);
                }
                temps.push((a.name.clone(), v));
            }
            Ok(())
        })();
        self.release_frame();
        res?;
        Ok(temps)
    }

    pub fn exec_builtin(&mut self, argv: &[String], temps: Vec<(String, String)>, io: &mut Io, persist_mark: Option<usize>) -> R<i32> {
        let mut clear_env = false;
        let mut login_dash = false;
        let mut arg0_override: Option<String> = None;
        let mut idx = 1usize;
        while idx < argv.len() {
            let a = argv[idx].as_str();
            if a == "--" {
                idx += 1;
                break;
            }
            if !a.starts_with('-') || a.len() == 1 {
                break;
            }
            let bs = a.as_bytes();
            let mut k = 1;
            while k < bs.len() {
                match bs[k] {
                    b'c' => clear_env = true,
                    b'l' => login_dash = true,
                    b'a' => {
                        let name = if k + 1 < bs.len() {
                            a[k + 1..].to_string()
                        } else {
                            idx += 1;
                            match argv.get(idx) {
                                Some(s) => s.clone(),
                                None => {
                                    self.errmsg(io, "exec: -a: option requires an argument");
                                    return Ok(2);
                                }
                            }
                        };
                        arg0_override = Some(name);
                        break;
                    }
                    c => {
                        self.errf(io, format_args!("exec: -{}: invalid option", c as char));
                        return Ok(2);
                    }
                }
                k += 1;
            }
            idx += 1;
        }
        let rest = &argv[idx..];
        if rest.is_empty() {
            // Bare `exec` / `command exec`: commit the redirections already applied to `io` by
            // discarding the rollback entries from `persist_mark`, immediately dropping replaced
            // `Arc<File>` handles (so pipes/files close before the next command such as `wait`).
            if let Some(mark) = persist_mark {
                flush_out();
                if let Some(r) = self.rare.as_deref_mut() {
                    r.temp_saved.truncate(mark);
                }
                self.bare_exec_persisted = true;
            }
            return Ok(0);
        }
        if !clear_env && arg0_override.is_none() && !login_dash
            && self.is_builtin_enabled(&rest[0]) && matches!(self.resolve_command(&rest[0]), Resolved::NotFound)
        {
            let st = self.with_temps(temps, |s| builtins::run(s, rest, io))?;
            return Err(Flow::Exit(st));
        }
        let eff_arg0 = match (arg0_override, login_dash) {
            (Some(a0), true) => Some(format!("-{}", a0)),
            (Some(a0), false) => Some(a0),
            (None, true) => Some(format!("-{}", rest[0])),
            (None, false) => None,
        };
        // Only a launch failure returns. A child can itself exit with 126/127.
        let failure = self.run_external_opts(rest, &temps, io, clear_env, eff_arg0.as_deref(), true)?;
        if self.subshell == 0 && (self.opts.interactive || self.opts.shopt_enabled("execfail")) {
            Ok(failure)
        } else {
            Err(Flow::Exit(failure))
        }
    }

    fn with_temps(&mut self, temps: Vec<(String, String)>, f: impl FnOnce(&mut Shell) -> R<i32>) -> R<i32> {
        if temps.is_empty() {
            return f(self);
        }
        let mut frame = FRAME_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
        for (k, v) in temps {
            let mut var = Var::new(v);
            var.exported = true;
            frame.insert(k, var);
        }
        self.locals.push(Some(frame));
        let prev_tf = std::mem::replace(&mut self.temp_frame, true);
        let r = f(self);
        self.temp_frame = prev_tf;
        self.release_frame();
        r
    }

    fn release_frame(&mut self) {
        if let Some(Some(mut f)) = self.locals.pop() {
            if f.capacity() <= 64 {
                f.clear();
                FRAME_POOL.with(|p| {
                    let mut p = p.borrow_mut();
                    if p.len() < 16 { p.push(f); }
                });
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn finish_func_traps(&mut self, entry_functrace: bool, r: &mut R<i32>, io: &mut Io) {
        if !self.in_trap
            && !matches!(r, Err(Flow::Exit(_) | Flow::CmdAbort(_) | Flow::ArithAbort(_) | Flow::IntArith(_)))
            && self.traps.contains_key("RETURN")
        {
            // In Bash, `$?` inside a RETURN trap is the status of the last command executed
            // before `return`, NOT the numeric argument passed to `return N`.
            if let Ok(s) = &*r {
                self.status = *s;
            }
            if let Err(e) = self.run_trap("RETURN", io) { *r = Err(e); }
        }
        if !entry_functrace && !self.opts.functrace {
            self.traps.remove("RETURN");
        }
    }

    #[cold]
    #[inline(never)]
    fn run_func_with_traps(&mut self, body: &Command, io: &mut Io) -> R<i32> {
        let entry_functrace = self.opts.functrace;
        let entry_errtrace = self.opts.errtrace;
        let (saved_debug, saved_return) = if !entry_functrace {
            (
                self.traps.remove("DEBUG").map(|c| (c, self.trap_debug_gen)),
                self.traps.remove("RETURN"),
            )
        } else {
            (None, None)
        };
        let saved_err = if !entry_errtrace {
            self.traps.remove("ERR").map(|c| (c, self.trap_err_gen))
        } else {
            None
        };
        let mut r = if entry_functrace && !self.in_trap && self.traps.contains_key("DEBUG") {
            match self.run_trap("DEBUG", io) {
                Ok(rc) if self.opts.extdebug() && rc != 0 => Ok(if rc == 2 { rc } else { 0 }),
                Ok(_) => self.run_command(body, io),
                Err(e) => Err(e),
            }
        } else {
            self.run_command(body, io)
        };
        if !self.traps.is_empty() {
            self.finish_func_traps(entry_functrace, &mut r, io);
        }
        if let Some((old_dbg, gen)) = saved_debug {
            if self.trap_debug_gen == gen {
                self.traps.insert("DEBUG".into(), old_dbg);
            }
        }
        if let Some((old_err, gen)) = saved_err {
            if self.trap_err_gen == gen {
                self.traps.insert("ERR".into(), old_err);
            }
        }
        if let Some(old_ret) = saved_return {
            if !self.opts.functrace {
                self.traps.insert("RETURN".into(), old_ret);
            }
        }
        r
    }

    pub fn call_function(&mut self, name: &str, entry: Arc<FuncEntry>, argv: &[String], io: &mut Io) -> R<i32> {
        let mut pos = POS_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
        let src = &argv[1..];
        let reuse = pos.len().min(src.len());
        for i in 0..reuse {
            pos[i].clear();
            pos[i].push_str(&src[i]);
        }
        if src.len() > reuse {
            pos.extend_from_slice(&src[reuse..]);
        } else {
            pos.truncate(src.len());
        }
        self.call_function_owned(name, entry, pos, io)
    }

    pub fn call_function_owned(&mut self, name: &str, entry: Arc<FuncEntry>, pos: Vec<String>, io: &mut Io) -> R<i32> {
        let user_limit = if self.has_funcnest {
            self.lookup("FUNCNEST").and_then(|v| match &v.val {
                Value::Int(n) if !v.unset => Some(*n as usize).filter(|_| *n > 0),
                Value::Str(s) if !v.unset => s.trim().parse::<usize>().ok().filter(|&n| n > 0),
                _ => v.scalar().and_then(|s| s.trim().parse::<usize>().ok()).filter(|&n| n > 0),
            })
        } else {
            None
        };
        // Hard cap protects both the main stack (8 MiB on Windows GNU) and 2 MiB pipeline/test worker stacks.
        const HARD_MAX_NEST: usize = 200;
        let limit = user_limit.map(|n| n.min(HARD_MAX_NEST)).unwrap_or(HARD_MAX_NEST);
        if self.func_depth >= limit {
            self.errf(io, format_args!("{}: maximum function nesting level exceeded ({})", name, limit));
            return Err(Flow::Exit(1));
        }
        let saved = std::mem::replace(&mut self.pos, pos);
        let saved_pos_replaced = std::mem::replace(&mut self.pos_replaced, false);
        let saved_optind_local = std::mem::replace(&mut self.optind_local, false);
        let saved_getopts_sub = self.getopts_sub;
        // Lazy local frame: `None` skips TLS `FRAME_POOL` access and empty-HashMap lookups for functions with no locals.
        self.locals.push(None);
        self.func_depth += 1;
        self.call_frames.push(CallFrame::Func { entry: Arc::clone(&entry), call_line: self.line });
        let saved_loop = std::mem::replace(&mut self.loop_depth, 0);
        let outer_opts = self.local_opts.take();
        let r = if self.traps.is_empty() {
            let entry_ft = self.opts.functrace;
            // Fast path for single-statement `{ cmd; }` function bodies when no traps/errexit/xtrace.
            let mut r = if !self.opts.errexit && !self.opts.xtrace {
                if let Command::Compound(Compound::Brace(prog), redirs) = &*entry.body {
                    if redirs.is_empty()
                        && prog.items.len() == 1
                        && !prog.items[0].background
                        && prog.items[0].cmd.rest.is_empty()
                        && !prog.items[0].cmd.first.negate
                        && prog.items[0].cmd.first.time.is_none()
                        && prog.items[0].cmd.first.cmds.len() == 1
                    {
                        self.run_stage(&prog.items[0].cmd.first.cmds[0], io).map(|(st, _)| {
                            self.set_pipestatus(&[st]);
                            self.status = st;
                            st
                        })
                    } else {
                        self.run_command(&entry.body, io)
                    }
                } else {
                    self.run_command(&entry.body, io)
                }
            } else {
                self.run_command(&entry.body, io)
            };
            if !self.traps.is_empty() {
                self.finish_func_traps(entry_ft, &mut r, io);
            }
            r
        } else {
            self.run_func_with_traps(&entry.body, io)
        };
        if let Some(flags) = std::mem::replace(&mut self.local_opts, outer_opts) {
            if flags.posix != self.opts.posix { self.opts.inherit_errexit = flags.posix; }
            self.opts.set = flags;
        }
        self.loop_depth = saved_loop;
        self.func_depth -= 1;
        self.call_frames.pop();
        if std::mem::replace(&mut self.optind_local, saved_optind_local) {
            self.getopts_sub = saved_getopts_sub;
        }
        self.release_frame();
        self.pos_replaced = saved_pos_replaced;
        let mut finished_pos = std::mem::replace(&mut self.pos, saved);
        if finished_pos.capacity() <= 32 {
            finished_pos.truncate(4);
            finished_pos.retain(|s| s.capacity() <= 64);
            for s in &mut finished_pos {
                s.clear();
            }
            POS_POOL.with(|p| {
                let mut p = p.borrow_mut();
                if p.len() < 16 {
                    p.push(finished_pos);
                }
            });
        }
        match r {
            Ok(s) => Ok(s),
            Err(Flow::Return(s)) => {
                self.status = s;
                Ok(s)
            }
            Err(Flow::Break(_)) | Err(Flow::Continue(_)) => Ok(0),
            Err(Flow::BreakErr(_)) => Ok(1),
            Err(e) => Err(e),
        }
    }

}
