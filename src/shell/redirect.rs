use super::*;

impl Shell {
    // ------------------------------------------------------------ execution

    #[inline]
    pub fn temp_saved_mark(&self) -> usize {
        self.rare.as_deref().map_or(0, |r| r.temp_saved.len())
    }

    #[inline]
    pub fn apply_temp_redirs(&mut self, redirs: &[Redir], io: &mut Io) -> Result<usize, RedirErr> {
        let mark = self.temp_saved_mark();
        if !redirs.is_empty() {
            self.apply_redirs_in_place(redirs, io, Some(mark))?;
        }
        Ok(mark)
    }

    pub fn restore_temp_redirs(&mut self, mark: usize, io: &mut Io) {
        let Some(r) = self.rare.as_deref_mut() else { return };
        if r.temp_saved.len() <= mark {
            return;
        }
        flush_out();
        for (fd, prev) in r.temp_saved.drain(mark..).rev() {
            io.set_fd(fd, prev);
        }
    }

}
impl Shell {
    // ---------------------------------------------------------- redirections

    pub fn apply_redirs(&mut self, redirs: &[Redir], io: &Io) -> Result<Io, RedirErr> {
        let mut out = io.clone();
        self.apply_redirs_in_place(redirs, &mut out, None)?;
        Ok(out)
    }

    #[inline]
    fn save_fd_once(&mut self, mark: Option<usize>, io: &Io, fd: usize) {
        let Some(m) = mark else { return };
        let saved = &mut self.rare.get_or_insert_with(Default::default).temp_saved;
        if !saved[m..].iter().any(|(k, _)| *k == fd) {
            saved.push((fd, io.get_fd(fd).cloned()));
        }
    }

    pub fn apply_redirs_in_place(&mut self, redirs: &[Redir], io: &mut Io, save_mark: Option<usize>) -> Result<(), RedirErr> {
        if redirs.is_empty() {
            return Ok(());
        }
        flush_out();
        let mut allocated_untracked: Vec<usize> = Vec::new();
        let res: Result<(), RedirErr> = (|| {
        for r in redirs {
            if matches!(r.op, RedirOp::HereDoc | RedirOp::HereString) {
                let fd = if r.fd_var.is_some() {
                    io.alloc_fd()
                } else {
                    let n = r.fd.unwrap_or(0) as usize;
                    if n > 1023 {
                        return Err(RedirErr::Msg(format!("{}: bad file descriptor", n)));
                    }
                    n
                };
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
                // Small heredocs/herestrings fit directly inside the pipe's kernel buffer
                // without spawning an OS writer thread (eliminates thread-creation overhead).
                const INLINE_LIMIT: usize = if cfg!(windows) { 64 * 1024 } else { 4096 };
                let pipe_cap = if bytes.len() <= INLINE_LIMIT {
                    (bytes.len().max(4096) as u32).min(64 * 1024)
                } else {
                    256 * 1024
                };
                let (rd, mut wr) = make_pipe_sized(pipe_cap).map_err(|e| RedirErr::Msg(e.to_string()))?;
                if bytes.len() <= INLINE_LIMIT {
                    let _ = wr.write_all(&bytes);
                    drop(wr);
                } else {
                    let owned = bytes.into_owned();
                    std::thread::spawn(move || {
                        let _ = wr.write_all(&owned);
                    });
                }
                let rd = Arc::new(rd);
                builtins::register_owned(&rd);
                if r.fd_var.is_none() || self.opts.varredir_close {
                    self.save_fd_once(save_mark, io, fd);
                } else {
                    allocated_untracked.push(fd);
                }
                io.set_fd(fd, Some(rd));
                if let Some(var) = &r.fd_var {
                    if let Err(e) = self.set_fd_var(var, fd.to_string(), io) {
                        io.set_fd(fd, None);
                        return Err(e);
                    }
                }
                continue;
            }
            let mut fd = if r.fd_var.is_none() {
                let default_fd = match r.op {
                    RedirOp::In | RedirOp::InOut | RedirOp::DupIn => 0,
                    _ => 1,
                };
                let n = r.fd.unwrap_or(default_fd) as usize;
                if n > 1023 {
                    return Err(RedirErr::Msg(format!("{}: bad file descriptor", n)));
                }
                n
            } else {
                0
            };
            // Live streaming pipe for `< <(cmd)` input redirection: avoids blocking until EOF
            // into a temp file, enabling `read -t` timeout (rc=142) and streaming pipelines.
            if r.op == RedirOp::In {
                if let [WordPart::ProcSub(prog, true)] = r.target.parts.as_slice() {
                    if r.fd_var.is_some() {
                        fd = io.alloc_fd();
                    }
                    let (rd, _) = self.start_pipe_procsub(prog, true, io, None)?;
                    if r.fd_var.is_none() || self.opts.varredir_close {
                        self.save_fd_once(save_mark, io, fd);
                    } else {
                        allocated_untracked.push(fd);
                    }
                    io.set_fd(fd, Some(rd));
                    if let Some(var) = &r.fd_var {
                        if let Err(e) = self.set_fd_var(var, fd.to_string(), io) {
                            io.set_fd(fd, None);
                            return Err(e);
                        }
                    }
                    continue;
                }
            }
            // Live streaming pipe for `> >(cmd)` / `N> >(cmd)` output process substitution:
            // connects fd directly to a live consumer job so `exec 4> >(cmd); ...; exec 4>&-; wait $!`
            // streams in real time and returns the consumer's exit status via `wait $!`.
            if matches!(r.op, RedirOp::Out | RedirOp::Clobber | RedirOp::Append) {
                if let [WordPart::ProcSub(prog, false)] = r.target.parts.as_slice() {
                    if r.fd_var.is_some() {
                        fd = io.alloc_fd();
                    }
                    let (wr, pid) = self.start_pipe_procsub(prog, false, io, None)?;
                    if r.fd_var.is_none() || self.opts.varredir_close {
                        self.rare.get_or_insert_with(Default::default).pipe_outsubs.push(pid);
                        self.save_fd_once(save_mark, io, fd);
                    } else {
                        allocated_untracked.push(fd);
                    }
                    io.set_fd(fd, Some(wr));
                    if let Some(var) = &r.fd_var {
                        if let Err(e) = self.set_fd_var(var, fd.to_string(), io) {
                            io.set_fd(fd, None);
                            return Err(e);
                        }
                    }
                    continue;
                }
            }
            let target = self.expand_redirect(&r.target, io)?;
            if let Some(var) = &r.fd_var {
                if matches!(r.op, RedirOp::DupOut | RedirOp::DupIn) && target == "-" {
                    let Some(n) = self.get_fd_var(var, io)?.and_then(|s| s.parse::<usize>().ok()) else {
                        return Err(RedirErr::Msg(err_bad_fd(var)));
                    };
                    self.save_fd_once(save_mark, io, n);
                    io.set_fd(n, None);
                    continue;
                }
                fd = io.alloc_fd();
            }
            match r.op {
                RedirOp::DupOut | RedirOp::DupIn => {
                    if target == "-" {
                        self.save_fd_once(save_mark, io, fd);
                        io.set_fd(fd, None);
                    } else if let Ok(n) = target.trim_end_matches('-').parse::<usize>() {
                        let Some(f) = io.get_fd(n).cloned() else {
                            return Err(RedirErr::Msg(err_bad_fd(&target)));
                        };
                        let dst_was_open = io.get_fd(fd).is_some();
                        if r.fd_var.is_none() || self.opts.varredir_close {
                            self.save_fd_once(save_mark, io, fd);
                        } else {
                            allocated_untracked.push(fd);
                        }
                        io.set_fd(fd, Some(f));
                        if target.ends_with('-') {
                            if dst_was_open {
                                self.save_fd_once(save_mark, io, n);
                            }
                            io.set_fd(n, None);
                        }
                    } else if r.op == RedirOp::DupOut && r.fd.is_none() && r.fd_var.is_none() {
                        // >&file  == &>file
                        let f = self.open_out(&target, false, false, io)?;
                        self.save_fd_once(save_mark, io, 1);
                        self.save_fd_once(save_mark, io, 2);
                        io.fds[1] = Some(f.clone());
                        io.fds[2] = Some(f);
                    } else {
                        return Err(RedirErr::Msg(format!("{}: ambiguous redirect", target)));
                    }
                }
                RedirOp::In if dev_special_enabled() && dev_kind(&target).is_some() => {
                    let f = dev_pipe(dev_kind(&target).unwrap()).ok_or_else(|| RedirErr::Msg(format!("{}: cannot open", target)))?;
                    if r.fd_var.is_none() || self.opts.varredir_close {
                        self.save_fd_once(save_mark, io, fd);
                    } else {
                        allocated_untracked.push(fd);
                    }
                    io.set_fd(fd, Some(f));
                }
                RedirOp::In if dev_std_fd(&target).is_some() => {
                    // `< /dev/stdin`, `< /dev/fd/3`: the shell's current descriptor (bash on
                    // Linux opens /proc/self/fd/N, Git Bash emulates it)
                    let n = dev_std_fd(&target).unwrap();
                    match io.get_fd(n).cloned() {
                        Some(f) => {
                            if r.fd_var.is_none() || self.opts.varredir_close {
                                self.save_fd_once(save_mark, io, fd);
                            } else {
                                allocated_untracked.push(fd);
                            }
                            io.set_fd(fd, Some(f));
                        }
                        None => return Err(RedirErr::Msg(err_bad_fd(&target))),
                    }
                }
                RedirOp::In => {
                    let p = path::resolve_checked(&self.cwd, &target).map_err(|e| err_target_io(&target, &e))?;
                    let f = File::open(&p).map_err(|e| err_target_io(&target, &e))?;
                    let f = Arc::new(f);
                    builtins::register_owned(&f);
                    if r.fd_var.is_none() || self.opts.varredir_close {
                        self.save_fd_once(save_mark, io, fd);
                    } else {
                        allocated_untracked.push(fd);
                    }
                    io.set_fd(fd, Some(f));
                }
                RedirOp::InOut => {
                    builtins::note_write_open();
                    let p = path::resolve_checked(&self.cwd, &target).map_err(|e| err_target_io(&target, &e))?;
                    let mut oo = std::fs::OpenOptions::new();
                    oo.read(true).write(true).create(true).truncate(false);
                    let f = crate::umask::open_create(&p, &oo)
                        .map_err(|e| err_target_io(&target, &e))?;
                    if r.fd_var.is_none() || self.opts.varredir_close {
                        self.save_fd_once(save_mark, io, fd);
                    } else {
                        allocated_untracked.push(fd);
                    }
                    io.set_fd(fd, Some(Arc::new(f)));
                }
                RedirOp::Out | RedirOp::Clobber | RedirOp::Append => {
                    let f = self.open_out(&target, r.op == RedirOp::Append, r.op == RedirOp::Clobber, io)?;
                    if r.fd_var.is_none() || self.opts.varredir_close {
                        self.save_fd_once(save_mark, io, fd);
                    } else {
                        allocated_untracked.push(fd);
                    }
                    io.set_fd(fd, Some(f));
                }
                RedirOp::AndOut | RedirOp::AndAppend => {
                    let f = self.open_out(&target, r.op == RedirOp::AndAppend, false, io)?;
                    self.save_fd_once(save_mark, io, 1);
                    self.save_fd_once(save_mark, io, 2);
                    io.fds[1] = Some(f.clone());
                    io.fds[2] = Some(f);
                }
                _ => {}
            }
            if let Some(var) = &r.fd_var {
                if let Err(e) = self.set_fd_var(var, fd.to_string(), io) {
                    io.set_fd(fd, None);
                    return Err(e);
                }
            }
        }
        Ok(())
        })();
        match res {
            Ok(()) => Ok(()),
            Err(RedirErr::Msg(m)) => {
                let err_fd2 = io.fds[2].clone();
                if let Some(m_idx) = save_mark {
                    self.restore_temp_redirs(m_idx, io);
                }
                for ufd in allocated_untracked {
                    io.set_fd(ufd, None);
                }
                Err(RedirErr::MsgAt(m, err_fd2))
            }
            Err(e) => {
                if let Some(m_idx) = save_mark {
                    self.restore_temp_redirs(m_idx, io);
                }
                for ufd in allocated_untracked {
                    io.set_fd(ufd, None);
                }
                Err(e)
            }
        }
    }

    fn set_fd_var(&mut self, var: &str, val: String, io: &Io) -> Result<(), RedirErr> {
        if !var.contains('[') {
            return self.set_var(var, val).map_err(RedirErr::Msg);
        }
        match self.elem_target(var, io) {
            Ok(Ok(crate::expand::ElemTarget::Var(n))) => self.set_var(&n, val).map_err(RedirErr::Msg),
            Ok(Ok(crate::expand::ElemTarget::Elem(n, k, i))) => self.set_elem(&n, &k, i, val).map_err(RedirErr::Msg),
            Ok(Ok(crate::expand::ElemTarget::All)) => Err(RedirErr::Msg(format!("{}: bad array subscript", var))),
            Ok(Err(crate::expand::TargetErr::Invalid)) => Err(RedirErr::Msg(format!("`{}': not a valid identifier", var))),
            Ok(Err(crate::expand::TargetErr::BadSub)) => Err(RedirErr::Msg(String::new())),
            Err(f) => Err(RedirErr::Flow(f)),
        }
    }

    fn get_fd_var(&mut self, var: &str, io: &Io) -> Result<Option<String>, RedirErr> {
        if !var.contains('[') {
            return Ok(self.get_str(var));
        }
        match self.elem_target(var, io) {
            Ok(Ok(crate::expand::ElemTarget::Var(n))) => Ok(self.get_str(&n)),
            Ok(Ok(crate::expand::ElemTarget::Elem(n, k, i))) => Ok(self.get_elem(&n, &k, i)),
            Ok(_) => Ok(None),
            Err(f) => Err(RedirErr::Flow(f)),
        }
    }

    /// Open an output redirection target. `/dev/stdout`, `/dev/stderr` and `/dev/fd/N` are the
    /// shell's *current* descriptors (`cur`), as with bash: `{ echo x >/dev/stdout; } >f` writes
    /// to f, and `x=$(echo y >/dev/stdout)` captures y. (Before 1.0.3 they were the descriptors
    /// flash-sh was started with, so such output escaped redirections and `$(…)`.)
    fn open_out(&self, target: &str, append: bool, clobber: bool, cur: &Io) -> Result<Fd, String> {
        builtins::note_write_open();
        if let Some(n) = dev_std_fd(target) {
            return cur.get_fd(n).cloned().ok_or_else(|| err_bad_fd(target));
        }
        let p = path::resolve_checked(&self.cwd, target).map_err(|e| err_target_io(target, &e))?;
        let mut oo = std::fs::OpenOptions::new();
        if self.opts.noclobber && !append && !clobber {
            let exists = || format!("{}: cannot overwrite existing file", target);
            oo.write(true);
            // Windows NUL has no file metadata.
            #[cfg(windows)]
            if p.as_os_str().eq_ignore_ascii_case("NUL") {
                return oo.open(&p).map(Arc::new).map_err(|e| err_target_io(target, &e));
            }
            // Devices and FIFOs remain writable. Never truncate on this path,
            // even if the name changes between metadata() and open().
            match p.metadata() {
                Ok(meta) if meta.is_file() => return Err(exists()),
                Ok(_) => {
                    let file = oo.open(&p).map_err(|e| err_target_io(target, &e))?;
                    if file.metadata().map_err(|e| err_target_io(target, &e))?.is_file() {
                        return Err(exists());
                    }
                    return Ok(Arc::new(file));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(err_target_io(target, &e)),
            }
            oo.create_new(true);
            return crate::umask::open_create(&p, &oo).map(Arc::new).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists { exists() } else { err_target_io(target, &e) }
            });
        }
        oo.write(true).create(true);
        if append {
            oo.append(true);
        } else {
            oo.truncate(true);
        }
        crate::umask::open_create(&p, &oo).map(Arc::new).map_err(|e| err_target_io(target, &e))
    }

}
