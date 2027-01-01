use super::*;

impl Shell {
    pub(super) fn run_background(&mut self, ao: &Arc<AndOr>, io: &Io) -> i32 {
        let text = crate::jobs::andor_src(ao) + " &";
        let cooperative = self.opts.interactive && crate::jobs::can_pause_script(ao, self);
        // `cmd args &` with an external program: start the process right here so $! is
        // its real PID (kill -0 $!, wait $!, ps all see the same number as in bash).
        if !cooperative {
            if let Some(r) = self.try_bg_process(ao, io, &text) {
                return r;
            }
        }
        let mut sub = self.subshell_clone();
        let id = sub.bashpid;
        let ao = Arc::clone(ao);
        let mut io2 = io.clone();
        let ctl = Arc::new(crate::jobs::JobCtl {
            foreground: Some(Arc::new(std::sync::atomic::AtomicBool::new(false))),
            wait_for_foreground_input: self.opts.interactive,
            cooperative,
            ..Default::default()
        });
        let ctl2 = ctl.clone();
        // runs alongside this shell: never defer `read`'s hand-back on what it can reach; and
        // everything this shell printed so far must come out before the job's output
        flush_out();
        builtins::hand_off(io);
        let h = std::thread::spawn(move || {
            crate::jobs::set_current(Some(ctl2.clone()));
            let _um = crate::umask::scope(sub.umask);
            let st = match sub.run_andor(&ao, &mut io2) {
                Ok(s) => s,
                Err(Flow::Exit(s)) | Err(Flow::Return(s)) | Err(Flow::CmdAbort(s)) | Err(Flow::ArithAbort(s)) | Err(Flow::IntArith(s)) => s,
                Err(_) => 0,
            };
            sub.status = st;
            if ctl2.exit_hup.load(std::sync::atomic::Ordering::Acquire) {
                // The cancelled job must not abort its own trap at run_stage.
                crate::jobs::set_current(None);
                let _ = sub.run_trap("HUP", &mut io2);
            }
            let st = sub.run_exit_trap(&mut io2).unwrap_or(st);
            crate::shell::flush_out();
            sub.finish_procsub_jobs(&mut io2);
            // the job is a subshell: `>(cmd)` it still holds (an `exec >(…)`) end with it
            crate::shell::run_outsubs_since(0, true);
            crate::builtins::settle_read_window();
            crate::shell::flush_out();
            st
        });
        self.jobs.add(id, crate::jobs::Kind::Thread(Some(h)), ctl, text);
        self.last_bg = Some(id);
        0
    }

    fn try_bg_process(&mut self, ao: &AndOr, io: &Io, text: &str) -> Option<i32> {
        if !ao.rest.is_empty() || ao.first.cmds.len() != 1 || ao.first.negate {
            return None;
        }
        let sc = match &*ao.first.cmds[0] {
            Command::Simple(sc) => sc,
            _ => return None,
        };
        if !sc.decl_assigns.is_empty() || sc.words.is_empty() {
            return None;
        }
        // only when the command name is a plain word that is not a function / builtin
        let name = sc.words[0].as_plain()?;
        if self.funcs.contains_key(&name) || self.is_builtin_enabled(&name) || name == "timeout" || name.contains('=') {
            return None;
        }
        if matches!(self.resolve_command(&name), Resolved::NotFound) {
            return None;
        }
        let argv = match self.expand_words(&sc.words, io) {
            Ok(a) if !a.is_empty() => a,
            _ => return None,
        };
        let mut temps = vec![];
        for a in &sc.assigns {
            let v = match &a.value {
                AssignValue::Scalar(w) => self.expand_nosplit(w, io).ok()?,
                AssignValue::Array(ws) => self.expand_words(ws, io).ok()?.join(" "),
            };
            temps.push((a.name.clone(), v));
        }
        let io2 = match self.apply_redirs(&sc.redirs, io) {
            Ok(x) => x,
            Err(e) => {
                let _ = self.redir_errmsg(io, e);
                return Some(1);
            }
        };
        let mut cmd = match self.build_command(&argv, &temps) {
            Ok(c) => c,
            Err(_) => return None,
        };
        match spawn_with_io(&mut cmd, &io2, proc::CommandKind::Background) {
            Ok(c) => {
                let pid = c.id();
                let ctl = Arc::new(crate::jobs::JobCtl::default());
                self.jobs.add(pid, crate::jobs::Kind::Child(c), ctl, text.to_string());
                self.last_bg = Some(pid);
                Some(0)
            }
            Err(_) => None,
        }
    }

    pub fn run_andor(&mut self, ao: &AndOr, io: &mut Io) -> R<i32> {
        if ao.rest.is_empty() {
            return self.run_pipeline(&ao.first, io);
        }
        self.run_andor_chain(ao, io)
    }

    fn run_andor_chain(&mut self, ao: &AndOr, io: &mut Io) -> R<i32> {
        let n = ao.rest.len();
        let mut st = self.in_cond(|s| s.run_pipeline(&ao.first, io))?;
        for (i, (op, pl)) in ao.rest.iter().enumerate() {
            let go = match op {
                AndOrOp::And => st == 0,
                AndOrOp::Or => st != 0,
            };
            if go {
                st = if i == n - 1 { self.run_pipeline(pl, io)? } else { self.in_cond(|s| s.run_pipeline(pl, io))? };
            }
            self.status = st;
        }
        Ok(st)
    }

    pub fn in_cond<T>(&mut self, f: impl FnOnce(&mut Shell) -> R<T>) -> R<T> {
        self.cond_depth += 1;
        let r = f(self);
        self.cond_depth -= 1;
        r
    }

    #[cold]
    #[inline(never)]
    fn run_timed_pipeline(&mut self, pl: &Pipeline, posix: bool, io: &mut Io) -> R<i32> {
        let t0 = std::time::Instant::now();
        let c0 = cpu_times();
        let r = self.run_pipeline_body(pl.negate, &pl.cmds, io);
        let real = t0.elapsed().as_secs_f64();
        let c1 = cpu_times();
        let fmt = match self.get_str("TIMEFORMAT") {
            Some(f) if !posix => f,
            _ if posix => "real %2R\nuser %2U\nsys %2S".to_string(),
            _ => "\nreal\t%3lR\nuser\t%3lU\nsys\t%3lS".to_string(),
        };
        if !fmt.is_empty() {
            flush_out();
            let txt = format_times(&fmt, real, (c1.0 - c0.0).max(0.0), (c1.1 - c0.1).max(0.0));
            io.err(&(txt + "\n"));
        }
        r
    }

    pub fn run_pipeline(&mut self, pl: &Pipeline, io: &mut Io) -> R<i32> {
        if let Some(posix) = pl.time {
            return self.run_timed_pipeline(pl, posix, io);
        }
        self.run_pipeline_body(pl.negate, &pl.cmds, io)
    }

    #[inline(always)]
    fn run_pipeline_body(&mut self, negate: bool, cmds: &[Arc<Command>], io: &mut Io) -> R<i32> {
        if cmds.is_empty() {
            self.set_pipestatus(&[0]);
            let st = if negate { 1 } else { 0 };
            self.status = st;
            return Ok(st);
        }
        let had_err_trap = self.traps.contains_key("ERR");
        let (st, handled) = if let [cmd] = cmds {
            let result = if negate {
                self.in_cond(|s| s.run_stage(cmd, io))?
            } else {
                self.run_stage(cmd, io)?
            };
            self.set_pipestatus(&[result.0]);
            result
        } else {
            let (st, all, flow) = self.run_multi_pipeline(negate, cmds, io);
            if let Some(f) = flow {
                if !matches!(f, Flow::Exit(_)) {
                    self.set_pipestatus(&all);
                }
                return Err(f);
            }
            self.set_pipestatus(&all);
            (st, false)
        };
        let st = if negate { (st == 0) as i32 } else { st };
        self.status = st;
        if st != 0 && !negate && !handled && self.cond_depth == 0 {
            if had_err_trap && !self.in_trap && self.traps.contains_key("ERR") {
                let _ = self.run_trap("ERR", io)?;
            }
            if self.opts.errexit { return Err(Flow::Exit(st)); }
        }
        Ok(st)
    }

    /// $PIPESTATUS (r4). Only rewritten when it changes, so plain loops pay nothing.
    #[inline]
    pub(super) fn set_pipestatus(&mut self, v: &[i32]) {
        if self.pipestatus_zero && !self.has_nref && v == [0] {
            return;
        }
        self.set_pipestatus_slow(v);
    }

    #[inline(never)]
    fn set_pipestatus_slow(&mut self, v: &[i32]) {
        // Immutable check first so subshells sharing CoW `Arc<Globals>` do NOT trigger
        // `Arc::make_mut` (deep-cloning large arrays/maps) when PIPESTATUS is already `v`.
        if let Some(Var { val: Value::Arr(m), unset: false, readonly: false, exported: false, integer: false, case: 0, nref: false }) =
            self.globals.get("PIPESTATUS")
        {
            if m.len() == v.len() && m.last_key_value().is_some_and(|(&k, _)| k == v.len() - 1) {
                if v == [0] && m.first_key_value().is_some_and(|(_, s)| s == "0") {
                    self.pipestatus_zero = true;
                    return;
                }
                if m.values().zip(v).all(|(a, b)| a.parse::<i32>().ok() == Some(*b)) {
                    self.pipestatus_zero = v == [0];
                    return;
                }
            }
        }
        // Same shape as last time (a plain 0..n array): rewrite only the changed elements in
        // place, no new map, keys or strings. Anything unusual falls through to a fresh array.
        if let Some(Var { val: Value::Arr(m), unset: false, readonly: false, exported: false, integer: false, case: 0, nref: false }) =
            self.globals.get_mut("PIPESTATUS")
        {
            // A dense map of n nonnegative keys has maximum n-1. In the
            // common one-command success case avoid two tree walks and parsing.
            if m.len() == v.len() && m.last_key_value().is_some_and(|(&k, _)| k == v.len() - 1) {
                if v == [0] && m.first_key_value().is_some_and(|(_, s)| s == "0") {
                    self.pipestatus_zero = true;
                    return;
                }
                use std::fmt::Write as _;
                for (a, b) in m.values_mut().zip(v) {
                    if a.parse::<i32>().ok() != Some(*b) {
                        a.clear();
                        let _ = write!(a, "{}", b);
                    }
                }
                self.pipestatus_zero = v == [0];
                return;
            }
        }
        let mut m = BTreeMap::new();
        for (i, s) in v.iter().enumerate() {
            m.insert(i, s.to_string());
        }
        self.globals.insert("PIPESTATUS".into(), Var { val: Value::Arr(m), ..Var::new(String::new()) });
        self.pipestatus_zero = v == [0];
    }

    fn run_multi_pipeline(&mut self, negate: bool, cmds: &[Arc<Command>], io: &mut Io) -> (i32, Vec<i32>, Option<Flow>) {
        enum StageWait {
            Thread(std::thread::JoinHandle<i32>),
        }
        flush_out();
        let n = cmds.len();
        let lastpipe = self.opts.lastpipe && !self.opts.monitor;
        // the stages run at the same time (see builtins::Window: deferred `read` hand-back)
        builtins::hand_off_pipeline(io);
        let mut handles: Vec<StageWait> = vec![];
        let mut last_here: Option<i32> = None;
        let mut last_flow: Option<Flow> = None;
        let mut next_in: Option<Fd> = io.fds[0].clone();
        for (i, cmd) in cmds.iter().enumerate() {
            if i == n - 1 && lastpipe {
                // shopt -s lastpipe: the last command runs in this shell (`... | read x` keeps x)
                // as a full single-stage command (sets PIPESTATUS=(st), runs ERR trap, honors set -e).
                // Under `set -e` with a negated pipeline (`! ... | cmd`), GNU bash suppresses ERR/errexit in the last stage.
                // Replace only fd 0 in place so `exec >file` inside lastpipe persists directly in `io`.
                let lp_mark = self.temp_saved_mark();
                let prev_in = std::mem::replace(&mut io.fds[0], next_in.take());
                self.rare.get_or_insert_with(Default::default).temp_saved.push((0, prev_in));
                let r = if negate && self.opts.errexit {
                    self.in_cond(|s| s.run_pipeline_body(false, std::slice::from_ref(cmd), io))
                } else {
                    self.run_pipeline_body(false, std::slice::from_ref(cmd), io)
                };
                self.restore_temp_redirs(lp_mark, io);
                last_here = Some(match r {
                    Ok(s) => s,
                    Err(f) => {
                        let s = match f {
                            Flow::Exit(s) | Flow::Return(s) | Flow::CmdAbort(s) | Flow::ArithAbort(s) | Flow::IntArith(s) => s,
                            _ => 0,
                        };
                        last_flow = Some(f);
                        s
                    }
                });
                break;
            }
            let mut io2 = io.clone();
            io2.fds[0] = next_in.take();
            if i < n - 1 {
                match make_pipe() {
                    Ok((r, w)) => {
                        io2.fds[1] = Some(Arc::new(w));
                        let r = Arc::new(r);
                        builtins::register_owned(&r);
                        next_in = Some(r);
                    }
                    Err(e) => {
                        self.errf(io, format_args!("pipe: {}", e));
                        return (1, vec![1], None);
                    }
                }
            }
            let mut sub = self.subshell_clone();
            sub.jobs.inherit(&self.jobs);
            sub.paren_sub = false;
            let cmd = Arc::clone(cmd);
            let ctl = crate::jobs::current();
            handles.push(StageWait::Thread(std::thread::spawn(move || {
                crate::jobs::set_current(ctl);
                let _um = crate::umask::scope(sub.umask);
                // A `( ... )` stage is already inside the pipeline subshell; do not double-increment BASH_SUBSHELL.
                let r = if let Command::Compound(Compound::Subshell(p, line), redirs) = &*cmd {
                    sub.paren_sub = true;
                    sub.line = *line;
                    match sub.apply_redirs_in_place(redirs, &mut io2, None) {
                        Ok(()) => sub.run_program(p, &mut io2),
                        Err(e) => sub.redir_errmsg(&io2, e),
                    }
                } else {
                    sub.run_command(&cmd, &mut io2)
                };
                let st = match r {
                    Ok(s) => s,
                    Err(Flow::Exit(s)) | Err(Flow::Return(s)) | Err(Flow::CmdAbort(s)) | Err(Flow::ArithAbort(s)) | Err(Flow::IntArith(s)) => s,
                    Err(_) => 0,
                };
                // the stage is a subshell: an EXIT trap set inside it runs when it ends
                sub.status = st;
                let st = sub.run_exit_trap(&mut io2).unwrap_or(st);
                crate::shell::flush_out();
                sub.finish_procsub_jobs(&mut io2);
                // and so do the `>(cmd)` it still has (an `exec >(…)` in it)
                crate::shell::run_outsubs_since(0, true);
                crate::builtins::settle_read_window();
                crate::shell::flush_out();
                drop(io2);
                st
            })));
        }
        drop(next_in);
        let mut statuses = vec![];
        for h in handles {
            statuses.push(match h {
                StageWait::Thread(jh) => jh.join().unwrap_or(1),
            });
        }
        if let Some(s) = last_here {
            statuses.push(s);
        }
        let st = if self.opts.pipefail {
            statuses.iter().rev().find(|&&s| s != 0).copied().unwrap_or(0)
        } else {
            *statuses.last().unwrap_or(&0)
        };
        (st, statuses, last_flow)
    }

    pub(super) fn run_command(&mut self, cmd: &Command, io: &mut Io) -> R<i32> {
        self.run_stage(cmd, io).map(|(st, _)| st)
    }

    /// A group forwards the status of its last list, whose ERR / -e rules have
    /// already run. A failure opening the group's redirects is a new error.
    pub(super) fn run_stage(&mut self, cmd: &Command, io: &mut Io) -> R<(i32, bool)> {
        crate::jobs::pause_checkpoint();
        if let Some(sig) = crate::jobs::cancelled() {
            return Err(Flow::Exit(128 + sig));
        }
        if crate::proc::has_pending_signal() {
            self.check_pending_signals(io)?;
        }
        if PIPE_BROKEN.with(|b| b.get()) {
            return Err(Flow::Exit(141));
        }
        // `>(cmd)` expanded while this command runs: cmd reads the file once the command is done
        let mark = outsub_mark();
        let pipe_outsub_mark = self.rare.as_deref().map_or(0, |r| r.pipe_outsubs.len());
        let mut handled = false;
        let r = match cmd {
            Command::Simple(sc) => {
                let prev_bep = std::mem::replace(&mut self.bare_exec_persisted, false);
                let res = self.run_simple(sc, io);
                let persisted = std::mem::replace(&mut self.bare_exec_persisted, prev_bep);
                if persisted {
                    persist_outsubs_since(mark);
                    if let Some(rare) = self.rare.as_deref_mut() {
                        if rare.pipe_outsubs.len() > pipe_outsub_mark {
                            rare.pipe_outsubs.truncate(pipe_outsub_mark);
                        }
                    }
                } else {
                    run_outsubs_since(mark, false);
                    self.reap_pipe_outsubs_since(pipe_outsub_mark);
                }
                res
            }
            Command::FuncDef(name, body, src) => {
                if self.funcs.get(name).is_some_and(|e| e.readonly) {
                    self.errf(io, format_args!("{}: readonly function", name));
                    return Ok((1, false));
                }
                let def_source = Arc::from(self.current_source());
                let exported = self.funcs.get(name).is_some_and(|e| e.exported);
                self.funcs.insert(
                    name.clone(),
                    Arc::new(FuncEntry {
                        name: Arc::from(name.as_str()),
                        body: body.clone(),
                        src: src.clone(),
                        def_source,
                        exported,
                        readonly: false,
                    }),
                );
                Ok(0)
            }
            Command::Compound(Compound::Subshell(p, line), redirs) => {
                let mut sub = self.subshell_clone();
                sub.paren_sub = true;
                self.line = *line;
                sub.line = *line;
                let mut sub_io = io.clone();
                let res = match sub.apply_redirs_in_place(redirs, &mut sub_io, None) {
                    Ok(()) => {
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
                    Err(e) => self.redir_errmsg(io, e),
                };
                // a subshell's own `exec >(…)` ends with it
                run_outsubs_since(mark, true);
                self.reap_pipe_outsubs_since(pipe_outsub_mark);
                res
            }
            Command::Compound(c, redirs) => {
                let redir_mark = match self.apply_temp_redirs(redirs, io) {
                    Ok(m) => m,
                    Err(e) => return self.redir_errmsg(io, e).map(|s| (s, false)),
                };
                handled = matches!(c, Compound::Brace(_) | Compound::If(..) | Compound::While(..)
                    | Compound::For(..) | Compound::ArithFor(..) | Compound::Case(..));
                let mut r = self.run_compound(c, io);
                if !redirs.is_empty()
                    && self.in_file_top
                    && self.subshell == 0
                    && matches!(c, Compound::Brace(_))
                    && self.opts.errexit
                    && self.traps.contains_key("EXIT")
                {
                    if let Err(Flow::Exit(s)) = r {
                        self.status = s;
                        if let Some(code) = self.run_exit_trap(io) {
                            r = Err(Flow::Exit(code));
                        }
                    }
                }
                self.restore_temp_redirs(redir_mark, io);
                run_outsubs_since(mark, false);
                self.reap_pipe_outsubs_since(pipe_outsub_mark);
                r
            }
        };
        r.map(|st| (st, handled))
    }

    #[cold]
    #[inline(never)]
    pub(super) fn reap_pipe_outsubs_since(&mut self, mark: usize) {
        let pids: Vec<u32> = match self.rare.as_deref_mut() {
            Some(r) if r.pipe_outsubs.len() > mark => r.pipe_outsubs.drain(mark..).collect(),
            _ => return,
        };
        // Flush OUT_BUF first so any buffered output reaches the pipe and OUT_BUF releases its
        // clone of the pipe write end before joining the consumer thread.
        flush_out();
        for pid in pids {
            if let Some(idx) = self.jobs.list.iter().position(|e| e.pid == pid) {
                self.jobs.reap(idx);
            }
        }
    }

    pub(super) fn run_coproc(&mut self, name: &str, cmd: &Arc<Command>, io: &mut Io) -> R<i32> {
        let pid_var = format!("{name}_PID");
        for var in [name, &pid_var] {
            if self.lookup(var).is_some_and(|v| v.readonly) {
                self.err_kv2(io, "coproc", &var, "readonly variable");
                return Ok(1);
            }
        }
        let ((read, child_out), (child_in, write)) = match make_pipe().and_then(|a| make_pipe().map(|b| (a, b))) {
            Ok(pipes) => pipes,
            Err(e) => return self.redir_errmsg(io, RedirErr::Msg(format!("coproc: {}", io_err_text(&e)))),
        };
        flush_out();
        builtins::hand_off(io);
        let mut sub = self.subshell_clone();
        let pid = sub.bashpid;
        let mut worker_io = io.clone();
        if let Some(r) = self.rare.as_deref() {
            for old in r.coprocs.values() { old.close(&mut worker_io); }
        }
        worker_io.set_fd(0, Some(Arc::new(child_in)));
        worker_io.set_fd(1, Some(Arc::new(child_out)));
        let job = Arc::new(crate::jobs::JobCtl::default());
        let worker = Arc::clone(&job);
        let cmd = Arc::clone(cmd);
        let handle = match std::thread::Builder::new().spawn(move || {
            crate::jobs::set_current(Some(worker));
            if let Some(input) = worker_io.get_fd(0) { builtins::register_owned(input); }
            let _um = crate::umask::scope(sub.umask);
            let st = match sub.run_stage(&cmd, &mut worker_io) {
                Ok((s, _)) | Err(Flow::Exit(s) | Flow::Return(s) | Flow::CmdAbort(s) | Flow::ArithAbort(s) | Flow::IntArith(s)) => s,
                Err(_) => 0,
            };
            sub.status = st;
            let st = sub.run_exit_trap(&mut worker_io).unwrap_or(st);
            sub.finish_procsub_jobs(&mut worker_io);
            run_outsubs_since(0, true);
            flush_out();
            st
        }) {
            Ok(handle) => handle,
            Err(e) => return self.redir_errmsg(io, RedirErr::Msg(format!("coproc: {}", io_err_text(&e)))),
        };
        self.jobs.add(pid, crate::jobs::Kind::Thread(Some(handle)), job, format!("coproc {name}"));
        self.last_bg = Some(pid);

        if let Some(old) = self.rare.get_or_insert_with(Default::default).coprocs.remove(name) {
            old.close(io);
        }
        let read = Arc::new(read);
        let write = Arc::new(write);
        builtins::register_owned(&read);
        let rfd = io.alloc_fd();
        io.set_fd(rfd, Some(Arc::clone(&read)));
        let wfd = io.alloc_fd();
        io.set_fd(wfd, Some(Arc::clone(&write)));
        let ends = [(rfd, Arc::downgrade(&read)), (wfd, Arc::downgrade(&write))];
        if let Err(err) = self.set_array(name, vec![rfd.to_string(), wfd.to_string()])
            .and_then(|_| self.set_var_int(&pid_var, pid as i64))
        {
            CoprocFds { pid, ends }.close(io);
            self.err_kv(io, "coproc", &err);
            return Ok(1);
        }
        self.rare.get_or_insert_with(Default::default).coprocs.insert(name.into(), CoprocFds { pid, ends });
        Ok(0)
    }

    pub(crate) fn close_coprocs_after_wait(&mut self, io: &mut Io, pid: Option<u32>) {
        let Some(rare) = self.rare.as_deref_mut() else { return };
        let mut ended = Vec::new();
        rare.coprocs.retain(|name, fds| {
            if pid.is_none_or(|p| p == fds.pid) {
                fds.close(io);
                ended.push((name.clone(), fds.pid));
                false
            } else {
                true
            }
        });
        for (name, pid) in ended {
            let pid_var = format!("{name}_PID");
            if self.get_str(&pid_var).is_some_and(|value| value.parse::<u32>() == Ok(pid)) {
                let _ = self.unset_var(&pid_var);
                let _ = self.unset_var(&name);
            }
        }
    }

    pub(super) fn run_select(&mut self, var: &str, items: &Option<Vec<Word>>, body: &Program, io: &mut Io) -> R<i32> {
        if !crate::parser::is_name(var) {
            self.err_kv2(io, "select", &var, "not a valid identifier");
            return Ok(1);
        }
        let values = match items {
            Some(words) => self.expand_words(words, io)?,
            None => self.pos.clone(),
        };
        if values.is_empty() { return Ok(0); }
        let digits = values.len().to_string().len();
        let mut menu = String::new();
        use std::fmt::Write as _;
        for (i, value) in values.iter().enumerate() {
            let _ = writeln!(menu, "{:>digits$}) {value}", i + 1);
        }
        self.loop_depth += 1;
        let result = (|| {
            let mut menu_needed = true;
            loop {
                if menu_needed { io.err(&menu); }
                io.err(&self.get_str("PS3").unwrap_or_else(|| "#? ".into()));
                if builtins::read_fast(self, &["-r", "REPLY"], Some(""), io)? != 0 {
                    io.out("\n");
                    return Ok(1);
                }
                let reply = self.get_str("REPLY").unwrap_or_default();
                menu_needed = reply.is_empty();
                if menu_needed { continue; }
                let value = reply.trim().parse::<usize>().ok().and_then(|n| n.checked_sub(1))
                    .and_then(|i| values.get(i)).cloned().unwrap_or_default();
                if let Err(e) = self.set_var_str(var, &value) {
                    self.err_kv(io, "select", &e);
                    return Ok(1);
                }
                match self.run_program(body, io) {
                    Ok(_) | Err(Flow::Continue(1)) => {}
                    Err(Flow::Break(1)) => return Ok(0),
                    Err(Flow::BreakErr(1)) => return Ok(1),
                    Err(Flow::Break(n)) => return Err(Flow::Break(n - 1)),
                    Err(Flow::BreakErr(n)) => return Err(Flow::BreakErr(n - 1)),
                    Err(Flow::Continue(n)) => return Err(Flow::Continue(n - 1)),
                    Err(e) => return Err(e),
                }
            }
        })();
        self.loop_depth -= 1;
        result
    }

    pub(super) fn start_pipe_procsub(&mut self, prog: &Arc<Program>, input: bool, io: &Io,
                          foreground: Option<Arc<std::sync::atomic::AtomicBool>>) -> Result<(Fd, u32), RedirErr> {
        let (rd, wr) = make_pipe().map_err(|e| RedirErr::Msg(format!("pipe: {}", io_err_text(&e))))?;
        flush_out();
        builtins::hand_off(io);
        let mut sub = self.subshell_clone();
        sub.jobs.inherit(&self.jobs);
        sub.paren_sub = true;
        sub.opts.errexit &= sub.opts.inherit_errexit;
        let mut worker_io = io.clone();
        let endpoint = if input {
            worker_io.set_fd(1, Some(Arc::new(wr)));
            let reader = Arc::new(rd);
            builtins::register_owned(&reader);
            reader
        } else {
            let reader = Arc::new(rd);
            // Ownership is registered by the reader thread below.
            worker_io.set_fd(0, Some(reader));
            Arc::new(wr)
        };
        let prog = Arc::clone(prog);
        let pid = crate::jobs::synthetic_id();
        let ctl = Arc::new(crate::jobs::JobCtl { foreground, ..Default::default() });
        let ctl2 = Arc::clone(&ctl);
        let handle = std::thread::Builder::new().spawn(move || {
            crate::jobs::set_current(Some(ctl2));
            if !input {
                if let Some(rd) = worker_io.get_fd(0) { builtins::register_owned(rd); }
            }
            let _um = crate::umask::scope(sub.umask);
            let mark = outsub_mark();
            let st = match sub.run_program(&prog, &mut worker_io) {
                Ok(s) | Err(Flow::Exit(s) | Flow::Return(s) | Flow::CmdAbort(s) | Flow::ArithAbort(s) | Flow::IntArith(s)) => s,
                Err(_) => 0,
            };
            sub.status = st;
            let st = sub.run_exit_trap(&mut worker_io).unwrap_or(st);
            sub.finish_procsub_jobs(&mut worker_io);
            run_outsubs_since(mark, true);
            flush_out();
            st
        }).map_err(|e| RedirErr::Msg(format!("process substitution: {}", io_err_text(&e))))?;
        self.jobs.add_procsub(pid, crate::jobs::Kind::Thread(Some(handle)), ctl, input);
        self.last_bg = Some(pid);
        Ok((endpoint, pid))
    }

    /// Close shell-owned descriptors and wait for any pending process-substitution jobs
    /// before shell/subshell exit so `exec > >(cmd)` drains completely.
    pub fn finish_procsub_jobs(&mut self, io: &mut Io) {
        flush_out();
        *io = Io::default();
        if let Some(r) = self.rare.as_deref_mut() {
            r.temp_saved.clear();
            r.pipe_outsubs.clear();
        }
        loop {
            let Some(idx) = self.jobs.list.iter().position(|e| e.procsub) else {
                break;
            };
            if self.jobs.list[idx].procsub_input && !self.jobs.list[idx].poll() {
                // The reader may have finished long before its producer. An unbounded
                // join here would stall head and even a subshell closing its own stdin.
                let entry = self.jobs.list.remove(idx);
                crate::jobs::signal_entry(&entry, 15);
            } else {
                self.jobs.reap(idx);
            }
        }
    }

}
