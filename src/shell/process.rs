use super::*;

impl Shell {
    pub fn resolve_command(&self, name: &str) -> Resolved {
        self.resolve_for_command(name, None, &[], false)
    }

    fn lookup_var(&self, key: &str, temps: &[(String, String)], clear_env: bool) -> Option<String> {
        temp_var(temps, key)
            .map(str::to_owned)
            .or_else(|| (!clear_env).then(|| self.get_str(key)).flatten())
    }

    fn can_hash(&self, temps: &[(String, String)]) -> bool {
        !self.opts.nohash && temp_path(temps).is_none()
            && (!path::IS_WIN || temp_var(temps, "PATHEXT").is_none())
            && temp_var(temps, "FLASH_SH_SELF_SH").is_none()
    }

    // Inspection (type, command -v, completion) may read a hit but never warms
    // the table. Only execution records a search or evicts a stale checkhash hit.
    fn resolve_for_execution(&mut self, name: &str, temps: &[(String, String)]) -> Resolved {
        let mut update = false;
        let resolved = self.lookup_command(name, temp_path(temps), temps, false, &mut update);
        if update {
            if let Resolved::Path(p) = &resolved {
                self.record_command(name, p.clone());
            } else {
                if self.command_hash().is_some_and(|tbl| tbl.contains_key(name)) {
                    self.command_hash_mut().remove(name);
                }
            }
        }
        resolved
    }

    pub fn record_command(&mut self, name: &str, path: PathBuf) {
        let cache = self.cache_mut();
        cache.paths.insert(name.to_owned(), path);
    }

    fn resolve_for_command(
        &self,
        name: &str,
        path_override: Option<&str>,
        temps: &[(String, String)],
        clear_env: bool,
    ) -> Resolved {
        self.lookup_command(name, path_override, temps, clear_env, &mut false)
    }

    fn lookup_command(
        &self,
        name: &str,
        path_override: Option<&str>,
        temps: &[(String, String)],
        clear_env: bool,
        update: &mut bool,
    ) -> Resolved {
        let name_dec = path::decode_path(name);
        let has_sep = path::is_explicit(&name_dec);
        let lookup_ext = || if path::IS_WIN { self.lookup_var("PATHEXT", temps, clear_env) } else { None };
        let cache = !clear_env && path_override.is_none() && self.can_hash(temps);
        let lookup_name: &str = if has_sep {
            let p = path::resolve(&self.cwd, name);
            if let Some(f) = find_exe(&p, exe_extensions(lookup_ext().as_deref())) {
                return Resolved::Path(f);
            }
            if plain_script(&p) { return Resolved::Path(p); }
            if let Some(cmd) = win_unix_bin_cmd(&name_dec) {
                cmd
            } else {
                return Resolved::NotFound;
            }
        } else {
            name
        };
        let table = if cache && !has_sep { self.current_cache() } else { None };
        if let Some(p) = table.and_then(|c| c.paths.get(lookup_name)) {
            let pb = if p.is_absolute() { p.clone() } else { path::resolve(&self.cwd, &p.to_string_lossy()) };
            if !self.opts.shopt_enabled("checkhash") || find_exe_variant(&pb, self).is_some() {
                return Resolved::Path(pb);
            }
            *update = true; // stale checkhash entry
        }
        let self_setting = matches!(lookup_name, "sh" | "bash")
            .then(|| self.lookup_var("FLASH_SH_SELF_SH", temps, clear_env)).flatten();
        if self_shell_with(lookup_name, self_setting.as_deref()) {
            return Resolved::SelfShell;
        }
        *update = cache && !has_sep;
        let owned_path;
        let pathv: &str = match path_override {
            Some(p) => p,
            None => {
                owned_path = self.lookup_var("PATH", temps, clear_env).unwrap_or_default();
                &owned_path
            }
        };
        let ext = lookup_ext();
        let exts = exe_extensions(ext.as_deref());
        for dir in split_path_list(pathv) {
            if dir.is_empty() {
                continue;
            }
            let d = path::resolve(&self.cwd, &dir);
            if let Some(f) = find_exe(&path::join_raw(&d, lookup_name), exts) {
                return Resolved::Path(f);
            }
        }
        if !clear_env && matches!(lookup_name, "sh" | "bash") && self_setting.as_deref() != Some("0") {
            return Resolved::SelfShell;
        }
        Resolved::NotFound
    }

    /// Every PATH entry that has an executable `name` (for `type -a` / `which -a`).
    pub fn all_path_hits(&self, name: &str) -> Vec<PathBuf> {
        let pathv = self.get_str("PATH").unwrap_or_default();
        let ext = if path::IS_WIN { self.get_str("PATHEXT") } else { None };
        let exts = exe_extensions(ext.as_deref());
        let mut v: Vec<PathBuf> = vec![];
        for dir in split_path_list(&pathv) {
            if dir.is_empty() {
                continue;
            }
            let d = path::resolve(&self.cwd, &dir);
            if let Some(f) = find_exe(&path::join_raw(&d, name), exts) {
                if !v.iter().any(|p| same_command_path(p, &f)) {
                    v.push(f);
                }
            }
        }
        v
    }


    pub fn build_command(&self, argv: &[String], temps: &[(String, String)]) -> Result<std::process::Command, (i32, String)> {
        self.build_resolved(argv, temps, self.resolve_for_command(&argv[0], temp_path(temps), temps, false))
    }


    fn build_resolved(&self, argv: &[String], temps: &[(String, String)], resolved: Resolved) -> Result<std::process::Command, (i32, String)> {
        self.build_resolved_opts(argv, temps, resolved, false, None)
    }

    fn build_resolved_opts(
        &self,
        argv: &[String],
        temps: &[(String, String)],
        resolved: Resolved,
        clear_env: bool,
        arg0_override: Option<&str>,
    ) -> Result<std::process::Command, (i32, String)> {
        let name = &argv[0];
        // Only adapt the wire format after PATH has selected a packaged hard link.
        let packaged = matches!(&resolved, Resolved::Path(p) if path::IS_WIN
            && p.parent().and_then(|dir| dir.file_name()).is_some_and(|dir| dir.eq_ignore_ascii_case("bin"))
            && crate::runtime::files::same_file_id(p, &p.with_file_name("fsh-tools.exe"), true, true));
        let mut is_self_shell = matches!(resolved, Resolved::SelfShell);
        let eff_var = |key: &str| -> Option<String> {
            temps
                .iter()
                .rev()
                .find(|(k, _)| if path::IS_WIN { k.eq_ignore_ascii_case(key) } else { k == key })
                .map(|(_, v)| v.clone())
                .or_else(|| if clear_env { None } else { self.get_exported(key, &[]) })
        };
        let no_pathconv = path::IS_WIN && path::is_no_pathconv(eff_var("MSYS_NO_PATHCONV").as_deref());
        let arg_conv_excl = if path::IS_WIN { eff_var("MSYS2_ARG_CONV_EXCL") } else { None };
        let mut msys = false;
        let mut cmd = match resolved {
            Resolved::NotFound => {
                let name_dec = path::decode_path(name);
                let has_sep = path::is_explicit(&name_dec);
                if has_sep {
                    let full = path::resolve(&self.cwd, name);
                    if full.is_dir() {
                        return Err((126, format!("{}: Is a directory", name)));
                    }
                    if full.is_file() {
                        return Err((126, format!("{}: Permission denied", name)));
                    }
                    return Err((127, format!("{}: No such file or directory", name)));
                }
                return Err((127, format!("{}: command not found", name)));
            }
            Resolved::SelfShell => {
                // the script / -c text and its arguments go through untouched: flash-sh reads
                // POSIX and native paths itself
                let exe = self_exe().map_err(|e| (126, e))?;
                let mut c = std::process::Command::new(exe);
                c.args(&argv[1..]);
                c
            }
            Resolved::Path(p) => {
                let mut c = if path::IS_WIN {
                    let (command, own_script) = native_command(&p, self, temps, clear_env)
                        .map_err(|e| (126, format!("{name}: {e}")))?;
                    let exe = std::path::Path::new(command.get_program());
                    is_self_shell = own_script || self_exe().is_ok_and(|me| same_command_path(&me, exe));
                    msys = !is_self_shell && path::msys_program(exe);
                    command
                } else {
                    std::process::Command::new(&p)
                };
                if packaged || is_self_shell || msys {
                    c.args(&argv[1..]);
                } else {
                    for x in &argv[1..] {
                        let conv = path::convert_arg_with_env(x, no_pathconv, arg_conv_excl.as_deref());
                        if !has_raw_tunnel(&conv) {
                            c.arg(conv);
                        } else {
                            #[cfg(unix)]
                            {
                                use std::os::unix::ffi::OsStrExt;
                                let dec = decode_raw_bytes(&conv);
                                c.arg(std::ffi::OsStr::from_bytes(&dec));
                            }
                            #[cfg(not(unix))]
                            {
                                let dec = decode_raw_bytes(&conv);
                                if let Ok(s) = std::str::from_utf8(&dec) {
                                    c.arg(s);
                                } else {
                                    c.arg(conv);
                                }
                            }
                        }
                    }
                }
                c
            }
        };
        #[cfg(unix)]
        if let Some(a0) = arg0_override {
            if !packaged {
                use std::os::unix::process::CommandExt;
                cmd.arg0(a0);
            }
        }
        #[cfg(not(unix))]
        let _ = arg0_override;
        cmd.current_dir(&self.cwd);
        crate::umask::apply_to_command(&mut cmd);
        cmd.env_clear();
        let pass_encoded_env = packaged || is_self_shell;
        let apply_env = |cmd: &mut std::process::Command, k: &str, v: &str| {
            if pass_encoded_env || (msys && !k.eq_ignore_ascii_case("PATH") && !has_raw_tunnel(v)) {
                cmd.env(k, v);
                return;
            }
            if !has_raw_tunnel(v) {
                let val = path::convert_env_val_with_env(k, v, no_pathconv, arg_conv_excl.as_deref());
                cmd.env(k, val);
                return;
            }
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let dec = decode_raw_bytes(v);
                cmd.env(k, std::ffi::OsStr::from_bytes(&dec));
            }
            #[cfg(not(unix))]
            {
                let dec = decode_raw_bytes(v);
                if let Ok(s) = std::str::from_utf8(&dec) {
                    cmd.env(k, s);
                } else {
                    cmd.env(k, v);
                }
            }
        };
        if !clear_env {
            for (k, v) in self.export_env() {
                apply_env(&mut cmd, &k, &v);
            }
        }
        for (k, v) in temps {
            apply_env(&mut cmd, k, v);
        }
        if packaged {
            if self.opts.strict_line_endings { cmd.env("FLASH_SH_STRICT_PIPE", "1"); }
            if runtime::pipe_text::Mode::for_shell(self, temps) == runtime::pipe_text::Mode::Legacy {
                cmd.env("FLASH_SH_PIPE_TEXT", "legacy");
            }
            cmd.env("FLASH_SH_ENCODED", "1");
        } else if is_self_shell {
            cmd.env_remove("FLASH_SH_APPLET");
            cmd.env("FLASH_SH_ENCODED", "1");
        } else {
            cmd.env_remove("FLASH_SH_APPLET");
            cmd.env_remove("FLASH_SH_ENCODED");
        }
        Ok(cmd)
    }

    pub fn run_external(&mut self, argv: &[String], temps: &[(String, String)], io: &mut Io) -> R<i32> {
        self.run_external_opts(argv, temps, io, false, None, false)
    }

    fn refresh_window_size(&mut self, io: &Io) {
        if !self.opts.shopt_enabled("checkwinsize") { return; }
        let Some((lines, columns)) = io.get_fd(2).and_then(crate::interactive::window_size) else { return };
        for (name, value) in [("LINES", lines), ("COLUMNS", columns)] {
            if !self.is_nameref(name) {
                let _ = self.set_var_int(name, value);
            }
        }
    }

    pub(super) fn run_external_opts(
        &mut self,
        argv: &[String],
        temps: &[(String, String)],
        io: &mut Io,
        clear_env: bool,
        arg0_override: Option<&str>,
        replace_shell: bool,
    ) -> R<i32> {
        let arg0_has_sep = path::is_explicit(&path::decode_path(&argv[0]));
        let resolved = self.resolve_for_execution(&argv[0], temps);
        if !replace_shell && matches!(resolved, Resolved::NotFound) && self.opts.interactive
            && self.opts.shopt_enabled("autocd") && !argv[0].is_empty()
            && path::resolve(&self.cwd, &argv[0]).is_dir() {
            return Ok(builtins::auto_cd(self, argv, io));
        }
        let mut cmd = match self.build_resolved_opts(argv, temps, resolved, clear_env, arg0_override) {
            Ok(c) => c,
            Err((code, msg)) => {
                if !replace_shell && code == 127
                    && !arg0_has_sep
                    && !self.call_frames.iter().any(|f| f.func_name() == "command_not_found_handle")
                {
                    if let Some(handler) = self.funcs.get("command_not_found_handle").cloned() {
                        let mut hargs = Vec::with_capacity(argv.len() + 1);
                        hargs.push("command_not_found_handle".to_string());
                        hargs.extend(argv.iter().cloned());
                        return self.call_function("command_not_found_handle", handler, &hargs, io);
                    }
                }
                self.errmsg(io, &msg);
                return Ok(code);
            }
        };
        let keep_desc = temps
            .iter()
            .rev()
            .find(|(k, _)| {
                if path::IS_WIN {
                    k.eq_ignore_ascii_case("FLASH_SH_KEEP_DESCENDANTS")
                } else {
                    k == "FLASH_SH_KEEP_DESCENDANTS"
                }
            })
            .map(|(_, v)| v == "1")
            .or_else(|| self.get_str("FLASH_SH_KEEP_DESCENDANTS").map(|v| v == "1"));
        let child = spawn_with_io_keep(&mut cmd, io, proc::CommandKind::External, keep_desc);
        drop(cmd);
        match child {
            Ok(mut c) => {
                let pid = c.id();
                proc::set_fg_child(pid);
                let st = c.wait().map(proc::status_code).unwrap_or(1);
                proc::set_fg_child(0);
                proc::unregister(pid);
                self.refresh_window_size(io);
                self.status = st;
                if proc::has_pending_signal() {
                    self.check_pending_signals(io)?;
                }
                if replace_shell { Err(Flow::Exit(st)) } else { Ok(st) }
            }
            Err(e) => {
                if let Some(sig) = crate::jobs::cancelled() {
                    return Ok(128 + sig);
                }
                self.errf(io, format_args!("{}: {}", argv[0], e));
                Ok(if e.kind() == std::io::ErrorKind::NotFound { 127 } else { 126 })
            }
        }
    }

}
pub(crate) fn spawn_with_io(
    cmd: &mut std::process::Command,
    io: &Io,
    kind: proc::CommandKind,
) -> std::io::Result<proc::Child> {
    spawn_with_io_keep(cmd, io, kind, None)
}

pub(crate) fn spawn_with_io_keep(
    cmd: &mut std::process::Command,
    io: &Io,
    kind: proc::CommandKind,
    keep_desc: Option<bool>,
) -> std::io::Result<proc::Child> {
    // the child (and whatever it leaves running) can read these: settle `read`'s window first
    // and never defer its hand-back on them again
    builtins::hand_off(io);
    flush_out();
    proc::configure(cmd);
    // Cancellation and process publication use the same lock. Without it a
    // short-lived parent could exit between the OS spawn and PID registration,
    // leaving an untracked child with copies of the shell's pipes.
    let job = crate::jobs::current();
    let mut children = job.as_ref().map(|ctl| ctl.children.lock().unwrap());
    if crate::jobs::cancelled().is_some() {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    #[cfg(windows)]
    let c = proc::spawn(cmd, io, kind, keep_desc)?;
    #[cfg(not(windows))]
    let c = {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        let _ = keep_desc;
        if proc::in_interactive_session()
            && (matches!(kind, proc::CommandKind::Background) || crate::jobs::current().is_some())
        {
            cmd.process_group(0);
        }
        let mk = |f: &Option<Fd>| -> std::io::Result<Stdio> {
            match f {
                Some(f) => Ok(Stdio::from(f.try_clone()?)),
                None => Ok(Stdio::null()),
            }
        };
        cmd.stdin(mk(&io.fds[0])?)
            .stdout(mk(&io.fds[1])?)
            .stderr(mk(&io.fds[2])?);
        let mut keep_extra: Vec<(i32, File)> = Vec::new();
        for fd_num in 3..10usize {
            if let Some(f) = io.fds[fd_num].as_deref() {
                keep_extra.push((fd_num as i32, f.try_clone()?));
            }
        }
        if let Some(extra) = io.extra.as_deref() {
            for (fd_num, f) in extra {
                if *fd_num >= 3 && *fd_num <= 1023 {
                    keep_extra.push((*fd_num as i32, f.try_clone()?));
                }
            }
        }
        if !keep_extra.is_empty() {
            let high_fds: Vec<String> = keep_extra
                .iter()
                .filter(|(t, _)| *t >= 10)
                .map(|(t, _)| t.to_string())
                .collect();
            if !high_fds.is_empty() {
                cmd.env("FLASH_SH_EXTRA_FDS", high_fds.join(","));
            }
            let mut pair_buf = [(0i32, 0i32); 64];
            let pair_len = keep_extra.len().min(pair_buf.len());
            for (slot, (t, f)) in pair_buf.iter_mut().zip(keep_extra.iter()).take(pair_len) {
                *slot = (*t, f.as_raw_fd());
            }
            unsafe {
                cmd.pre_exec(move || {
                    // Stack-only (async-signal-safe, zero heap allocation after fork).
                    let mut work = pair_buf;
                    let n = pair_len;
                    let mut max_fd = 3i32;
                    for &(t, s) in &work[..n] {
                        if t >= max_fd { max_fd = t + 1; }
                        if s >= max_fd { max_fd = s + 1; }
                    }
                    // Relocate any source fd that matches another pair's target fd so cycles
                    // (e.g. 3<->4) and chains never clobber an uncopied source.
                    for i in 0..n {
                        let target = work[i].0;
                        for j in 0..n {
                            if j != i && work[j].1 == target {
                                let moved = libc::fcntl(work[j].1, libc::F_DUPFD_CLOEXEC, max_fd);
                                if moved < 0 {
                                    return Err(std::io::Error::last_os_error());
                                }
                                work[j].1 = moved;
                                max_fd = moved + 1;
                            }
                        }
                    }
                    for &(target, src) in &work[..n] {
                        if src != target {
                            if libc::dup2(src, target) < 0 {
                                return Err(std::io::Error::last_os_error());
                            }
                        }
                        let fl = libc::fcntl(target, libc::F_GETFD);
                        if fl >= 0 {
                            let _ = libc::fcntl(target, libc::F_SETFD, fl & !libc::FD_CLOEXEC);
                        }
                    }
                    Ok(())
                });
            }
        }
        let child = cmd.spawn()?;
        drop(keep_extra);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        child
    };
    proc::register(&c);
    if let Some(children) = &mut children { children.push(c.id()); }
    Ok(c)
}

/// On Windows, when a script invokes `/bin/<cmd>`, `/usr/bin/<cmd>`, or `/usr/local/bin/<cmd>`
/// and no physical executable exists there, extract `<cmd>` so POSIX standard utilities resolve
/// cleanly without requiring Git Bash / MSYS2.
pub(crate) fn win_unix_bin_cmd(name: &str) -> Option<&str> {
    if !path::IS_WIN {
        return None;
    }
    for prefix in ["/bin/", "/usr/bin/", "/usr/local/bin/"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            if !rest.is_empty() && !rest.contains(['/', '\\']) {
                return Some(rest);
            }
        }
    }
    None
}

/// Path of our own executable (cached for nested shells).
fn self_exe() -> Result<PathBuf, String> {
    static EXE: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().map_err(|e| e.to_string())).clone()
}

pub fn io_err_text(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "No such file or directory".into(),
        std::io::ErrorKind::PermissionDenied => "Permission denied".into(),
        std::io::ErrorKind::IsADirectory => "Is a directory".into(),
        _ => {
            let s = e.to_string();
            match s.find(" (os error") {
                Some(i) => s[..i].to_string(),
                None => s,
            }
        }
    }
}

pub fn split_path_list(v: &str) -> Vec<String> {
    if path::IS_WIN { split_windows_path_list(v) } else { v.split(':').map(str::to_owned).collect() }
}

pub(crate) fn split_windows_path_list(v: &str) -> Vec<String> {
    let mut out = vec![];
    for piece in v.split(';') {
        let piece = piece.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(piece);
        let bytes = piece.as_bytes();
        let mut start = 0;
        for (i, &byte) in bytes.iter().enumerate() {
            let drive = i == start + 1 && bytes[start].is_ascii_alphabetic();
            if byte == b':' && !drive {
                out.push(piece[start..i].to_owned());
                start = i + 1;
            }
        }
        out.push(piece[start..].to_owned());
    }
    out
}

fn exe_extensions(value: Option<&str>) -> &str {
    value.unwrap_or(".COM;.EXE;.BAT;.CMD")
}

fn temp_var<'a>(temps: &'a [(String, String)], key: &str) -> Option<&'a str> {
    temps.iter().rev()
        .find(|(k, _)| if path::IS_WIN { k.eq_ignore_ascii_case(key) } else { k == key })
        .map(|(_, v)| v.as_str())
}

fn temp_path(temps: &[(String, String)]) -> Option<&str> {
    temp_var(temps, "PATH")
}

fn same_command_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || (path::IS_WIN && a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
}

pub(super) fn find_exe_variant(p: &std::path::Path, sh: &Shell) -> Option<PathBuf> {
    let ext = if path::IS_WIN { sh.get_str("PATHEXT") } else { None };
    find_exe(p, exe_extensions(ext.as_deref()))
}

/// Find one executable per PATH entry. A full filename works independently of PATHEXT.
pub(crate) fn find_exe(p: &std::path::Path, extensions: &str) -> Option<PathBuf> {
    if !path::IS_WIN {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let m = p.metadata().ok()?;
        #[cfg(unix)]
        if m.permissions().mode() & 0o111 == 0 { return None; }
        return m.is_file().then(|| p.to_path_buf());
    }
    if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
        if (native_extension(ext) || extension_list(extensions).any(|e| e[1..].eq_ignore_ascii_case(ext)))
            && p.is_file()
        {
            return Some(p.to_path_buf());
        }
    }
    for e in extension_list(extensions) {
        let mut s = p.as_os_str().to_owned();
        s.push(e);
        let c = PathBuf::from(s);
        if c.is_file() {
            return Some(c);
        }
    }
    if p.is_file() && shebang_line(p).is_some() {
        return Some(p.to_path_buf());
    }
    None
}

pub(crate) fn extension_list(list: &str) -> impl Iterator<Item = &str> {
    list.split(';').map(str::trim)
        .filter(|s| s.len() > 1 && s.starts_with('.') && !s.contains(['/', '\\', ':']))
}

pub(crate) fn native_extension(ext: &str) -> bool {
    ["exe", "com", "bat", "cmd", "ps1"].iter().any(|s| s.eq_ignore_ascii_case(ext))
}

pub fn script_text(bytes: Vec<u8>) -> Result<String, &'static str> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let err = "invalid UTF-16 script";
        if bytes.len() % 2 != 0 { return Err(err); }
        let little = bytes[0] == 0xff;
        let words = bytes[2..].chunks_exact(2).map(|w| {
            if little { u16::from_le_bytes([w[0],w[1]]) } else { u16::from_be_bytes([w[0],w[1]]) }
        });
        let text: String = char::decode_utf16(words).collect::<Result<_, _>>().map_err(|_| err)?;
        if text.contains('\0') { return Err(err); }
        Ok(encode_raw_vec(text.into_bytes()))
    } else {
        let mut text = encode_raw_vec(bytes);
        if text.starts_with('\u{feff}') { text.remove(0); }
        Ok(text)
    }
}

// Only explicitly addressed extensionless files and shell scripts qualify.
// Never turn arbitrary data on PATH into a command.
fn plain_script(p: &std::path::Path) -> bool {
    if !path::IS_WIN || p.extension().is_some_and(|e| !["sh","bash","fsh"].iter().any(|x| e.eq_ignore_ascii_case(x)))
        || !p.is_file() { return false; }
    let Ok(file) = File::open(p) else { return false };
    // Bound speculative reads of unknown binaries before falling back.
    let mut bytes = Vec::new();
    if file.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes).is_err()
        || bytes.len() > 16 * 1024 * 1024 { return false; }
    if bytes.starts_with(b"MZ") || bytes.starts_with(b"\x7fELF") || bytes.starts_with(b"PK\x03\x04") { return false; }
    let Ok(text) = script_text(bytes) else { return false };
    !has_raw_bytes(&text) && !text.contains('\0') && !text.trim().is_empty()
}

fn shebang_line(p: &std::path::Path) -> Option<String> {
    let mut buf = [0; 1024];
    let n = File::open(p).ok()?.read(&mut buf).ok()?;
    let bytes = &buf[..n];
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let line = bytes.strip_prefix(b"#!")?.split(|&b| b == b'\n').next()?;
    if n == buf.len() && !bytes.contains(&b'\n') {
        return None;
    }
    Some(std::str::from_utf8(line).ok()?.trim().to_owned())
}

fn native_command(
    p: &std::path::Path, sh: &Shell, temps: &[(String, String)], clear_env: bool,
) -> Result<(std::process::Command, bool), String> {
    use std::process::Command;

    if p.extension().and_then(|s| s.to_str()).is_some_and(|ext| native_extension(ext) && !ext.eq_ignore_ascii_case("ps1")) {
        return Ok((Command::new(p), false));
    }
    let pathv = sh.lookup_var("PATH", temps, clear_env).unwrap_or_default();
    let extensions = sh.lookup_var("PATHEXT", temps, clear_env);
    let exts = exe_extensions(extensions.as_deref());
    let find = |name| find_on_path(&sh.cwd, &pathv, name, exts).next();
    let is_ps1 = |p: &std::path::Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ps1"));
    let mut own_script = false;
    let mut cmd;
    if is_ps1(p) {
        // Defer interpreter selection until the effective child environment is complete.
        cmd = Command::new(p);
    } else if !p.extension().and_then(|s| s.to_str()).is_some_and(native_extension) {
        if let Some(line) = shebang_line(p) {
            let bad = || format!("invalid shebang in {}", p.display());
            let (program, argument) = line.split_once(char::is_whitespace)
                .map_or((line.as_str(), ""), |(p, a)| (p, a.trim()));
            let mut program = program.to_owned();
            let mut args = Vec::new();
            if program == "env" || win_unix_bin_cmd(&program) == Some("env") {
                if let Some(split) = argument.strip_prefix("-S ").or_else(|| argument.strip_prefix("-S\t")) {
                    args = runtime::dates::split_env_string(split, &|k| sh.lookup_var(k, temps, clear_env))?;
                } else if !argument.is_empty() && !argument.contains(char::is_whitespace) {
                    args.push(argument.to_owned());
                }
                if args.first().is_none_or(|a| a.starts_with('-')) {
                    return Err(bad());
                }
                program = args.remove(0);
            } else if !argument.is_empty() {
                args.push(argument.to_owned());
            }
            if program.is_empty() { return Err(bad()); }
            let basename = program.rsplit(['/', '\\']).next().unwrap_or_default();
            let setting = sh.lookup_var("FLASH_SH_SELF_SH", temps, clear_env);
            let explicit_unix_shell = win_unix_bin_cmd(&program).is_some() && matches!(basename, "sh" | "bash");
            own_script = (self_shell_with(basename, setting.as_deref())
                && (!path::is_explicit(&program) || explicit_unix_shell || (basename == "fsh" && win_unix_bin_cmd(&program).is_some())))
                || basename == "flash-sh" && !path::is_explicit(&program);
            let interp = if own_script {
                self_exe()?
            } else {
                let found = if path::is_explicit(&program) {
                    let literal = find_exe(&path::resolve(&sh.cwd, &program), exts);
                    if win_unix_bin_cmd(&program).is_some() { literal.or_else(|| find(basename)) } else { literal }
                } else {
                    find(&program)
                };
                found.ok_or_else(|| format!("shebang interpreter {program} not found"))?
            };
            // Script-to-script chains are not supported. Do not pass the script as a native executable.
            if !own_script && (is_ps1(&interp) || shebang_line(&interp).is_some()) {
                return Err(format!("shebang interpreter {program} is a script"));
            }
            cmd = Command::new(interp);
            cmd.args(args).arg(p);
        } else if plain_script(p) {
            cmd = Command::new(self_exe()?);
            cmd.arg(p);
            own_script = true;
        } else {
            cmd = Command::new(p);
        }
    } else {
        cmd = Command::new(p);
    }
    Ok((cmd, own_script))
}

pub(crate) fn find_on_path<'a>(
    cwd: &'a std::path::Path, pathv: &str, name: &'a str, extensions: &'a str,
) -> impl Iterator<Item = PathBuf> + 'a {
    split_path_list(pathv).into_iter().filter(|d| !path::IS_WIN || !d.is_empty())
        .filter_map(move |d| {
            let dir = if d.is_empty() { cwd.to_path_buf() } else { path::resolve(cwd, &d) };
            find_exe(&path::join_raw(&dir, name), extensions)
        })
}
