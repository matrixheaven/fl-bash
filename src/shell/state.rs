use super::*;

impl Shell {
    pub fn new(arg0: &str, args: Vec<String>) -> Shell {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut sh = Shell {
            globals: Globals::default(),
            locals: vec![],
            funcs: HashMap::default(),
            pos: args,
            arg0: arg0.to_string(),
            status: 0,
            opts: Opts::default(),
            local_opts: None,
            cwd,
            cond_depth: 0,
            call_frames: vec![],
            func_depth: 0,
            loop_depth: 0,
            last_bg: None,
            jobs: crate::jobs::Table::default(),
            bashpid: std::process::id(),
            in_trap: false,
            cmdsubs: 0,
            has_nref: false,
            last_arg: String::new(),
            trap_line: None,
            traps: HashMap::default(),
            subshell: 0,
            paren_sub: false,
            line: 0,
            start: std::time::Instant::now(),
            shell_pid: std::process::id(),
            getopts_sub: 1,
            source_depth: 0,
            arith_ro: 0,
            pending_exit: None,
            umask: crate::umask::process_umask(),
            pos_replaced: false,
            optind_local: false,
            trap_debug_gen: 0,
            trap_err_gen: 0,
            nref_depth: 0,
            temp_frame: false,
            exit_trap_done: false,
            in_file_top: false,
            has_funcnest: false,
            pipestatus_zero: false,
            bare_exec_persisted: false,
            rare: None,
            command_cache: None,
        };
        let inherited_encoded = INHERITED_ENCODED.load(std::sync::atomic::Ordering::Relaxed);
        for (k, v) in std::env::vars_os() {
            let k = k.to_string_lossy().to_string();
            let v = encode_os_str(&v, inherited_encoded);
            if let Some(rest) = k.strip_prefix("BASH_FUNC_").and_then(|s| s.strip_suffix("%%")) {
                if !rest.is_empty() && (v.starts_with("() ") || v.starts_with("(){")) {
                    let body_src = v[2..].trim();
                    let def = format!("{}() {}", rest, body_src);
                    if let Ok(prog) = crate::parser::parse_script(&def) {
                        if let Some(item) = prog.items.first() {
                            if let Some(Command::FuncDef(_, body, src)) = item.cmd.first.cmds.first().map(|c| c.as_ref()) {
                                sh.funcs.insert(
                                    rest.to_string(),
                                    Arc::new(FuncEntry {
                                        name: Arc::from(rest),
                                        body: body.clone(),
                                        src: src.clone(),
                                        def_source: Arc::from("environment"),
                                        exported: true,
                                        readonly: false,
                                    }),
                                );
                                continue;
                            }
                        }
                    }
                }
            }
            let k = if path::IS_WIN && k.eq_ignore_ascii_case("PATH") {
                "PATH".to_owned()
            } else if path::IS_WIN && k.eq_ignore_ascii_case("PATHEXT") {
                "PATHEXT".to_owned()
            } else { k };
            if k == "FUNCNEST" {
                sh.has_funcnest = true;
            }
            let mut var = Var::new(v);
            var.exported = true;
            sh.globals.insert(k, var);
        }
        let no_auto_home = sh.globals.remove("FLASH_SH_NO_HOME").is_some();
        if path::IS_WIN {
            // Like Git Bash: a native HOME (C:\Users\x) is shown to scripts as /c/Users/x, so
            // `cd ~; [ "$PWD" = "$HOME" ]` holds. It is converted back for native children.
            if let Some(h) = sh.get_str("HOME") {
                let b = h.as_bytes();
                if b.len() >= 2 && b[1] == b':' || h.contains('\\') {
                    if let Some(v) = sh.globals.get_mut("HOME") {
                        v.val = Value::Str(path::native_to_posix_w(&h, true));
                    }
                }
            }
            if !no_auto_home && sh.get_str("HOME").is_none() {
                if let Some(up) = sh.get_str("USERPROFILE") {
                    let mut v = Var::new(path::native_to_posix_w(&up, true));
                    v.exported = true;
                    sh.globals.insert("HOME".into(), v);
                }
            }
        }
        let pwd = path::to_posix(&sh.cwd);
        let mut v = Var::new(pwd);
        v.exported = true;
        sh.globals.insert("PWD".into(), v);
        sh.globals.insert("IFS".into(), Var::new(" \t\n".into()));
        sh.globals.insert("OPTIND".into(), Var::new("1".into()));
        sh.globals.insert("BASH_VERSION".into(), Var::new("5.2.0(1)-flash".into()));
        let mut vi = BTreeMap::new();
        for (i, s) in ["5", "2", "0", "1", "release", if path::IS_WIN { "x86_64-pc-msys" } else { "x86_64-pc-linux-gnu" }].iter().enumerate() {
            vi.insert(i, (*s).to_string());
        }
        sh.globals.insert("BASH_VERSINFO".into(), Var { val: Value::Arr(vi), readonly: true, ..Var::new(String::new()) });
        if let Ok(exe) = std::env::current_exe() {
            sh.globals.insert("BASH".into(), Var::new(path::to_posix(&exe)));
        }
        sh.globals.insert("FLASH_SH".into(), Var::new(env!("CARGO_PKG_VERSION").into()));
        let os = if path::IS_WIN { "msys" } else { "linux-gnu" };
        sh.globals.insert("OSTYPE".into(), Var::new(os.into()));
        let shlvl = sh.get_str("SHLVL").and_then(|s| s.trim().parse::<i64>().ok()).unwrap_or(0).max(0) + 1;
        let mut sv = Var::new(shlvl.to_string());
        sv.exported = true;
        sh.globals.insert("SHLVL".into(), sv);
        sh.globals.insert("PPID".into(), Var { readonly: true, ..Var::new(parent_pid().to_string()) });
        let (uid, euid) = current_uids();
        sh.globals.insert("UID".into(), Var { readonly: true, ..Var::new(uid.to_string()) });
        sh.globals.insert("EUID".into(), Var { readonly: true, ..Var::new(euid.to_string()) });
        sh
    }

    // ------------------------------------------------------------ variables

    pub fn lookup(&self, name: &str) -> Option<&Var> {
        let target = self.ref_name_checked(name)?;
        self.lookup_raw(target)
    }

    pub fn lookup_raw(&self, name: &str) -> Option<&Var> {
        for f in self.locals.iter().rev().flatten() {
            if let Some(v) = f.get(name) {
                return Some(v);
            }
        }
        self.globals.get(name).or_else(|| {
            if !path::IS_WIN || !matches!(name, "SystemRoot" | "SYSTEMROOT" | "ComSpec" | "COMSPEC" |
                "ProgramFiles" | "PROGRAMFILES" | "ProgramData" | "PROGRAMDATA" | "UserProfile" |
                "USERPROFILE" | "LocalAppData" | "LOCALAPPDATA" | "AppData" | "APPDATA" | "WinDir" | "WINDIR") {
                return None;
            }
            self.globals.iter().find(|(k,v)| v.exported && k.eq_ignore_ascii_case(name)).map(|(_,v)| v)
        })
    }

    /// Follow nameref hops, returning `None` if a circular name reference is detected.
    pub fn ref_name_checked<'a>(&'a self, mut name: &'a str) -> Option<&'a str> {
        if !self.has_nref {
            return Some(name);
        }
        let mut seen: [&str; 16] = [""; 16];
        let mut nseen = 0usize;
        loop {
            let Some(Var { nref: true, unset: false, val: Value::Str(t), .. }) = self.lookup_raw(name) else {
                return Some(name);
            };
            if t.is_empty() {
                return Some(name);
            }
            let ts = t.as_str();
            if ts == name || seen[..nseen].contains(&ts) {
                return None;
            }
            if nseen >= seen.len() {
                return None;
            }
            seen[nseen] = name;
            nseen += 1;
            name = ts;
        }
    }

    pub fn is_circular_ref(&self, name: &str) -> bool {
        self.has_nref && self.ref_name_checked(name).is_none()
    }

    /// Follow at most eight nameref hops without allocating intermediate names.
    pub fn ref_name<'a>(&'a self, name: &'a str) -> &'a str {
        self.ref_name_checked(name).unwrap_or(name)
    }

    // Mutating callers can keep borrowing the input unless it was a reference.
    pub fn resolve_ref<'a>(&self, name: &'a str) -> std::borrow::Cow<'a, str> {
        let target = self.ref_name(name);
        if target == name { std::borrow::Cow::Borrowed(name) } else { std::borrow::Cow::Owned(target.to_owned()) }
    }

    pub(super) fn lookup_mut(&mut self, name: &str) -> Option<&mut Var> {
        if !self.has_nref { return self.lookup_mut_raw(name); }
        let target = self.ref_name_checked(name)?.to_owned();
        self.lookup_mut_raw(&target)
    }

    pub fn lookup_mut_raw(&mut self, name: &str) -> Option<&mut Var> {
        // One hash lookup per frame, no unsafe: `find_map` hands the `&mut` out through the
        // iterator, and `globals` is a field disjoint from `locals`, so both borrows are fine.
        // (Returning `f.get_mut(name)` from inside a `for` loop is what NLL rejects.)
        self.locals.iter_mut().rev().flatten().find_map(|f| f.get_mut(name)).or_else(|| self.globals.get_mut(name))
    }

    pub fn is_nameref(&self, name: &str) -> bool {
        self.lookup_raw(name).is_some_and(|v| v.nref && !v.unset)
    }

    pub fn current_source(&self) -> String {
        self.call_frames
            .last()
            .map(|f| f.def_source().to_string())
            .unwrap_or_else(|| self.arg0.clone())
    }

    pub fn funcname_vec(&self) -> Vec<String> {
        if self.func_depth == 0 {
            return vec![];
        }
        self.call_frames.iter().rev().map(|f| f.func_name().to_string()).collect()
    }

    pub fn bash_source_vec(&self) -> Vec<String> {
        self.call_frames.iter().rev().map(|f| f.def_source().to_string()).collect()
    }

    pub fn bash_lineno_vec(&self) -> Vec<String> {
        self.call_frames.iter().rev().map(|f| f.call_line().to_string()).collect()
    }

    pub fn dirstack_vec(&self) -> Vec<String> {
        let mut out = vec![path::to_posix(&self.cwd)];
        if let Some(r) = self.rare.as_deref() {
            for d in r.dir_stack.iter().rev() {
                out.push(path::to_posix(d));
            }
        }
        out
    }

    #[inline(never)]
    fn get_special_str(&self, name: &str) -> Option<Option<String>> {
        match name {
            "RANDOM" => {
                // xorshift seeded from the clock, or from `RANDOM=n` (then reproducible, like bash)
                use std::sync::atomic::Ordering::SeqCst;
                let mut x = RNG.load(SeqCst);
                if x == 0 {
                    x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 | 1;
                }
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                RNG.store(x, SeqCst);
                Some(Some(((x >> 33) % 32768).to_string()))
            }
            "SRANDOM" => {
                let mut b = [0u8; 4];
                if !fill_random(&mut b) {
                    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
                    b = (n as u32).to_ne_bytes();
                }
                Some(Some(u32::from_ne_bytes(b).to_string()))
            }
            "EPOCHSECONDS" => Some(Some(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs().to_string())),
            "EPOCHREALTIME" => {
                let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
                Some(Some(format!("{}.{:06}", d.as_secs(), d.subsec_micros())))
            }
            "_" => Some(Some(self.last_arg.clone())),
            "SECONDS" => {
                let secs = match self.rare.as_deref().and_then(|r| r.seconds_base) {
                    Some((t, base)) => base.saturating_add(t.elapsed().as_secs() as i64).max(0),
                    None => self.start.elapsed().as_secs() as i64,
                };
                Some(Some(secs.to_string()))
            }
            "LINENO" => Some(Some(self.trap_line.unwrap_or(self.line).to_string())),
            "BASHPID" => Some(Some(self.bashpid.to_string())),
            "BASH_SUBSHELL" => Some(Some(self.subshell.to_string())),
            "BASH_COMMAND" => Some(Some(self.rare.as_deref().map_or_else(String::new, |r| r.bash_command.clone()))),
            "SHELLOPTS" => Some(Some(builtins::shellopts_string(self))),
            "BASHOPTS" => Some(Some(builtins::bashopts_string(self))),
            "BASH_EXECUTION_STRING" => Some(self.rare.as_deref().and_then(|r| r.exec_string.clone())),
            "DIRSTACK" => Some(Some(path::to_posix(&self.cwd))),
            "FUNCNAME" => Some(if self.func_depth > 0 {
                self.call_frames.last().map(|f| f.func_name().to_string())
            } else {
                None
            }),
            "BASH_SOURCE" => Some(self.call_frames.last().map(|f| f.def_source().to_string())),
            "BASH_LINENO" => Some(self.call_frames.last().map(|f| f.call_line().to_string())),
            "BASH_ALIASES" => Some(self.rare.as_deref().and_then(|r| r.aliases.get("0").cloned())),
            _ => None,
        }
    }

    pub fn get_str(&self, name: &str) -> Option<String> {
        if may_be_special_read(name) {
            if let Some(v) = self.get_special_str(name) {
                return v;
            }
        }
        self.lookup(name).and_then(|v| v.scalar())
    }

    // A nameref can denote one element, not a scalar named literally "a[i]".
    // Resolve the subscript at access time with the same inert parser used by
    // read/printf. Report failures through the caller (also used by arithmetic).
    fn ref_element(&mut self, target: &str) -> Result<(String, String, i64), String> {
        if self.nref_depth < 8 {
            self.nref_depth += 1;
            let result = self.elem_target(target, &Io::default());
            self.nref_depth -= 1;
            if let Ok(Ok(crate::expand::ElemTarget::Elem(n, k, i))) = result {
                return Ok((n, k, i));
            }
        }
        Err(err_bad_sub(target, None))
    }

    pub fn scalar_value(&mut self, name: &str) -> Result<Option<String>, String> {
        if self.has_nref {
            let target = self.resolve_ref(name);
            if let std::borrow::Cow::Owned(t) = target {
                if !t.contains('[') { return Ok(self.lookup_raw(&t).and_then(Var::scalar)); }
                let (n, k, i) = self.ref_element(&t)?;
                return Ok(self.get_elem(&n, &k, i));
            }
        }
        Ok(self.get_str(name))
    }

    pub fn is_set(&self, name: &str) -> bool {
        if may_be_special_read(name) {
            match name {
                "RANDOM" | "SRANDOM" | "EPOCHSECONDS" | "EPOCHREALTIME" | "SECONDS" | "LINENO"
                | "BASHPID" | "BASH_SUBSHELL" | "BASH_COMMAND" | "SHELLOPTS" | "BASHOPTS" | "DIRSTACK" | "_" => return true,
                "BASH_EXECUTION_STRING" => return self.rare.as_deref().is_some_and(|r| r.exec_string.is_some()),
                "FUNCNAME" => return self.func_depth > 0,
                "BASH_SOURCE" | "BASH_LINENO" => return !self.call_frames.is_empty(),
                "BASH_ALIASES" => return self.rare.as_deref().is_some_and(|r| r.aliases.contains_key("0")),
                _ => {}
            }
        }
        self.lookup(name).is_some_and(|v| !v.unset && match &v.val {
            Value::Str(_) | Value::Int(_) => true,
            Value::Arr(m) => m.contains_key(&0),
            Value::Assoc(m) => m.contains_key("0"),
        })
    }

    // A declaration with -g selects the destination only: RHS expansion
    // and arithmetic still see the ordinary dynamically scoped environment.
    pub fn binding(&self, name: &str, global: bool) -> Option<&Var> {
        if global { self.globals.get(name) } else { self.lookup(name) }
    }

    pub fn binding_mut(&mut self, name: &str, global: bool) -> Option<&mut Var> {
        if global { self.globals.get_mut(name) } else { self.lookup_mut(name) }
    }

    pub(super) fn eval_int_val(&mut self, val: &str, append: bool, old: Option<&str>) -> Result<String, String> {
        let n = crate::arith::eval(val, self)?;
        let total = if append {
            old.and_then(crate::arith::plain_int).unwrap_or(0).wrapping_add(n)
        } else {
            n
        };
        Ok(total.to_string())
    }

    pub fn set_var(&mut self, name: &str, val: String) -> Result<(), String> {
        self.set_scalar_mode(name, val, false, false)
    }

    #[cold]
    #[inline(never)]
    fn handle_special_write(&mut self, name: &str, val: &str, append: bool) -> Option<Result<(), String>> {
        match name {
            "OPTIND" => {
                self.getopts_sub = 1;
                None
            }
            "PATH" | "PATHEXT" if name == "PATH" || path::IS_WIN => {
                self.clear_command_hash();
                None
            }
            "PIPESTATUS" => {
                self.pipestatus_zero = false;
                None
            }
            "RANDOM" => {
                let seed: u64 = val.trim().parse().unwrap_or(0);
                RNG.store(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1, std::sync::atomic::Ordering::SeqCst);
                Some(Ok(()))
            }
            "SECONDS" => {
                let base = if append {
                    let cur = self.get_str("SECONDS").and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                    cur.saturating_add(val.trim().parse::<i64>().unwrap_or(0))
                } else {
                    val.trim().parse::<i64>().unwrap_or(0)
                };
                self.rare.get_or_insert_with(Default::default).seconds_base = Some((std::time::Instant::now(), base));
                Some(Ok(()))
            }
            "FUNCNEST" => {
                self.has_funcnest = true;
                None
            }
            "SHELLOPTS" | "BASHOPTS" => Some(Err(err_readonly(name))),
            _ => None,
        }
    }

    pub(super) fn set_scalar_mode(&mut self, name: &str, val: String, global: bool, append: bool) -> Result<(), String> {
        let val = if path::IS_WIN && name == "PATH" && self.opts.shopt_enabled("posix_path") {
            path::path_style(&val, true)
        } else { val };
        if !global && self.is_circular_ref(name) {
            return Err(format!("warning: {}: circular name reference", name));
        }
        if name.len() >= 4 && matches!(name.as_bytes()[0], b'B' | b'F' | b'O' | b'P' | b'R' | b'S') {
            if let Some(r) = self.handle_special_write(name, &val, append) {
                return r;
            }
        }
        let allexport = self.opts.allexport;
        if !append {
            if let Some(v) = self.binding_mut(name, global) {
                if v.readonly {
                    return Err(err_readonly(name));
                }
                if !v.integer {
                    v.unset = false;
                    let val = v.convert(val);
                    match &mut v.val {
                        Value::Arr(m) => { m.insert(0, val); }
                        Value::Assoc(m) => { m.insert("0".into(), val); }
                        Value::Str(s) => *s = val,
                        Value::Int(_) => v.val = Value::Str(val),
                    }
                    if allexport { v.exported = true; }
                    return Ok(());
                }
            }
        } else if !self.has_nref {
            // Amortized O(1) in-place string append (`s+="..."`), avoiding O(N²) full-string copies.
            // Variables with case conversion (-u/-l) must fall through so Bash converts the entire
            // combined string (e.g. `x=old; declare -u x; x+=a` -> `OLDA`).
            if let Some(v) = self.binding_mut(name, global) {
                if v.readonly {
                    return Err(err_readonly(name));
                }
                if !v.integer && v.case == 0 {
                    if let Value::Str(s) = &mut v.val {
                        if v.unset {
                            s.clear();
                            v.unset = false;
                        }
                        s.push_str(&val);
                        if allexport { v.exported = true; }
                        return Ok(());
                    }
                }
            }
        }
        if !global && self.has_nref {
            if self.is_circular_ref(name) {
                return Err(format!("warning: {}: circular name reference", name));
            }
            let target = self.resolve_ref(name);
            if let std::borrow::Cow::Owned(t) = target {
                if t.contains('[') {
                    let (n, k, i) = self.ref_element(&t)?;
                    return self.set_elem_mode(&n, &k, i, val, append);
                }
            }
        }
        let (is_ro, is_int) = match self.binding(name, global) {
            Some(v) => (v.readonly, v.integer),
            None => (false, false),
        };
        if is_ro {
            return Err(err_readonly(name));
        }
        let val = if is_int {
            let old = if append { self.binding(name, global).and_then(Var::scalar) } else { None };
            self.eval_int_val(&val, append, old.as_deref())?
        } else if append {
            let old = if global {
                self.binding(name, true).and_then(Var::scalar)
            } else {
                self.scalar_value(name)?
            };
            old.unwrap_or_default() + &val
        } else {
            val
        };
        if let Some(v) = self.binding_mut(name, global) {
            if v.readonly {
                return Err(err_readonly(name));
            }
            v.unset = false;
            let val = v.convert(val);
            match &mut v.val {
                Value::Arr(m) => { m.insert(0, val); }
                Value::Assoc(m) => { m.insert("0".into(), val); }
                Value::Str(s) => *s = val,
                Value::Int(_) => v.val = Value::Str(val),
            }
            if allexport { v.exported = true; }
            return Ok(());
        }
        let name = if global { name.to_owned() } else { self.resolve_ref(name).into_owned() };
        let mut v = Var::new(val);
        v.exported = allexport;
        self.globals.insert(name, v);
        Ok(())
    }

    /// Like `set_var`, reusing an existing `Value::Str` heap allocation in place (used by `read`
    /// loops so 1M-line reads allocate zero `String`s per iteration).
    pub fn set_var_str(&mut self, name: &str, val: &str) -> Result<(), String> {
        let is_special = name.len() >= 4
            && matches!(name.as_bytes()[0], b'B' | b'F' | b'O' | b'P' | b'R' | b'S')
            && matches!(name, "PATH" | "PATHEXT" | "PIPESTATUS" | "RANDOM" | "OPTIND" | "SECONDS" | "SHELLOPTS" | "BASHOPTS" | "FUNCNEST");
        if !is_special && !self.has_nref {
            let allexport = self.opts.allexport;
            if let Some(Var { val: Value::Str(s), readonly: false, integer: false, case: 0, unset, exported, .. }) = self.lookup_mut(name) {
                *unset = false;
                *exported |= allexport;
                s.clear();
                s.push_str(val);
                return Ok(());
            }
        }
        self.set_var(name, val.to_owned())
    }

    /// Store an integer directly in `Value::Int(i64)` when safe (no decimal formatting or
    /// parsing overhead across arithmetic loops; converted lazily if read as text).
    pub fn set_var_int(&mut self, name: &str, v: i64) -> Result<(), String> {
        self.set_var_int_scoped(name, v, false)
    }

    pub fn set_var_int_scoped(&mut self, name: &str, v: i64, global: bool) -> Result<(), String> {
        let is_special = name.len() >= 3
            && matches!(name.as_bytes()[0], b'B' | b'F' | b'I' | b'O' | b'P' | b'R' | b'S')
            && matches!(name, "PIPESTATUS" | "RANDOM" | "OPTIND" | "IFS" | "SECONDS" | "SHELLOPTS" | "BASHOPTS" | "FUNCNEST");
        if !is_special && !self.has_nref {
            let allexport = self.opts.allexport;
            if let Some(var) = self.binding_mut(name, global) {
                if var.readonly {
                    return Err(err_readonly(name));
                }
                if matches!(var.val, Value::Str(_) | Value::Int(_)) && !var.nref {
                    var.unset = false;
                    var.val = Value::Int(v);
                    if allexport {
                        var.exported = true;
                    }
                    return Ok(());
                }
            } else if !self.has_nref {
                let mut var = Var { val: Value::Int(v), ..Var::new(String::new()) };
                var.exported = allexport;
                self.globals.insert(name.to_string(), var);
                return Ok(());
            }
        }
        self.set_scalar_mode(name, v.to_string(), global, false)
    }

    pub fn set_elem(&mut self, name: &str, key: &str, idx: i64, val: String) -> Result<(), String> {
        self.set_elem_mode(name, key, idx, val, false)
    }

    pub fn set_elem_mode(&mut self, name: &str, key: &str, idx: i64, val: String, append: bool) -> Result<(), String> {
        if self.is_circular_ref(name) {
            return Err(format!("warning: {}: circular name reference", name));
        }
        let resolved = if self.has_nref { Some(self.resolve_ref(name).into_owned()) } else { None };
        let name = resolved.as_deref().unwrap_or(name);
        if self.has_nref && name.contains('[') {
            return Err(err_bad_sub(name, None));
        }
        if name == "PIPESTATUS" {
            self.pipestatus_zero = false;
        }
        let (is_ro, is_int, is_assoc) = match self.lookup_raw(name) {
            Some(v) => (v.readonly, v.integer, matches!(v.val, Value::Assoc(_))),
            None => (false, false, false),
        };
        if is_ro {
            return Err(err_readonly(name));
        }
        if is_assoc && key.is_empty() {
            return Err(format!("{}[]: bad array subscript", name));
        }
        let val = if is_int {
            let old = if append { self.get_elem(name, key, idx) } else { None };
            self.eval_int_val(&val, append, old.as_deref())?
        } else if append {
            self.get_elem(name, key, idx).unwrap_or_default() + &val
        } else {
            val
        };
        let v = if let Some(v) = self.lookup_mut_raw(name) {
            v
        } else {
            self.globals.entry(name.to_string()).or_insert_with(|| Var {
                val: Value::Arr(BTreeMap::new()),
                ..Var::new(String::new())
            })
        };
        if v.readonly {
            return Err(err_readonly(name));
        }
        let was_set = !v.unset;
        let val = v.convert(val);
        match &mut v.val {
            Value::Assoc(m) => {
                if let Some(slot) = m.get_mut(key) {
                    *slot = val;
                } else {
                    m.insert(key.to_string(), val);
                }
            }
            Value::Arr(m) => {
                // a negative index counts from the end; before the first element it is an
                // error (bash: "a[-9]: bad array subscript"), never a write to element 0
                let i = if idx < 0 { m.keys().last().map_or(0, |k| *k as i64 + 1) + idx } else { idx };
                if i < 0 {
                    return Err(err_bad_sub(name, Some(idx)));
                }
                m.insert(i as usize, val);
            }
            Value::Str(s) => {
                // a scalar is element 0 of a one-element array
                let i = if idx < 0 { i64::from(was_set) + idx } else { idx };
                if i < 0 {
                    return Err(err_bad_sub(name, Some(idx)));
                }
                let mut m = BTreeMap::new();
                if was_set { m.insert(0usize, std::mem::take(s)); }
                m.insert(i as usize, val);
                v.val = Value::Arr(m);
            }
            Value::Int(n) => {
                let i = if idx < 0 { i64::from(was_set) + idx } else { idx };
                if i < 0 {
                    return Err(err_bad_sub(name, Some(idx)));
                }
                let mut m = BTreeMap::new();
                if was_set { m.insert(0usize, n.to_string()); }
                m.insert(i as usize, val);
                v.val = Value::Arr(m);
            }
        }
        v.unset = false;
        Ok(())
    }

    pub fn set_array(&mut self, name: &str, vals: Vec<String>) -> Result<(), String> {
        if name == "PIPESTATUS" {
            self.pipestatus_zero = false;
        }
        let mut m: BTreeMap<usize, String> = vals.into_iter().enumerate().collect();
        if let Some(v) = self.lookup_mut(name) {
            if v.readonly {
                return Err(err_readonly(name));
            }
            v.unset = false;
            if v.case != 0 {
                for s in m.values_mut() { *s = v.convert(std::mem::take(s)); }
            }
            v.val = Value::Arr(m);
            return Ok(());
        }
        let name = self.resolve_ref(name).into_owned();
        self.globals.insert(name, Var { val: Value::Arr(m), ..Var::new(String::new()) });
        Ok(())
    }

    pub fn unset_var(&mut self, name: &str) -> Result<(), String> {
        let name = self.resolve_ref(name);
        self.unset_raw(&name)
    }

    pub fn unset_raw(&mut self, name: &str) -> Result<(), String> {
        if self.lookup_raw(name).is_some_and(|v| v.readonly) {
            return Err(format!("{}: cannot unset: readonly variable", name));
        }
        if name == "PATH" || (path::IS_WIN && name == "PATHEXT") {
            self.clear_command_hash();
        }
        if name == "PIPESTATUS" {
            self.pipestatus_zero = false;
        }
        let current = self.locals.len();
        for (i, slot) in self.locals.iter_mut().enumerate().rev() {
            let Some(frame) = slot.as_mut() else { continue };
            if let Some(v) = frame.get_mut(name) {
                // A local in a caller is removed, exposing the next outer binding.
                // The current frame (or localvar_unset) keeps an unset shadow.
                if i + 1 == current || self.opts.localvar_unset {
                    v.unset = true;
                    v.nref = false;
                    v.val = Value::Str(String::new());
                } else {
                    frame.remove(name);
                }
                return Ok(());
            }
        }
        self.globals.remove(name);
        Ok(())
    }

    pub fn declare_local_inherit(&mut self, name: &str, inherit: bool) {
        let len = self.locals.len();
        if len == 0 || self.locals[len - 1].as_ref().is_some_and(|f| f.contains_key(name)) { return; }
        let global_var = self.globals.get(name);
        if global_var.is_some_and(|v| v.readonly) { return; }
        if name == "FUNCNEST" {
            self.has_funcnest = true;
        }
        if name == "OPTIND" {
            self.getopts_sub = 1;
            self.optind_local = true;
        }
        let var = if inherit {
            match self.locals[..len - 1].iter().rev().flatten().find_map(|f| f.get(name)).or(global_var) {
                Some(v) => {
                    let mut c = v.clone();
                    c.readonly = false;
                    c.nref = false;
                    c
                }
                None => Var { unset: true, ..Var::new(String::new()) },
            }
        } else {
            let exported = global_var.is_some_and(|v| v.exported)
                || self.locals[..len - 1].iter().rev().flatten().any(|f| f.get(name).is_some_and(|v| v.exported));
            Var { unset: true, exported, ..Var::new(String::new()) }
        };
        let top = self.locals[len - 1].get_or_insert_with(|| {
            FRAME_POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default()
        });
        top.insert(name.to_string(), var);
    }

    pub fn get_exported(&self, k: &str, temps: &[(String, String)]) -> Option<String> {
        if let Some((_, v)) = temps.iter().rev().find(|(tk, _)| tk == k) {
            return Some(v.clone());
        }
        for f in self.locals.iter().rev().flatten() {
            if let Some(v) = f.get(k) {
                if v.exported {
                    if let Some(s) = v.scalar() { return Some(s); }
                }
            }
        }
        self.globals.get(k).filter(|v| v.exported).and_then(|v| v.scalar())
    }


    pub fn export_env(&self) -> Vec<(String, String)> {
        let mut seen: HashMap<String, String> = HashMap::default();
        for (k, v) in self.globals.iter() {
            if v.exported {
                if let Some(s) = v.scalar() {
                    seen.insert(k.clone(), s);
                }
            }
        }
        for f in self.locals.iter().flatten() {
            for (k, v) in f {
                if v.exported {
                    if let Some(s) = v.scalar() {
                        seen.insert(k.clone(), s);
                    }
                }
            }
        }
        for (name, entry) in &self.funcs {
            if entry.exported {
                seen.insert(format!("BASH_FUNC_{}%%", name), format!("() {}", entry.src));
            }
        }
        seen.into_iter().collect()
    }

    pub fn ifs(&self) -> String {
        self.get_str("IFS").unwrap_or_else(|| " \t\n".into())
    }

    /// Borrowed `IFS` view without allocating `" \t\n".to_string()` on every `read` step.
    pub fn ifs_str(&self) -> &str {
        match self.lookup("IFS") {
            Some(v) if !v.unset => match &v.val {
                Value::Str(s) => s.as_str(),
                Value::Int(_) => "",
                Value::Arr(m) => m.get(&0).map(|s| s.as_str()).unwrap_or(""),
                Value::Assoc(m) => m.get("0").map(|s| s.as_str()).unwrap_or(""),
            },
            _ => " \t\n",
        }
    }

    pub fn set_cwd(&mut self, p: PathBuf, io: &Io) -> bool {
        let old_pwd = self.get_str("PWD");
        // Validate both destinations before changing either variable or the virtual cwd.
        for name in ["PWD", "OLDPWD"] {
            if name == "OLDPWD" && old_pwd.is_none() {
                continue;
            }
            if self.is_circular_ref(name) {
                self.errmsg(io, &format!("warning: {name}: circular name reference"));
                return false;
            }
            if let Some(v) = self.lookup(name) {
                if v.readonly {
                    self.errmsg(io, &err_readonly(name));
                    return false;
                }
                if v.integer || v.case != 0 {
                    self.errmsg(io, &format!("{name}: incompatible directory variable attributes"));
                    return false;
                }
            }
        }
        for (name, value) in [("OLDPWD", old_pwd), ("PWD", Some(path::to_posix(&p)))] {
            let Some(value) = value else { continue };
            if let Err(e) = self.set_var(name, value) {
                self.errmsg(io, &e);
                return false;
            }
            if let Some(v) = self.lookup_mut(name) {
                v.exported = true;
            }
        }
        self.cwd = p;
        true
    }

    #[cold]
    #[inline(never)]
    pub fn errmsg(&self, io: &Io, msg: &str) {
        let name = if self.arg0.is_empty() { "flash-sh" } else { &self.arg0 };
        if self.line > 0 && self.opts.shopt_enabled("gnu_errfmt") {
            let source = self.call_frames.last().map(CallFrame::def_source)
                .filter(|s| !s.is_empty()).unwrap_or(name);
            io.errf(format_args!("{}:{}: {}\n", source, self.line, msg));
        } else if self.line > 0 {
            io.errf(format_args!("{}: line {}: {}\n", name, self.line, msg));
        } else {
            io.errf(format_args!("{}: {}\n", name, msg));
        }
    }

    #[cold]
    #[inline(never)]
    pub fn errf(&self, io: &Io, args: std::fmt::Arguments<'_>) {
        self.errmsg(io, &args.to_string());
    }

    #[cold]
    #[inline(never)]
    pub(super) fn redir_errmsg(&self, io: &Io, err: RedirErr) -> R<i32> {
        match err {
            RedirErr::Msg(e) => {
                self.errmsg(io, &e);
                Ok(1)
            }
            RedirErr::MsgAt(e, fd2) => {
                if let Some(f) = fd2 {
                    let mut eio = Io::default();
                    eio.fds[2] = Some(f);
                    self.errmsg(&eio, &e);
                }
                Ok(1)
            }
            RedirErr::Flow(f) => Err(f),
        }
    }

    #[cold]
    #[inline(never)]
    pub fn err_kv(&self, io: &Io, cmd: &str, msg: &str) {
        self.errf(io, format_args!("{}: {}", cmd, msg));
    }

    #[cold]
    #[inline(never)]
    pub fn err_kv2(&self, io: &Io, cmd: &str, a: &str, msg: &str) {
        self.errf(io, format_args!("{}: {}: {}", cmd, a, msg));
    }

    // PS1 and PS4 share simple parameters. Never execute prompt text as a script.
    pub fn prompt_parameter(&self, it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
        match it.peek() {
            Some('?') => {
                it.next();
                Some(self.status.to_string())
            }
            Some('$') => {
                it.next();
                Some(std::process::id().to_string())
            }
            Some('{') => {
                it.next();
                let mut name = String::new();
                while it.peek().is_some_and(|&c| c != '}') {
                    name.push(it.next().unwrap());
                }
                if it.next().is_some() && crate::parser::is_name(&name) {
                    Some(self.get_str(&name).unwrap_or_default())
                } else {
                    Some(format!("{}{{{name}}}", '$'))
                }
            }
            Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
                let mut name = String::new();
                while it
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    name.push(it.next().unwrap());
                }
                Some(self.get_str(&name).unwrap_or_default())
            }
            _ => None,
        }
    }

    // Trace on the caller's descriptors before applying command redirections.
    pub(super) fn trace(&self, io: &Io, text: &str) {
        let fd = self.get_str("BASH_XTRACEFD").and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| io.fds.get(n).is_some_and(Option::is_some)).unwrap_or(2);
        let prefix = self.get_str("PS4").unwrap_or_else(|| "+ ".into());
        let mut chars = prefix.chars().peekable();
        let mut line = String::new();
        while let Some(c) = chars.next() {
            match c {
                '$' => line.push_str(self.prompt_parameter(&mut chars).as_deref().unwrap_or("$")),
                '\\' if matches!(chars.peek(), Some('$' | '\\')) => line.push(chars.next().unwrap()),
                _ => line.push(c),
            }
        }
        if let Some(first) = line.chars().next() {
            line.insert_str(0, &first.to_string().repeat(self.source_depth));
        }
        line.push_str(text);
        line.push('\n');
        io.write(fd, &decode_raw_bytes(&line));
    }

    #[inline]
    pub fn is_builtin_enabled(&self, name: &str) -> bool {
        builtins::is_builtin(name)
            && !self
                .rare
                .as_deref()
                .is_some_and(|r| r.disabled_builtins.iter().any(|x| x == name))
    }

    pub fn flags_string(&self) -> String {
        let mut s = String::new();
        if self.opts.errexit {
            s.push('e');
        }
        if !self.opts.nohash { s.push('h'); }
        if self.opts.interactive {
            s.push('i');
        }
        if self.opts.nounset {
            s.push('u');
        }
        if self.opts.xtrace {
            s.push('x');
        }
        if self.opts.noglob {
            s.push('f');
        }
        if self.opts.functrace {
            s.push('T');
        }
        if self.opts.physical {
            s.push('P');
        }
        if !self.opts.nobraceexpand {
            s.push('B');
        }
        if self.opts.histexpand { s.push('H'); }
        if self.opts.notify { s.push('b'); }
        if self.opts.monitor {
            s.push('m');
        }
        if self.opts.verbose { s.push('v'); }
        if self.opts.onecmd { s.push('t'); }
        if self.opts.keyword { s.push('k'); }
        if let Some(r) = self.rare.as_deref() {
            if r.from_stdin {
                s.push('s');
            }
            if r.exec_string.is_some() {
                s.push('c');
            }
        }
        s
    }

}
