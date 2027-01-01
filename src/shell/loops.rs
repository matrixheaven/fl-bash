use super::*;

impl Shell {
    pub(super) fn run_compound(&mut self, c: &Compound, io: &mut Io) -> R<i32> {
        match c {
            Compound::Brace(p) => self.run_program(p, io),
            Compound::Subshell(p, line) => {
                self.line = *line;
                let mut sub = self.subshell_clone();
                sub.paren_sub = true;
                sub.line = *line;
                let mut sub_io = io.clone();
                let _um = crate::umask::scope(sub.umask);
                let r = sub.run_program(p, &mut sub_io);
                let st = match r {
                    Ok(s) => s,
                    Err(Flow::Exit(s)) | Err(Flow::Return(s)) | Err(Flow::CmdAbort(s)) | Err(Flow::ArithAbort(s)) | Err(Flow::IntArith(s)) => s,
                    Err(_) => 0,
                };
                sub.status = st;
                let st = sub.run_exit_trap(&mut sub_io).unwrap_or(st);
                flush_out();
                sub.finish_procsub_jobs(&mut sub_io);
                Ok(st)
            }
            Compound::If(arms, els) => {
                for (cond, body) in arms {
                    let st = self.in_cond(|s| s.run_program(cond, io))?;
                    if st == 0 {
                        return self.run_program(body, io);
                    }
                }
                match els {
                    Some(b) => self.run_program(b, io),
                    None => Ok(0),
                }
            }
            Compound::While(cond, body, until) => {
                if !*until
                    && self.traps.is_empty()
                    && !self.opts.xtrace
                    && !self.opts.errexit
                    && !self.has_nref
                {
                    if let Some(res) = self.try_eval_while_read(cond, body, io) {
                        return res;
                    }
                }
                let mut st = 0;
                self.loop_depth += 1;
                let r = (|| -> R<i32> {
                    loop {
                        let c = self.in_cond(|s| s.run_program(cond, io))?;
                        if (c == 0) == *until {
                            break;
                        }
                        match self.run_program(body, io) {
                            Ok(s) => st = s,
                            Err(Flow::Break(n)) => {
                                if n > 1 {
                                    return Err(Flow::Break(n - 1));
                                }
                                st = 0;
                                break;
                            }
                            Err(Flow::BreakErr(n)) => {
                                if n > 1 {
                                    return Err(Flow::BreakErr(n - 1));
                                }
                                st = 1;
                                break;
                            }
                            Err(Flow::Continue(n)) => {
                                if n > 1 {
                                    return Err(Flow::Continue(n - 1));
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(st)
                })();
                self.loop_depth -= 1;
                let st = r?;
                Ok(st)
            }
            Compound::For(var, items, body) => self.run_for(var, items, body, io),
            Compound::Select(var, items, body) => self.run_select(var, items, body, io),
            Compound::Coproc(name, cmd) => self.run_coproc(name, cmd, io),
            Compound::ArithFor(init, cond, step, body, line) => self.run_arith_for(init, cond, step, body, *line, io),
            Compound::Case(word, arms) => self.run_case(word, arms, io),
            Compound::Cond(e, line) => {
                self.line = *line;
                if !self.traps.is_empty() {
                    match self.maybe_debug_cmd(|| "[[ ... ]]".to_string(), io)? {
                        Some(Ok(true)) => return Ok(0),
                        Some(Err(e)) => return Err(e),
                        _ => {}
                    }
                }
                if self.opts.xtrace {
                    self.trace(io, "[[ ... ]]");
                }
                let r = self.eval_cond(e, io)?;
                Ok(match r {
                    Some(true) => 0,
                    Some(false) => 1,
                    None => 2,
                })
            }
            Compound::Arith(w, line) => Ok({
                self.line = *line;
                if !self.traps.is_empty() {
                    match self.maybe_debug_cmd(|| "(( ... ))".to_string(), io)? {
                        Some(Ok(true)) => return Ok(0),
                        Some(Err(e)) => return Err(e),
                        _ => {}
                    }
                }
                match self.arith_cmd(w, io)? {
                    Some(v) if v != 0 => 0,
                    _ => 1,
                }
            }),
        }
    }

    /// Outlined fast loop for `while [IFS=...] read -r vars...; do ((...)); done`
    /// draining complete `\n`-terminated lines directly from `READ_WIN` chunks with
    /// zero per-line AST dispatch, zero TLS/atomic overhead, and register-file arithmetic.
    #[inline(never)]
    fn try_eval_while_read(&mut self, cond: &Program, body: &Program, io: &mut Io) -> Option<R<i32>> {
        if cond.items.len() != 1 || cond.items[0].background || !cond.items[0].cmd.rest.is_empty() {
            return None;
        }
        let cpl = &cond.items[0].cmd.first;
        if cpl.negate || cpl.time.is_some() || cpl.cmds.len() != 1 {
            return None;
        }
        let Command::Simple(sc) = &*cpl.cmds[0] else {
            return None;
        };
        if !sc.decl_assigns.is_empty()
            || !sc.redirs.is_empty()
            || sc.words.len() < 2
            || sc.words.len() > 16
            || sc.assigns.len() > 1
            || (!self.funcs.is_empty() && self.funcs.contains_key("read"))
        {
            return None;
        }
        match sc.words[0].parts.as_slice() {
            [WordPart::Lit(t)] if t == "read" => {}
            _ => return None,
        }
        if body.items.len() != 1 || body.items[0].background || !body.items[0].cmd.rest.is_empty() {
            return None;
        }
        let bpl = &body.items[0].cmd.first;
        if bpl.negate || bpl.time.is_some() || bpl.cmds.len() != 1 {
            return None;
        }
        let Command::Compound(Compound::Arith(bw, bline), bredirs) = &*bpl.cmds[0] else {
            return None;
        };
        if !bredirs.is_empty() {
            return None;
        }
        let [WordPart::Lit(b_src)] = bw.parts.as_slice() else {
            return None;
        };
        if b_src.contains("__fl_once") {
            return None;
        }
        let ifs_override: Option<&str> = if sc.assigns.is_empty() {
            None
        } else {
            let a = &sc.assigns[0];
            if a.name != "IFS"
                || a.index.is_some()
                || a.append
                || self.lookup("IFS").is_some_and(|v| v.readonly)
            {
                return None;
            }
            match &a.value {
                AssignValue::Scalar(w) => match w.parts.as_slice() {
                    [] => Some(""),
                    [WordPart::Lit(s)] | [WordPart::SQ(s)] => Some(s.as_str()),
                    _ => return None,
                },
                _ => return None,
            }
        };
        let mut raw = false;
        let mut opts_done = false;
        let mut rvars = [""; 8];
        let mut nvars = 0usize;
        for w in &sc.words[1..] {
            let s = match w.parts.as_slice() {
                [] => "",
                [WordPart::Lit(s)] | [WordPart::SQ(s)] => s.as_str(),
                _ => return None,
            };
            if !opts_done && nvars == 0 && s.starts_with('-') && s.len() > 1 {
                if s == "--" {
                    opts_done = true;
                    continue;
                }
                if s == "-r" {
                    raw = true;
                    continue;
                }
                return None;
            }
            if nvars >= rvars.len() || !is_plain_reg_ident(s) || rvars[..nvars].contains(&s) {
                return None;
            }
            rvars[nvars] = s;
            nvars += 1;
        }
        if !raw {
            return None;
        }
        let is_reply = nvars == 0;
        if is_reply {
            rvars[0] = "REPLY";
            nvars = 1;
        }
        for &vn in &rvars[..nvars] {
            if let Some(v) = self.lookup_raw(vn) {
                if v.readonly || v.integer || v.nref || v.case != 0 || !matches!(v.val, Value::Str(_) | Value::Int(_)) {
                    return None;
                }
            }
        }
        #[derive(Clone, Copy)]
        enum SplitMode {
            Reply,
            Empty,
            SingleNonWs(u8),
            WsOnly(bool, bool, bool),
        }
        let eff_ifs = ifs_override.unwrap_or_else(|| self.ifs_str());
        let mode = if is_reply {
            SplitMode::Reply
        } else if eff_ifs.is_empty() {
            SplitMode::Empty
        } else if eff_ifs.len() == 1 {
            let b = eff_ifs.as_bytes()[0];
            if matches!(b, b' ' | b'\t' | b'\n') {
                SplitMode::WsOnly(b == b' ', b == b'\t', b == b'\n')
            } else if b < 0x80 {
                SplitMode::SingleNonWs(b)
            } else {
                return None;
            }
        } else if eff_ifs.bytes().all(|b| b == b' ' || b == b'\t' || b == b'\n') {
            SplitMode::WsOnly(eff_ifs.contains(' '), eff_ifs.contains('\t'), eff_ifs.contains('\n'))
        } else {
            return None;
        };
        let b_comp = match crate::arith::compile(b_src) {
            Ok(Some(c)) => c,
            _ => return None,
        };
        let once_c = match crate::arith::compile("__fl_once") {
            Ok(Some(c)) => c,
            _ => return None,
        };
        let once_s = match crate::arith::compile("__fl_once=0") {
            Ok(Some(c)) => c,
            _ => return None,
        };
        let rl = crate::arith::try_compile_reg_loop(&once_c, Some(&once_s), Some(&b_comp))?;
        let mut rvar_to_reg: [Option<usize>; 8] = [None; 8];
        let mut reg_is_rvar = [false; 8];
        for (k, &vn) in rvars[..nvars].iter().enumerate() {
            if let Some(ri) = rl.vars.iter().position(|v| v == vn) {
                rvar_to_reg[k] = Some(ri);
                reg_is_rvar[ri] = true;
            }
        }
        let mut last_fields: Vec<String> = vec![String::new(); nvars];
        let mut regs = [0i64; 8];
        let mut st = 0i32;
        let bline = *bline;
        self.loop_depth += 1;
        let res: R<i32> = (|| {
            loop {
                let mut reload_ok = !self.opts.allexport
                    && !self.has_nref
                    && self.traps.is_empty()
                    && !self.opts.xtrace
                    && !self.opts.errexit;
                if reload_ok {
                    for (ri, vname) in rl.vars.iter().enumerate().skip(1) {
                        if reg_is_rvar[ri] {
                            continue;
                        }
                        let is_w = (rl.iter_written & (1u8 << ri)) != 0;
                        match self.lookup_raw(vname) {
                            Some(v) if !v.unset => {
                                if (is_w && v.readonly) || v.nref || v.case != 0 {
                                    reload_ok = false;
                                    break;
                                }
                                match &v.val {
                                    Value::Int(n) => regs[ri] = *n,
                                    Value::Str(s) => match crate::arith::plain_int(s) {
                                        Some(n) => regs[ri] = n,
                                        None => {
                                            reload_ok = false;
                                            break;
                                        }
                                    },
                                    _ => {
                                        reload_ok = false;
                                        break;
                                    }
                                }
                            }
                            Some(v) => {
                                if self.opts.nounset || (is_w && v.readonly) || v.nref || v.case != 0 {
                                    reload_ok = false;
                                    break;
                                }
                                regs[ri] = 0;
                            }
                            None => {
                                if self.opts.nounset {
                                    reload_ok = false;
                                    break;
                                }
                                regs[ri] = 0;
                            }
                        }
                    }
                }
                if reload_ok {
                    let mut drained_any = false;
                    let mut cancelled_sig: Option<i32> = None;
                    let mut iter_count = 0usize;
                    let _ = builtins::drain_read_win_chunk(io, 0, self.opts.strip_data_cr(), |line| {
                        let mut fields_slice = [""; 8];
                        if (iter_count & 4095) == 0 {
                            if let Some(sig) = crate::jobs::cancelled() {
                                cancelled_sig = Some(sig);
                                return false;
                            }
                        }
                        let line_s = if line.is_ascii() {
                            std::str::from_utf8(line).unwrap()
                        } else if memchr::memchr(0xF4, line).is_none() {
                            match std::str::from_utf8(line) {
                                Ok(s) => s,
                                Err(_) => return false,
                            }
                        } else {
                            return false;
                        };
                        let bytes = line_s.as_bytes();
                        match mode {
                            SplitMode::Reply => {
                                fields_slice[0] = line_s;
                            }
                            SplitMode::Empty => {
                                fields_slice[0] = line_s;
                                for slot in &mut fields_slice[1..nvars] {
                                    *slot = "";
                                }
                            }
                            SplitMode::SingleNonWs(sep) => {
                                let mut pos = 0usize;
                                for idx in 0..nvars {
                                    fields_slice[idx] = if pos >= bytes.len() {
                                        ""
                                    } else if idx + 1 == nvars {
                                        match memchr::memchr(sep, &bytes[pos..]) {
                                            None => &line_s[pos..],
                                            Some(rel) => {
                                                let j = pos + rel;
                                                if j + 1 == bytes.len() {
                                                    &line_s[pos..j]
                                                } else {
                                                    &line_s[pos..]
                                                }
                                            }
                                        }
                                    } else {
                                        match memchr::memchr(sep, &bytes[pos..]) {
                                            Some(rel) => {
                                                let f = &line_s[pos..pos + rel];
                                                pos += rel + 1;
                                                f
                                            }
                                            None => {
                                                let f = &line_s[pos..];
                                                pos = bytes.len();
                                                f
                                            }
                                        }
                                    };
                                }
                            }
                            SplitMode::WsOnly(sp, tb, nl) => {
                                let is_ws = |b: u8| (b == b' ' && sp) || (b == b'\t' && tb) || (b == b'\n' && nl);
                                let mut pos = 0usize;
                                while pos < bytes.len() && is_ws(bytes[pos]) {
                                    pos += 1;
                                }
                                for idx in 0..nvars {
                                    fields_slice[idx] = if pos >= bytes.len() {
                                        ""
                                    } else if idx + 1 == nvars {
                                        let mut end = bytes.len();
                                        while end > pos && is_ws(bytes[end - 1]) {
                                            end -= 1;
                                        }
                                        &line_s[pos..end]
                                    } else {
                                        let fst = pos;
                                        while pos < bytes.len() && !is_ws(bytes[pos]) {
                                            pos += 1;
                                        }
                                        let f = &line_s[fst..pos];
                                        while pos < bytes.len() && is_ws(bytes[pos]) {
                                            pos += 1;
                                        }
                                        f
                                    };
                                }
                            }
                        }
                        let saved_regs = regs;
                        for k in 0..nvars {
                            if let Some(vr) = rvar_to_reg[k] {
                                match crate::arith::plain_int(fields_slice[k]) {
                                    Some(nv) => regs[vr] = nv,
                                    None => {
                                        regs = saved_regs;
                                        return false;
                                    }
                                }
                            }
                        }
                        regs[0] = 1;
                        match crate::arith::run_reg_loop(&rl, &mut regs) {
                            Ok((iter_st, _)) => {
                                st = iter_st;
                                drained_any = true;
                                iter_count += 1;
                                for k in 0..nvars {
                                    last_fields[k].clear();
                                    last_fields[k].push_str(fields_slice[k]);
                                }
                                true
                            }
                            Err(_) => {
                                regs = saved_regs;
                                false
                            }
                        }
                    });
                    if drained_any {
                        for k in 0..nvars {
                            let _ = self.set_var_str(rvars[k], &last_fields[k]);
                        }
                        for (ri, vname) in rl.vars.iter().enumerate().skip(1) {
                            if (rl.iter_written & (1u8 << ri)) != 0 {
                                let _ = self.set_var_int(vname, regs[ri]);
                            }
                        }
                        self.line = bline;
                        self.status = st;
                        self.set_pipestatus(&[st]);
                    }
                    if let Some(sig) = cancelled_sig {
                        return Err(Flow::Exit(128 + sig));
                    }
                }
                let c = self.in_cond(|s| s.run_program(cond, io))?;
                if c != 0 {
                    break;
                }
                self.line = bline;
                let r = crate::arith::eval_compiled_cmd(&b_comp, b_src, self);
                let bv = self.arith_eval_result(r, io)?;
                st = match bv {
                    Some(v) if v != 0 => 0,
                    _ => 1,
                };
                self.status = st;
                self.set_pipestatus(&[st]);
            }
            Ok(st)
        })();
        self.loop_depth -= 1;
        Some(res)
    }

    /// Outlined register-VM fast path for `for x in "${a[@]}"; do ((...)); done` (zero-clone)
    /// and `for x in <list>; do ((...)); done`.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn try_run_for_arith_reg(
        &mut self,
        var: &str,
        arr_name: Option<&str>,
        list_opt: Option<&[String]>,
        b_src: &str,
        b_comp: &crate::arith::Compiled,
        b_line: usize,
        io: &Io,
    ) -> Option<R<i32>> {
        if self.opts.allexport
            || self.has_nref
            || !self.traps.is_empty()
            || b_src.contains("__fl_once")
            || var == "__fl_once"
            || !is_plain_reg_ident(var)
        {
            return None;
        }
        if let Some(v) = self.lookup_raw(var) {
            if v.readonly || v.nref || v.integer || v.case != 0 || !matches!(v.val, Value::Str(_) | Value::Int(_)) {
                return None;
            }
        }
        let once_c = match crate::arith::compile("__fl_once") {
            Ok(Some(c)) => c,
            _ => return None,
        };
        let once_s = match crate::arith::compile("__fl_once=0") {
            Ok(Some(c)) => c,
            _ => return None,
        };
        let rl = crate::arith::try_compile_reg_loop(&once_c, Some(&once_s), Some(b_comp))?;
        let var_reg = rl.vars.iter().position(|v| v == var);
        let mut regs = [0i64; 8];
        for (ri, vname) in rl.vars.iter().enumerate().skip(1) {
            if var_reg == Some(ri) {
                continue;
            }
            let is_w = (rl.iter_written & (1u8 << ri)) != 0;
            match self.lookup_raw(vname) {
                Some(v) if !v.unset => {
                    if (is_w && v.readonly) || v.nref || v.case != 0 {
                        return None;
                    }
                    match &v.val {
                        Value::Int(n) => regs[ri] = *n,
                        Value::Str(s) => match crate::arith::plain_int(s) {
                            Some(n) => regs[ri] = n,
                            None => return None,
                        },
                        _ => return None,
                    }
                }
                Some(v) => {
                    if self.opts.nounset || (is_w && v.readonly) || v.nref || v.case != 0 {
                        return None;
                    }
                    regs[ri] = 0;
                }
                None => {
                    if self.opts.nounset {
                        return None;
                    }
                    regs[ri] = 0;
                }
            }
        }
        let mut st = 0i32;
        let mut ran_any = false;
        let mut done = 0usize;
        let mut bailed = false;
        let mut cancelled_sig: Option<i32> = None;
        let mut last_elem: Option<String> = None;
        let mut remaining: Option<Vec<String>> = None;
        if let Some(aname) = arr_name {
            let Some(Var { val: Value::Arr(m), unset: false, .. }) = self.lookup_raw(aname) else {
                return None;
            };
            if self.opts.nounset && m.is_empty() {
                return None;
            }
            let mut last_ref: Option<&str> = None;
            for elem in m.values() {
                if (done & 4095) == 0 {
                    if let Some(sig) = crate::jobs::cancelled() {
                        cancelled_sig = Some(sig);
                        break;
                    }
                }
                let saved_regs = regs;
                if let Some(vr) = var_reg {
                    match crate::arith::plain_int(elem) {
                        Some(nv) => regs[vr] = nv,
                        None => {
                            bailed = true;
                            break;
                        }
                    }
                }
                regs[0] = 1;
                match crate::arith::run_reg_loop(&rl, &mut regs) {
                    Ok((iter_st, _)) => {
                        st = iter_st;
                        ran_any = true;
                        last_ref = Some(elem.as_str());
                        done += 1;
                    }
                    Err(_) => {
                        regs = saved_regs;
                        bailed = true;
                        break;
                    }
                }
            }
            if bailed {
                remaining = Some(m.values().skip(done).cloned().collect());
            }
            if let Some(lr) = last_ref {
                last_elem = Some(lr.to_owned());
            }
        } else if let Some(items) = list_opt {
            let mut last_ref: Option<&str> = None;
            for elem in items {
                if (done & 4095) == 0 {
                    if let Some(sig) = crate::jobs::cancelled() {
                        cancelled_sig = Some(sig);
                        break;
                    }
                }
                let saved_regs = regs;
                if let Some(vr) = var_reg {
                    match crate::arith::plain_int(elem) {
                        Some(nv) => regs[vr] = nv,
                        None => {
                            bailed = true;
                            break;
                        }
                    }
                }
                regs[0] = 1;
                match crate::arith::run_reg_loop(&rl, &mut regs) {
                    Ok((iter_st, _)) => {
                        st = iter_st;
                        ran_any = true;
                        last_ref = Some(elem.as_str());
                        done += 1;
                    }
                    Err(_) => {
                        regs = saved_regs;
                        bailed = true;
                        break;
                    }
                }
            }
            if bailed {
                remaining = Some(items[done..].to_vec());
            }
            if let Some(lr) = last_ref {
                last_elem = Some(lr.to_owned());
            }
        } else {
            return None;
        }
        if ran_any {
            let var_written = var_reg.map_or(false, |vr| (rl.iter_written & (1u8 << vr)) != 0);
            if !var_written {
                if let Some(le) = last_elem {
                    let _ = self.set_var(var, le);
                }
            }
            for (ri, vname) in rl.vars.iter().enumerate().skip(1) {
                if (rl.iter_written & (1u8 << ri)) != 0 {
                    let _ = self.set_var_int(vname, regs[ri]);
                }
            }
            self.line = b_line;
            self.status = st;
            self.set_pipestatus(&[st]);
        }
        if let Some(sig) = cancelled_sig {
            return Some(Err(Flow::Exit(128 + sig)));
        }
        if !bailed {
            return Some(Ok(st));
        }
        let rem = remaining.unwrap_or_default();
        self.loop_depth += 1;
        let r = (|| -> R<i32> {
            for it in rem {
                if let Err(e) = self.set_var(var, it) {
                    self.errmsg(io, &e);
                    return Ok(1);
                }
                self.line = b_line;
                let res = crate::arith::eval_compiled_cmd(b_comp, b_src, self);
                let bv = self.arith_eval_result(res, io)?;
                st = match bv {
                    Some(v) if v != 0 => 0,
                    _ => 1,
                };
                self.status = st;
                self.set_pipestatus(&[st]);
            }
            Ok(st)
        })();
        self.loop_depth -= 1;
        Some(r)
    }

    #[inline(never)]
    fn run_for(&mut self, var: &str, items: &Option<Vec<Word>>, body: &Program, io: &mut Io) -> R<i32> {
        // Bash validates the `for` variable name at execution time (not parse time),
        // before expanding the word list.
        let valid_ident = {
            let mut bs = var.bytes();
            bs.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && bs.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        };
        if !valid_ident {
            self.errf(io, format_args!("`{}': not a valid identifier", var));
            return Ok(1);
        }
        // Detect single `"${arr[@]}"` word for direct array snapshot / zero-clone arith loop.
        let arr_at_name: Option<&str> = if !self.has_nref {
            if let Some(ws) = items {
                if let [w] = ws.as_slice() {
                    if let [WordPart::DQ(inner)] = w.parts.as_slice() {
                        if let [WordPart::Param(pe)] = inner.as_slice() {
                            if matches!(pe.sub, Subscript::At)
                                && matches!(pe.op, ParamOp::Plain)
                                && !may_be_special_read(&pe.name)
                                && pe.name != "@"
                                && pe.name != "*"
                            {
                                Some(pe.name.as_str())
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        // Pre-compile a single-`((...))` loop body once outside the loop (mirrors ArithFor).
        let body_arith_static: Option<(&str, Option<crate::arith::Compiled>, usize)> = if !self.opts.errexit
            && !self.opts.xtrace
            && !self.traps.contains_key("ERR")
            && !self.traps.contains_key("DEBUG")
            && body.items.len() == 1
            && !body.items[0].background
            && body.items[0].cmd.rest.is_empty()
            && !body.items[0].cmd.first.negate
            && body.items[0].cmd.first.time.is_none()
            && body.items[0].cmd.first.cmds.len() == 1
        {
            if let Command::Compound(Compound::Arith(bw, bline), redirs) = &*body.items[0].cmd.first.cmds[0] {
                if redirs.is_empty() {
                    match bw.parts.as_slice() {
                        [WordPart::Lit(t)] => crate::arith::compile(t).ok().map(|c| (t.as_str(), c, *bline)),
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        // Zero-clone fast path for `for x in "${a[@]}"; do ((...)); done`.
        if let Some(aname) = arr_at_name {
            if aname != var {
                if let Some((b_src, Some(ref b_comp), b_line)) = body_arith_static {
                    if let Some(res) = self.try_run_for_arith_reg(var, Some(aname), None, b_src, b_comp, b_line, io) {
                        return res;
                    }
                }
            }
        }
        let list: Vec<String> = match items {
            Some(ws) => {
                let snap = arr_at_name.and_then(|aname| {
                    let v = self.lookup_raw(aname)?;
                    if v.unset {
                        return None;
                    }
                    match &v.val {
                        Value::Arr(m) if !self.opts.nounset || !m.is_empty() => Some(m.values().cloned().collect()),
                        Value::Assoc(m) if !self.opts.nounset || !m.is_empty() => Some(m.values().cloned().collect()),
                        _ => None,
                    }
                });
                match snap {
                    Some(v) => v,
                    None => self.expand_words(ws, io)?,
                }
            }
            None => self.pos.clone(),
        };
        if let Some((b_src, Some(ref b_comp), b_line)) = body_arith_static {
            if let Some(res) = self.try_run_for_arith_reg(var, None, Some(&list), b_src, b_comp, b_line, io) {
                return res;
            }
        }
        let mut st = 0;
        self.loop_depth += 1;
        let r = (|| -> R<i32> {
            if let Some((b_src, ref b_comp, b_line)) = body_arith_static {
                for it in list {
                    if let Err(e) = self.set_var(var, it) {
                        self.errmsg(io, &e);
                        return Ok(1);
                    }
                    self.line = b_line;
                    let bv = match b_comp {
                        None => Some(0),
                        Some(e) => {
                            let r = crate::arith::eval_compiled_cmd(e, b_src, self);
                            self.arith_eval_result(r, io)?
                        }
                    };
                    st = match bv {
                        Some(v) if v != 0 => 0,
                        _ => 1,
                    };
                    self.status = st;
                    self.set_pipestatus(&[st]);
                }
                return Ok(st);
            }
            for it in list {
                if let Err(e) = self.set_var(var, it) {
                    self.errmsg(io, &e);
                    return Ok(1);
                }
                if !self.traps.is_empty() {
                    match self.maybe_debug_cmd(|| format!("for {} in ...", var), io)? {
                        Some(Ok(true)) => continue,
                        Some(Err(Flow::Break(n))) => {
                            if n > 1 { return Err(Flow::Break(n - 1)); }
                            st = 0;
                            break;
                        }
                        Some(Err(Flow::Continue(n))) => {
                            if n > 1 { return Err(Flow::Continue(n - 1)); }
                            continue;
                        }
                        Some(Err(e)) => return Err(e),
                        _ => {}
                    }
                }
                match self.run_program(body, io) {
                    Ok(s) => st = s,
                    Err(Flow::Break(n)) => {
                        if n > 1 {
                            return Err(Flow::Break(n - 1));
                        }
                        st = 0;
                        break;
                    }
                    Err(Flow::BreakErr(n)) => {
                        if n > 1 {
                            return Err(Flow::BreakErr(n - 1));
                        }
                        st = 1;
                        break;
                    }
                    Err(Flow::Continue(n)) => {
                        if n > 1 {
                            return Err(Flow::Continue(n - 1));
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(st)
        })();
        self.loop_depth -= 1;
        r
    }

    /// Outlined fast path for `for ((i=0; i<N; i++)); do a+=($i); done` and `a+=("pre$i")`.
    #[inline(never)]
    fn try_arith_for_array_push(&mut self, cond: &Word, step: &Word, body: &Program) -> Option<R<i32>> {
        if self.opts.errexit
            || self.opts.xtrace
            || self.opts.allexport
            || self.has_nref
            || !self.traps.is_empty()
        {
            return None;
        }
        let [WordPart::Lit(cs)] = cond.parts.as_slice() else { return None };
        let [WordPart::Lit(ss)] = step.parts.as_slice() else { return None };
        if body.items.len() != 1 || body.items[0].background || !body.items[0].cmd.rest.is_empty() {
            return None;
        }
        let pl = &body.items[0].cmd.first;
        if pl.negate || pl.time.is_some() || pl.cmds.len() != 1 {
            return None;
        }
        let Command::Simple(sc) = &*pl.cmds[0] else { return None };
        if !sc.words.is_empty() || !sc.redirs.is_empty() || !sc.decl_assigns.is_empty() || sc.assigns.len() != 1 {
            return None;
        }
        let a = &sc.assigns[0];
        if !a.append || a.index.is_some() || a.name == "PIPESTATUS" {
            return None;
        }
        let AssignValue::Array(ws) = &a.value else { return None };
        if ws.len() != 1 {
            return None;
        }
        // Parse `step` as `var++` or `++var`.
        let st_trim = ss.trim();
        let var = if let Some(v) = st_trim.strip_suffix("++") {
            v.trim()
        } else if let Some(v) = st_trim.strip_prefix("++") {
            v.trim()
        } else {
            return None;
        };
        if !is_plain_reg_ident(var) || var == a.name {
            return None;
        }
        // Parse `cond` as `var < rhs` or `var <= rhs`.
        let c_trim = cs.trim();
        let rest = c_trim.strip_prefix(var)?.trim_start();
        let (inclusive, rhs_s) = if let Some(r) = rest.strip_prefix("<=") {
            (true, r.trim())
        } else if let Some(r) = rest.strip_prefix('<') {
            if r.starts_with('<') {
                return None;
            }
            (false, r.trim())
        } else {
            return None;
        };
        let rhs_val = if let Some(n) = crate::arith::plain_int(rhs_s) {
            n
        } else if is_plain_reg_ident(rhs_s) && rhs_s != var && rhs_s != a.name {
            match self.lookup_raw(rhs_s) {
                Some(Var { val: Value::Int(n), unset: false, nref: false, .. }) => *n,
                Some(Var { val: Value::Str(s), unset: false, nref: false, .. }) => crate::arith::plain_int(s)?,
                _ => return None,
            }
        } else {
            return None;
        };
        if inclusive && rhs_val == i64::MAX {
            return None;
        }
        let end_excl = if inclusive { rhs_val + 1 } else { rhs_val };
        // Match element word: unquoted `$var`, quoted `"$var"`, or quoted `"pre$var"`.
        let (prefix, unquoted) = match ws[0].parts.as_slice() {
            [WordPart::Param(vp)]
                if vp.name == var && matches!(vp.sub, Subscript::None) && matches!(vp.op, ParamOp::Plain) =>
            {
                ("", true)
            }
            [WordPart::DQ(inner)] => match inner.as_slice() {
                [WordPart::Param(vp)]
                    if vp.name == var && matches!(vp.sub, Subscript::None) && matches!(vp.op, ParamOp::Plain) =>
                {
                    ("", false)
                }
                [WordPart::Lit(pre) | WordPart::SQ(pre), WordPart::Param(vp)]
                    if vp.name == var && matches!(vp.sub, Subscript::None) && matches!(vp.op, ParamOp::Plain) =>
                {
                    (pre.as_str(), false)
                }
                _ => return None,
            },
            _ => return None,
        };
        if unquoted && self.ifs_str() != " \t\n" {
            return None;
        }
        // Validate loop var initial integer value and mutability.
        let start = match self.lookup_raw(var) {
            Some(v) if !v.unset => {
                if v.readonly || v.nref || v.case != 0 {
                    return None;
                }
                match &v.val {
                    Value::Int(n) => *n,
                    Value::Str(s) => crate::arith::plain_int(s)?,
                    _ => return None,
                }
            }
            Some(v) => {
                if self.opts.nounset || v.readonly || v.nref || v.case != 0 {
                    return None;
                }
                0
            }
            None => {
                if self.opts.nounset {
                    return None;
                }
                0
            }
        };
        // Validate target array is an existing mutable plain indexed array.
        if !matches!(
            self.binding(&a.name, false),
            Some(Var { val: Value::Arr(_), readonly: false, integer: false, case: 0, unset: false, .. })
        ) {
            return None;
        }
        if start >= end_excl {
            return Some(Ok(0));
        }
        let mut cur = start;
        let mut nb = [0u8; 24];
        let mut cancelled_sig: Option<i32> = None;
        {
            let Some(Var { val: Value::Arr(map), .. }) = self.binding_mut(&a.name, false) else {
                return None;
            };
            let mut next = map.keys().last().map_or(0, |k| k + 1);
            let mut iter_n = 0usize;
            while cur < end_excl {
                if (iter_n & 4095) == 0 {
                    if let Some(sig) = crate::jobs::cancelled() {
                        cancelled_sig = Some(sig);
                        break;
                    }
                }
                let nl = fmt_i64_bytes(cur, &mut nb);
                let ns = std::str::from_utf8(&nb[..nl]).unwrap();
                let s = if prefix.is_empty() {
                    ns.to_owned()
                } else {
                    let mut out = String::with_capacity(prefix.len() + nl);
                    out.push_str(prefix);
                    out.push_str(ns);
                    out
                };
                map.insert(next, s);
                next += 1;
                cur += 1;
                iter_n += 1;
            }
        }
        let _ = self.set_var_int(var, cur);
        self.last_arg.clear();
        self.line = sc.line;
        self.status = 0;
        self.set_pipestatus(&[0]);
        if let Some(sig) = cancelled_sig {
            return Some(Err(Flow::Exit(128 + sig)));
        }
        Some(Ok(0))
    }

    /// Outlined fast path for `for ((...)); do case $((...)) in INT|*) ((...));; esac; done`.
    #[inline(never)]
    fn try_arith_for_case(
        &mut self,
        cond_static: &Option<(&str, Option<crate::arith::Compiled>)>,
        step_static: &Option<(&str, Option<crate::arith::Compiled>)>,
        body: &Program,
        io: &Io,
    ) -> Option<R<i32>> {
        if self.opts.errexit
            || self.opts.xtrace
            || self.opts.allexport
            || self.has_nref
            || !self.traps.is_empty()
        {
            return None;
        }
        let (c_src, c_comp) = match cond_static {
            Some((src, Some(c))) => (*src, c),
            _ => return None,
        };
        let (s_src, s_comp) = match step_static {
            Some((src, Some(c))) => (*src, c),
            _ => return None,
        };
        if body.items.len() != 1 || body.items[0].background || !body.items[0].cmd.rest.is_empty() {
            return None;
        }
        let pl = &body.items[0].cmd.first;
        if pl.negate || pl.time.is_some() || pl.cmds.len() != 1 {
            return None;
        }
        let Command::Compound(Compound::Case(cw, arms), redirs) = &*pl.cmds[0] else {
            return None;
        };
        if !redirs.is_empty() {
            return None;
        }
        let aw = match cw.parts.as_slice() {
            [WordPart::Arith(aw)] => aw,
            [WordPart::DQ(inner)] => match inner.as_slice() {
                [WordPart::Arith(aw)] => aw,
                _ => return None,
            },
            _ => return None,
        };
        let [WordPart::Lit(subj_src)] = aw.parts.as_slice() else { return None };
        let subj_comp = match crate::arith::compile(subj_src) {
            Ok(Some(c)) => c,
            _ => return None,
        };
        enum FastPat {
            Int(i64),
            Wild,
        }
        struct FastArm<'a> {
            pats: Vec<FastPat>,
            body: Option<(&'a str, Option<crate::arith::Compiled>, usize)>,
        }
        let mut fast_arms: Vec<FastArm<'_>> = Vec::with_capacity(arms.len());
        for (pats, abody, term) in arms {
            if *term != CaseTerm::Break {
                return None;
            }
            let mut fpats = Vec::with_capacity(pats.len());
            for p in pats {
                match p.parts.as_slice() {
                    [WordPart::Lit(ps)] if ps == "*" => fpats.push(FastPat::Wild),
                    [WordPart::Lit(ps)] | [WordPart::SQ(ps)] if ps != "-0" => {
                        let k = crate::arith::plain_int(ps)?;
                        fpats.push(FastPat::Int(k));
                    }
                    _ => return None,
                }
            }
            let fbody = if abody.items.is_empty() {
                None
            } else {
                if abody.items.len() != 1 || abody.items[0].background || !abody.items[0].cmd.rest.is_empty() {
                    return None;
                }
                let apl = &abody.items[0].cmd.first;
                if apl.negate || apl.time.is_some() || apl.cmds.len() != 1 {
                    return None;
                }
                let Command::Compound(Compound::Arith(bw, bline), aredirs) = &*apl.cmds[0] else {
                    return None;
                };
                if !aredirs.is_empty() {
                    return None;
                }
                let [WordPart::Lit(asrc)] = bw.parts.as_slice() else { return None };
                let acomp = crate::arith::compile(asrc).ok()?;
                Some((asrc.as_str(), acomp, *bline))
            };
            fast_arms.push(FastArm { pats: fpats, body: fbody });
        }
        let mut st = 0i32;
        let mut iter_n = 0usize;
        self.loop_depth += 1;
        let res: R<i32> = (|| {
            loop {
                if (iter_n & 4095) == 0 {
                    if let Some(sig) = crate::jobs::cancelled() {
                        return Err(Flow::Exit(128 + sig));
                    }
                }
                let cr = crate::arith::eval_compiled_cmd(c_comp, c_src, self);
                match self.arith_eval_result(cr, io)? {
                    Some(0) => break,
                    Some(_) => {}
                    None => return Ok(1),
                }
                let sr = crate::arith::eval_compiled_cmd(&subj_comp, subj_src, self);
                let subj = self.arith_word_result(sr, io)?;
                st = 0;
                for arm in &fast_arms {
                    let mut hit = false;
                    for fp in &arm.pats {
                        if match fp {
                            FastPat::Wild => true,
                            FastPat::Int(k) => *k == subj,
                        } {
                            hit = true;
                            break;
                        }
                    }
                    if hit {
                        if let Some((asrc, ref acomp, aline)) = arm.body {
                            self.line = aline;
                            let bv = match acomp {
                                None => Some(0),
                                Some(e) => {
                                    let ar = crate::arith::eval_compiled_cmd(e, asrc, self);
                                    self.arith_eval_result(ar, io)?
                                }
                            };
                            st = match bv {
                                Some(v) if v != 0 => 0,
                                _ => 1,
                            };
                        }
                        break;
                    }
                }
                self.status = st;
                let stepr = crate::arith::eval_compiled_cmd(s_comp, s_src, self);
                if self.arith_eval_result(stepr, io)?.is_none() {
                    return Ok(1);
                }
                iter_n += 1;
            }
            self.set_pipestatus(&[st]);
            Ok(st)
        })();
        self.loop_depth -= 1;
        Some(res)
    }

    /// Outlined fast path for `for ((...)); do <single simple cmd>; done` (e.g. `printf -v`,
    /// assignments, functions) avoiding 6 layers of `run_program`/`run_stage` dispatch per iteration.
    #[inline(never)]
    fn try_arith_for_simple_cmd(
        &mut self,
        cond_static: &Option<(&str, Option<crate::arith::Compiled>)>,
        step_static: &Option<(&str, Option<crate::arith::Compiled>)>,
        cond: &Word,
        step: &Word,
        body: &Program,
        io: &mut Io,
    ) -> Option<R<i32>> {
        if self.opts.errexit
            || self.opts.xtrace
            || !self.traps.is_empty()
        {
            return None;
        }
        if body.items.len() != 1 || body.items[0].background || !body.items[0].cmd.rest.is_empty() {
            return None;
        }
        let pl = &body.items[0].cmd.first;
        if pl.negate || pl.time.is_some() || pl.cmds.len() != 1 {
            return None;
        }
        let Command::Simple(sc) = &*pl.cmds[0] else {
            return None;
        };
        if !sc.redirs.is_empty() {
            return None;
        }
        if let Some(w0) = sc.words.first() {
            match w0.parts.as_slice() {
                [WordPart::Lit(c)] if c != "exec" => {}
                _ => return None,
            }
        }
        let mut st = 0i32;
        self.loop_depth += 1;
        let res: R<i32> = (|| {
            loop {
                let empty = cond.parts.is_empty() || matches!(cond_static, Some((_, None)));
                if !empty {
                    if !self.traps.is_empty() {
                        match self.maybe_debug_cmd(|| "(( ... ))".to_string(), io)? {
                            Some(Ok(true)) => {}
                            Some(Err(Flow::Break(n))) => {
                                if n > 1 { return Err(Flow::Break(n - 1)); }
                                st = 0;
                                break;
                            }
                            Some(Err(e)) => return Err(e),
                            _ => {}
                        }
                    }
                    let cv = match cond_static {
                        Some((_, None)) => Some(1),
                        Some((src, Some(e))) => {
                            let r = crate::arith::eval_compiled_cmd(e, src, self);
                            self.arith_eval_result(r, io)?
                        }
                        None => {
                            let s = self.expand_nosplit(cond, io)?;
                            if s.trim().is_empty() {
                                Some(1)
                            } else {
                                let r = crate::arith::eval_cmd(&s, self);
                                self.arith_eval_result(r, io)?
                            }
                        }
                    };
                    match cv {
                        Some(0) => break,
                        Some(_) => {}
                        None => return Ok(1),
                    }
                }
                let iter_res = if self.traps.is_empty() && !self.opts.errexit && !self.opts.xtrace {
                    if let Some(sig) = crate::jobs::cancelled() {
                        return Err(Flow::Exit(128 + sig));
                    }
                    if crate::proc::has_pending_signal() {
                        self.check_pending_signals(io)?;
                    }
                    if PIPE_BROKEN.with(|b| b.get()) {
                        return Err(Flow::Exit(141));
                    }
                    let mark = outsub_mark();
                    let pipe_outsub_mark = self.rare.as_deref().map_or(0, |r| r.pipe_outsubs.len());
                    self.line = sc.line;
                    let r = self.run_simple_inner(sc, io);
                    run_outsubs_since(mark, false);
                    self.reap_pipe_outsubs_since(pipe_outsub_mark);
                    match r {
                        Ok(s) => {
                            self.set_pipestatus(&[s]);
                            self.status = s;
                            if s != 0 && self.cond_depth == 0 {
                                if self.opts.errexit {
                                    return Err(Flow::Exit(s));
                                }
                            }
                            Ok(s)
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    self.run_program(body, io)
                };
                match iter_res {
                    Ok(s) => st = s,
                    Err(Flow::Break(n)) => {
                        if n > 1 {
                            return Err(Flow::Break(n - 1));
                        }
                        st = 0;
                        break;
                    }
                    Err(Flow::BreakErr(n)) => {
                        if n > 1 {
                            return Err(Flow::BreakErr(n - 1));
                        }
                        st = 1;
                        break;
                    }
                    Err(Flow::Continue(n)) => {
                        if n > 1 {
                            return Err(Flow::Continue(n - 1));
                        }
                    }
                    Err(e) => return Err(e),
                }
                if !self.traps.is_empty() && !step.parts.is_empty() {
                    match self.maybe_debug_cmd(|| "(( ... ))".to_string(), io)? {
                        Some(Ok(true)) => continue,
                        Some(Err(Flow::Break(n))) => {
                            if n > 1 { return Err(Flow::Break(n - 1)); }
                            st = 0;
                            break;
                        }
                        Some(Err(e)) => return Err(e),
                        _ => {}
                    }
                }
                let sv = match step_static {
                    Some((_, None)) => Some(0),
                    Some((src, Some(e))) => {
                        let r = crate::arith::eval_compiled_cmd(e, src, self);
                        self.arith_eval_result(r, io)?
                    }
                    None => self.arith_cmd(step, io)?,
                };
                if sv.is_none() {
                    return Ok(1);
                }
            }
            Ok(st)
        })();
        self.loop_depth -= 1;
        Some(res)
    }

    #[inline(never)]
    fn run_arith_for(&mut self, init: &Word, cond: &Word, step: &Word, body: &Program, line: usize, io: &mut Io) -> R<i32> {
        self.line = line;
        let mut st = 0;
        if !self.traps.is_empty() && !init.parts.is_empty() {
            if matches!(self.maybe_debug_cmd(|| "(( ... ))".to_string(), io)?, Some(Ok(true))) {
                // skipped by extdebug
            } else if self.arith_cmd(init, io)?.is_none() {
                return Ok(1);
            }
        } else if self.arith_cmd(init, io)?.is_none() {
            return Ok(1);
        }
        // Outlined fast path for `for ((i=0; i<N; i++)); do a+=($i); done`.
        if let Some(res) = self.try_arith_for_array_push(cond, step, body) {
            return res;
        }
        // Pre-compile static `cond`, `step`, and single-`((...))` body once outside the loop.
        let cond_static = match cond.parts.as_slice() {
            [WordPart::Lit(t)] => crate::arith::compile(t).ok().map(|c| (t.as_str(), c)),
            _ => None,
        };
        let step_static = match step.parts.as_slice() {
            [WordPart::Lit(t)] => crate::arith::compile(t).ok().map(|c| (t.as_str(), c)),
            _ => None,
        };
        let body_arith_static: Option<(&str, Option<crate::arith::Compiled>, usize)> = if !self.opts.errexit
            && !self.opts.xtrace
            && !self.traps.contains_key("ERR")
            && !self.traps.contains_key("DEBUG")
            && body.items.len() == 1
            && !body.items[0].background
            && body.items[0].cmd.rest.is_empty()
            && !body.items[0].cmd.first.negate
            && body.items[0].cmd.first.time.is_none()
            && body.items[0].cmd.first.cmds.len() == 1
        {
            if let Command::Compound(Compound::Arith(bw, bline), redirs) = &*body.items[0].cmd.first.cmds[0] {
                if redirs.is_empty() {
                    match bw.parts.as_slice() {
                        [WordPart::Lit(t)] => crate::arith::compile(t).ok().map(|c| (t.as_str(), c, *bline)),
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if body_arith_static.is_none() {
            if let Some(res) = self.try_arith_for_case(&cond_static, &step_static, body, io) {
                return res;
            }
            if let Some(res) = self.try_arith_for_simple_cmd(&cond_static, &step_static, cond, step, body, io) {
                return res;
            }
        }
        self.loop_depth += 1;
        let r = (|| -> R<i32> {
            if let Some((bsrc, ref bc_opt, bline)) = body_arith_static {
                // Ultra-fast register-file VM for pure-integer `for ((...)); do ((...)); done` loops.
                if !cond.parts.is_empty()
                    && !self.opts.allexport
                    && !self.has_nref
                    && self.traps.is_empty()
                {
                    if let Some((_, Some(ref cond_c))) = cond_static {
                        let step_c_opt = match &step_static {
                            Some((_, opt)) => Some(opt.as_ref()),
                            None if step.parts.is_empty() => Some(None),
                            None => None,
                        };
                        if let Some(step_c) = step_c_opt {
                            if let Some(rl) = crate::arith::try_compile_reg_loop(cond_c, step_c, bc_opt.as_ref()) {
                                let mut regs = [0i64; 8];
                                let mut init_ok = true;
                                let all_written = rl.cond_written | rl.iter_written;
                                for (ri, vname) in rl.vars.iter().enumerate() {
                                    let is_w = (all_written & (1u8 << ri)) != 0;
                                    match self.lookup_raw(vname) {
                                        Some(v) if !v.unset => {
                                            if (is_w && v.readonly) || v.nref || v.case != 0 {
                                                init_ok = false;
                                                break;
                                            }
                                            match &v.val {
                                                Value::Int(n) => regs[ri] = *n,
                                                Value::Str(s) => match crate::arith::plain_int(s) {
                                                    Some(n) => regs[ri] = n,
                                                    None => {
                                                        init_ok = false;
                                                        break;
                                                    }
                                                },
                                                _ => {
                                                    init_ok = false;
                                                    break;
                                                }
                                            }
                                        }
                                        Some(v) => {
                                            if self.opts.nounset || (is_w && v.readonly) || v.nref || v.case != 0 {
                                                init_ok = false;
                                                break;
                                            }
                                            regs[ri] = 0;
                                        }
                                        None => {
                                            if self.opts.nounset {
                                                init_ok = false;
                                                break;
                                            }
                                            regs[ri] = 0;
                                        }
                                    }
                                }
                                if init_ok {
                                    match crate::arith::run_reg_loop(&rl, &mut regs) {
                                        Ok((loop_st, ran_any)) => {
                                            let mask = if ran_any { all_written } else { rl.cond_written };
                                            for (ri, vname) in rl.vars.iter().enumerate() {
                                                if (mask & (1u8 << ri)) != 0 {
                                                    let _ = self.set_var_int(vname, regs[ri]);
                                                }
                                            }
                                            if ran_any {
                                                self.line = bline;
                                                self.status = loop_st;
                                            }
                                            return Ok(loop_st);
                                        }
                                        Err((loop_st, ran_any)) => {
                                            // Flush last clean state and let the standard loop emit the exact Bash error.
                                            let mask = if ran_any { all_written } else { rl.cond_written };
                                            for (ri, vname) in rl.vars.iter().enumerate() {
                                                if (mask & (1u8 << ri)) != 0 {
                                                    let _ = self.set_var_int(vname, regs[ri]);
                                                }
                                            }
                                            st = loop_st;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                loop {
                    let empty = cond.parts.is_empty() || matches!(cond_static, Some((_, None)));
                    if !empty {
                        let cv = match &cond_static {
                            Some((_, None)) => Some(1),
                            Some((src, Some(e))) => {
                                let r = crate::arith::eval_compiled_cmd(e, src, self);
                                self.arith_eval_result(r, io)?
                            }
                            None => {
                                let s = self.expand_nosplit(cond, io)?;
                                if s.trim().is_empty() {
                                    Some(1)
                                } else {
                                    let r = crate::arith::eval_cmd(&s, self);
                                    self.arith_eval_result(r, io)?
                                }
                            }
                        };
                        match cv {
                            Some(0) => break,
                            Some(_) => {}
                            None => return Ok(1),
                        }
                    }
                    self.line = bline;
                    let bv = match bc_opt {
                        None => Some(0),
                        Some(e) => {
                            let r = crate::arith::eval_compiled_cmd(e, bsrc, self);
                            self.arith_eval_result(r, io)?
                        }
                    };
                    st = match bv {
                        Some(v) if v != 0 => 0,
                        _ => 1,
                    };
                    self.status = st;
                    let sv = match &step_static {
                        Some((_, None)) => Some(0),
                        Some((src, Some(e))) => {
                            let r = crate::arith::eval_compiled_cmd(e, src, self);
                            self.arith_eval_result(r, io)?
                        }
                        None => self.arith_cmd(step, io)?,
                    };
                    if sv.is_none() {
                        return Ok(1);
                    }
                }
                return Ok(st);
            }
            loop {
                let empty = cond.parts.is_empty() || matches!(cond_static, Some((_, None)));
                if !empty {
                    if !self.traps.is_empty() {
                        match self.maybe_debug_cmd(|| "(( ... ))".to_string(), io)? {
                            Some(Ok(true)) => {}
                            Some(Err(Flow::Break(n))) => {
                                if n > 1 { return Err(Flow::Break(n - 1)); }
                                st = 0;
                                break;
                            }
                            Some(Err(e)) => return Err(e),
                            _ => {}
                        }
                    }
                    let cv = match &cond_static {
                        Some((_, None)) => Some(1),
                        Some((src, Some(e))) => {
                            let r = crate::arith::eval_compiled_cmd(e, src, self);
                            self.arith_eval_result(r, io)?
                        }
                        None => {
                            let s = self.expand_nosplit(cond, io)?;
                            if s.trim().is_empty() {
                                Some(1)
                            } else {
                                let r = crate::arith::eval_cmd(&s, self);
                                self.arith_eval_result(r, io)?
                            }
                        }
                    };
                    match cv {
                        Some(0) => break,
                        Some(_) => {}
                        None => return Ok(1),
                    }
                }
                match self.run_program(body, io) {
                    Ok(s) => st = s,
                    Err(Flow::Break(n)) => {
                        if n > 1 {
                            return Err(Flow::Break(n - 1));
                        }
                        st = 0;
                        break;
                    }
                    Err(Flow::BreakErr(n)) => {
                        if n > 1 {
                            return Err(Flow::BreakErr(n - 1));
                        }
                        st = 1;
                        break;
                    }
                    Err(Flow::Continue(n)) => {
                        if n > 1 {
                            return Err(Flow::Continue(n - 1));
                        }
                    }
                    Err(e) => return Err(e),
                }
                if !self.traps.is_empty() && !step.parts.is_empty() {
                    match self.maybe_debug_cmd(|| "(( ... ))".to_string(), io)? {
                        Some(Ok(true)) => continue,
                        Some(Err(Flow::Break(n))) => {
                            if n > 1 { return Err(Flow::Break(n - 1)); }
                            st = 0;
                            break;
                        }
                        Some(Err(e)) => return Err(e),
                        _ => {}
                    }
                }
                let sv = match &step_static {
                    Some((_, None)) => Some(0),
                    Some((src, Some(e))) => {
                        let r = crate::arith::eval_compiled_cmd(e, src, self);
                        self.arith_eval_result(r, io)?
                    }
                    None => self.arith_cmd(step, io)?,
                };
                if sv.is_none() {
                    return Ok(1);
                }
            }
            Ok(st)
        })();
        self.loop_depth -= 1;
        r
    }
}
