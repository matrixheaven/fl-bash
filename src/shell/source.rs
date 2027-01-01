use super::*;

impl Shell {
    pub fn run_program(&mut self, prog: &Program, io: &mut Io) -> R<i32> {
        let mut st = self.status;
        for item in &prog.items {
            if item.background {
                st = self.run_background(&item.cmd, io);
            } else {
                st = self.run_andor(&item.cmd, io)?;
            }
            self.status = st;
        }
        Ok(st)
    }

    pub fn aliases_for_parser(&self) -> Option<HashMap<String, String>> {
        if !self.opts.expand_aliases {
            return None;
        }
        let r = self.rare.as_deref()?;
        if r.aliases.is_empty() {
            None
        } else {
            Some(r.aliases.clone())
        }
    }

    pub(crate) fn run_top_line(
        &mut self,
        items: &[ListItem],
        io: &mut Io,
        file_top: bool,
        st: &mut i32,
    ) -> R<()> {
        for item in items {
            if self.opts.noexec {
                break;
            }
            let res = if item.background {
                Ok(self.run_background(&item.cmd, io))
            } else {
                self.run_andor(&item.cmd, io)
            };
            match res {
                Ok(s) => {
                    *st = s;
                    self.status = s;
                }
                Err(Flow::CmdAbort(s)) => {
                    *st = s;
                    self.status = s;
                    if (!self.opts.interactive || self.subshell > 0) && (self.opts.errexit || self.opts.posix) {
                        return Err(Flow::Exit(s));
                    }
                    break;
                }
                Err(Flow::ArithAbort(s)) => {
                    *st = s;
                    self.status = s;
                    if self.opts.posix {
                        return Err(Flow::Exit(self.fatal_status()));
                    }
                    break;
                }
                Err(Flow::IntArith(s)) if file_top => {
                    *st = s;
                    self.status = s;
                    break;
                }
                Err(Flow::IntArith(s)) => return Err(Flow::Exit(s)),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub(crate) fn emit_parse_warnings(&mut self, warnings: Vec<(usize, String)>, io: &Io) {
        for (wline, wmsg) in warnings {
            let saved = self.line;
            self.line = wline;
            self.errmsg(io, &wmsg);
            self.line = saved;
        }
    }

    fn trace_input_line(io: &Io, line: &str) {
        let had_lf = line.ends_with('\n');
        if path::IS_WIN {
            if let Some(line) = line.strip_suffix("\r\n") {
                io.errf(format_args!("{line}\n"));
                return;
            }
        }
        if had_lf { io.err(line); }
        else { io.errf(format_args!("{line}\n")); }
    }

    /// Incrementally parse and execute one logical line at a time (Bash's parse-then-execute
    /// top-level loop), supporting `grammar/parse-incremental`, `alias`, and mid-script `set -n`.
    pub fn run_source_incremental(
        &mut self,
        src: &str,
        io: &mut Io,
        file_top: bool,
        exit_on_syntax: bool,
        err_prefix: Option<&str>,
    ) -> R<i32> {
        if self.opts.noexec && !self.opts.verbose {
            return match crate::parser::parse_script_with_warnings(src) {
                Ok((_, warnings)) => {
                    self.emit_parse_warnings(warnings, io);
                    Ok(0)
                }
                Err(e) => {
                    if let Some(pref) = err_prefix.filter(|_| !self.opts.shopt_enabled("gnu_errfmt")) {
                        self.errf(io, format_args!("{}: line {}: {}", pref, e.line, e.msg));
                    } else {
                        let saved = self.line;
                        self.line = e.line;
                        self.errmsg(io, &e.msg);
                        self.line = saved;
                    }
                    if exit_on_syntax { Err(Flow::Exit(2)) } else { Ok(2) }
                }
            };
        }
        let prev_file_top = self.in_file_top;
        if file_top {
            self.in_file_top = true;
        }
        let mut st = self.status;
        let mut ran_any = false;
        let mut parser = crate::parser::Parser::new(src);
        let mut trace_lines = None;
        let out: R<i32> = (|| {
            loop {
                parser.set_aliases(self.aliases_for_parser());
                parser.set_keyword_assignments(self.opts.keyword);
                parser.comments = self.opts.comments_enabled();
                parser.keep_empty_lines = self.opts.onecmd && file_top && self.source_depth == 0;
                let before = self.opts.verbose.then(|| parser.source_line());
                let parsed = parser.parse_next_line();
                if let Some(before) = before {
                    let (lines, next) = trace_lines.get_or_insert_with(|| (src.split_inclusive('\n'), 1));
                    for _ in *next..before { let _ = lines.next(); }
                    let after = parser.source_line().max(before + usize::from(parsed.is_err()));
                    for line in lines.by_ref().take(after.saturating_sub(before)) { Self::trace_input_line(io, line); }
                    *next = after;
                }
                match parsed {
                    Ok(Some(items)) => {
                        let warns = parser.take_warnings();
                        if !warns.is_empty() {
                            self.emit_parse_warnings(warns, io);
                        }
                        if !self.opts.noexec {
                            if !items.is_empty() {
                                ran_any = true;
                            }
                            self.run_top_line(&items, io, file_top, &mut st)?;
                            if self.opts.onecmd && file_top && self.source_depth == 0 {
                                break;
                            }
                        }
                    }
                    Ok(None) => {
                        let warns = parser.take_warnings();
                        if !warns.is_empty() {
                            self.emit_parse_warnings(warns, io);
                        }
                        break;
                    }
                    Err(e) => {
                        let warns = parser.take_warnings();
                        if !warns.is_empty() {
                            self.emit_parse_warnings(warns, io);
                        }
                        if let Some(pref) = err_prefix.filter(|_| !self.opts.shopt_enabled("gnu_errfmt")) {
                            if pref == "eval" {
                                self.err_kv(io, "eval", &e.msg);
                            } else {
                                self.errf(io, format_args!("{}: line {}: {}", pref, e.line, e.msg));
                            }
                        } else {
                            let saved = self.line;
                            self.line = e.line;
                            self.errmsg(io, &e.msg);
                            self.line = saved;
                        }
                        return if exit_on_syntax { Err(Flow::Exit(2)) } else { Ok(2) };
                    }
                }
            }
            if !ran_any {
                self.status = 0;
                Ok(0)
            } else {
                Ok(st)
            }
        })();
        self.in_file_top = prev_file_top;
        out
    }

    /// Read and execute commands line-by-line from stdin (`-s` / bare `flash-sh`), leaving
    /// unread stdin lines available to commands like `read` executed by the script.
    pub fn run_stdin_stream(&mut self, io: &mut Io) -> R<i32> {
        let prev_file_top = self.in_file_top;
        self.in_file_top = true;
        let mut st = self.status;
        let mut pending = String::new();
        let mut start_line = 1usize;
        let mut first_line = true;
        let out: R<i32> = (|| {
            loop {
                crate::builtins::note_other_reader();
                let line_opt = read_one_stdin_line(io);
                let eof = match line_opt {
                    Some(mut raw) => {
                        if first_line && (raw.starts_with(&[0xff, 0xfe]) || raw.starts_with(&[0xfe, 0xff])) {
                            while let Some(line) = read_one_stdin_line(io) { raw.extend(line); }
                            match script_text(raw) {
                                Ok(text) => return self.run_source_incremental(&text, io, true, false, None),
                                Err(msg) => { self.errmsg(io, msg); return Ok(126); }
                            }
                        }
                        let mut s = encode_raw_vec(raw);
                        if first_line {
                            first_line = false;
                            if let Some(rest) = s.strip_prefix('\u{feff}') {
                                s = rest.to_owned();
                            }
                        }
                        if self.opts.verbose { Self::trace_input_line(io, &s); }
                        pending.push_str(&s);
                        false
                    }
                    None => true,
                };
                if pending.is_empty() {
                    if eof {
                        break;
                    }
                    continue;
                }
                let mut parser = crate::parser::Parser::new_with_line(&pending, start_line);
                parser.set_aliases(self.aliases_for_parser());
                parser.set_keyword_assignments(self.opts.keyword);
                parser.comments = self.opts.comments_enabled();
                parser.keep_empty_lines = self.opts.onecmd;
                parser.set_eof_is_incomplete(!eof);
                let mut parsed_items: Vec<Vec<ListItem>> = vec![];
                let mut err_opt: Option<crate::parser::ParseError> = None;
                loop {
                    match parser.parse_next_line() {
                        Ok(Some(items)) => parsed_items.push(items),
                        Ok(None) => break,
                        Err(e) => {
                            err_opt = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = err_opt {
                    if !eof && e.incomplete {
                        continue;
                    }
                    let warns = parser.take_warnings();
                    if !warns.is_empty() {
                        self.emit_parse_warnings(warns, io);
                    }
                    let saved = self.line;
                    self.line = e.line;
                    self.errmsg(io, &e.msg);
                    self.line = saved;
                    return Err(Flow::Exit(2));
                }
                let warns = parser.take_warnings();
                if !warns.is_empty() {
                    self.emit_parse_warnings(warns, io);
                }
                start_line += pending.bytes().filter(|&b| b == b'\n').count();
                pending.clear();
                if !self.opts.noexec {
                    for items in &parsed_items {
                        self.run_top_line(items, io, true, &mut st)?;
                    }
                }
                if eof || self.opts.onecmd && !parsed_items.is_empty() {
                    break;
                }
            }
            Ok(st)
        })();
        self.in_file_top = prev_file_top;
        out
    }

    /// Run a script source string (used by -c, stdin, traps, tests).
    pub fn run_source(&mut self, src: &str, io: &mut Io) -> R<i32> {
        self.run_source_mode(src, io, false)
    }

    /// Run a script source string, optionally with script-file top-level recovery semantics.
    pub fn run_source_mode(&mut self, src: &str, io: &mut Io, file_top: bool) -> R<i32> {
        self.run_source_incremental(src, io, file_top, true, None)
    }

}
