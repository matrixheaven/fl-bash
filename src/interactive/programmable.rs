//! Completion specifications. A registered function is invoked only by an explicit completion request.
use crate::shell::{Io, Shell};
use crate::shell::Value;
use std::collections::{BTreeMap, BTreeSet};

const OPTIONS: &[&str] = &["bashdefault", "default", "dirnames", "filenames", "fullquote", "noquote", "nosort", "nospace", "plusdirs"];
const ACTIONS: &[&str] = &["alias", "builtin", "command", "directory", "file", "function", "job", "keyword", "variable"];

#[derive(Clone, Default)]
pub(crate) struct CompletionState {
    specs: BTreeMap<String, Spec>,
    active: Option<BTreeSet<String>>,
    callbacks: Vec<String>,
}

#[derive(Clone, Default)]
struct Spec {
    words: Option<String>,
    glob: Option<String>,
    function: Option<String>,
    filter: Option<String>,
    prefix: String,
    suffix: String,
    options: BTreeSet<String>,
    actions: BTreeSet<String>,
}

#[cfg(windows)]
impl CompletionState {
    fn command_spec(&self, name: &str) -> Option<&Spec> {
        self.specs.get(name).or_else(|| self.specs.get(name.rsplit(['/', '\\']).next()?))
    }

    pub(super) fn registered(&self, name: &str) -> bool {
        self.command_spec(name).is_some()
    }
}

fn error(sh: &Shell, io: &Io, name: &str, message: &str) -> i32 {
    sh.err_kv(io, name, &message);
    2
}

pub(crate) fn builtin(sh: &mut Shell, name: &str, args: &[String], io: &Io) -> i32 {
    let mut spec = Spec::default();
    let mut index = 0;
    let mut print = false;
    let mut remove = false;
    let mut dest = None;
    let mut clear = BTreeSet::new();
    let mut special = None;
    while let Some(arg) = args.get(index) {
        if arg == "--" { index += 1; break; }
        if !arg.starts_with(['-', '+']) || arg.len() == 1 { break; }
        let mut flags = arg[1..].char_indices().peekable();
        while let Some((offset, flag)) = flags.next() {
            if matches!(flag, 'A' | 'W' | 'F' | 'G' | 'X' | 'P' | 'S' | 'o' | 'V') {
                let value = if let Some(&(next, _)) = flags.peek() { &arg[next + 1..] }
                    else { index += 1; match args.get(index) { Some(s) => s, None => return error(sh, io, name, "option requires an argument") } };
                if arg.starts_with('+') && (name != "compopt" || flag != 'o') {
                    return error(sh, io, name, "invalid option");
                }
                match flag {
                    'A' if ACTIONS.contains(&value) => { spec.actions.insert(value.into()); }
                    'W' => spec.words = Some(value.into()),
                    'F' => spec.function = Some(value.into()),
                    'G' => spec.glob = Some(value.into()),
                    'X' => spec.filter = Some(value.into()),
                    'P' => spec.prefix = value.into(),
                    'S' => spec.suffix = value.into(),
                    'V' if name == "compgen" && crate::parser::is_name(value) => dest = Some(value),
                    'o' if OPTIONS.contains(&value) => {
                        if arg.starts_with('+') { spec.options.remove(value); clear.insert(value.to_owned()); }
                        else { clear.remove(value); spec.options.insert(value.to_owned()); }
                    }
                    _ => return error(sh, io, name, &format!("{value}: invalid action or option")),
                }
                if name == "compopt" && flag != 'o' { return error(sh, io, name, "expected -o or +o"); }
                break;
            }
            if arg.starts_with('+') { return error(sh, io, name, "invalid option"); }
            let action = match flag {
                'a' => "alias", 'b' => "builtin", 'c' => "command", 'd' => "directory", 'f' => "file",
                'j' => "job", 'k' => "keyword", 'v' => "variable",
                'p' if name == "complete" => { print = true; continue; }
                'r' if name == "complete" => { remove = true; continue; }
                'D' | 'E' | 'I' if name != "compgen" => { special = Some(&arg[offset + 1..offset + 2]); continue; }
                _ => return error(sh, io, name, &format!("-{flag}: unsupported option")),
            };
            if name == "compopt" { return error(sh, io, name, "expected -o or +o"); }
            spec.actions.insert(action.into());
        }
        index += 1;
    }
    let mut names: Vec<_> = args[index..].iter().map(String::as_str).collect();
    if let Some(key) = special { names.push(match key { "D" => "-D", "E" => "-E", _ => "-I" }); }
    if name == "compgen" {
        if names.len() > 1 { return error(sh, io, name, "expected one prefix"); }
        let prefix = names.first().copied().unwrap_or("");
        let mut hits = spec.generate(sh, prefix, None, &[prefix.to_owned()], false);
        if spec.function.is_some() {
            let Some(reply) = spec.callback(sh, io, prefix, None) else { return 1 };
            hits.extend(reply);
        }
        let hits = spec.finish(hits, prefix);
        let status = i32::from(hits.is_empty() && !args.is_empty());
        if let Some(var) = dest {
            if let Err(err) = sh.set_array(var, hits) { sh.err_kv(io, name, &err); return 1; }
        } else {
            for item in &hits { io.outf(format_args!("{item}\n")); }
        }
        return status;
    }
    let unchanged = spec.actions.is_empty() && spec.words.is_none() && spec.function.is_none() && spec.glob.is_none()
        && spec.filter.is_none() && spec.prefix.is_empty() && spec.suffix.is_empty() && spec.options.is_empty();
    let state = &mut sh.rare.get_or_insert_with(Default::default).completion;
    if name == "compopt" {
        let change = |options: &mut BTreeSet<String>| {
            for o in &clear { options.remove(o); }
            options.extend(spec.options.iter().cloned());
        };
        if names.is_empty() {
            let Some(active) = state.active.as_mut() else {
                sh.err_kv(io, name, &"not currently executing completion function");
                return 1;
            };
            change(active);
            return 0;
        }
        let mut status = 0;
        for n in names {
            if let Some(existing) = state.specs.get_mut(n) {
                if unchanged && clear.is_empty() { print_spec(io, n, existing, true); }
                else { change(&mut existing.options); }
            } else { io.errf(format_args!("compopt: {n}: no completion specification\n")); status = 1; }
        }
        return status;
    }
    if remove && names.is_empty() { state.specs.clear(); return 0; }
    if (print || unchanged) && names.is_empty() {
        for (n, existing) in &state.specs { print_spec(io, n, existing, false); }
        return 0;
    }
    if names.is_empty() { return error(sh, io, name, "expected a command name"); }
    let mut status = 0;
    for n in names {
        if remove {
            if state.specs.remove(n).is_none() { status = 1; }
        } else if print || unchanged {
            if let Some(existing) = state.specs.get(n) { print_spec(io, n, existing, false); }
            else { status = 1; }
        } else {
            state.specs.insert(n.into(), spec.clone());
        }
    }
    status
}

fn print_spec(io: &Io, name: &str, spec: &Spec, options_only: bool) {
    use std::fmt::Write;
    let quote = crate::builtins::shell_quote;
    let mut out = if options_only { "compopt" } else { "complete" }.to_owned();
    for opt in OPTIONS {
        if spec.options.contains(*opt) { let _ = write!(out, " -o {opt}"); }
        else if options_only { let _ = write!(out, " +o {opt}"); }
    }
    if !options_only {
        for action in &spec.actions { let _ = write!(out, " -A {action}"); }
        for (flag, value) in [('W', spec.words.as_deref()), ('G', spec.glob.as_deref()), ('F', spec.function.as_deref()),
            ('X', spec.filter.as_deref()), ('P', Some(spec.prefix.as_str()).filter(|s| !s.is_empty())),
            ('S', Some(spec.suffix.as_str()).filter(|s| !s.is_empty()))]
        {
            if let Some(value) = value { let _ = write!(out, " -{flag} {}", quote(value)); }
        }
    }
    let _ = writeln!(out, " {}", if matches!(name, "-D" | "-E" | "-I") { name.into() } else { quote(name) });
    io.out(&out);
}

// -W is a literal word list with shell-style quotes and escapes. It never
// reinterprets substitutions from configuration or from the input buffer.
fn word_list(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (None, '\'' | '"') => { quote = Some(c); started = true; }
            (None | Some('"'), '\\') => { word.push(chars.next().unwrap_or(c)); started = true; }
            (None, c) if c.is_ascii_whitespace() => {
                if started { words.push(std::mem::take(&mut word)); started = false; }
            }
            _ => { word.push(c); started = true; }
        }
    }
    if started { words.push(word); }
    words
}

// Only filter filename candidates, before merging callback replies and words.
// Directories remain navigable even when their names have ignored suffixes.
pub(super) fn filter_files(sh: &Shell, files: &mut Vec<(String, bool)>) {
    let Some(ignore) = sh.get_str("FIGNORE").filter(|s| !s.is_empty()) else { return };
    let keep = |(name, dir): &(String, bool)| *dir || !ignore.split(':')
        .any(|s| !s.is_empty() && name.len() > s.len() && name.ends_with(s));
    if sh.opts.shopt_enabled("force_fignore") || files.iter().any(keep) {
        files.retain(keep);
    }
}

type Cancel<'a> = Option<&'a std::sync::atomic::AtomicBool>;

pub(super) fn paths<'a>(sh: &Shell, value: &str, cancel: Cancel<'a>) -> impl Iterator<Item=(String, bool)> + 'a {
    let value = if crate::path::IS_WIN { value.replace('\\', "/") } else { value.to_owned() };
    let split = value.rfind('/').map_or_else(|| if crate::path::IS_WIN && value.as_bytes().get(1) == Some(&b':') { 2 } else { 0 }, |i| i + 1);
    let (head, tail) = value.split_at(split);
    let root = if let Some(part) = head.strip_prefix("~/") {
        super::home(sh).map(|home| home.join(part))
    } else { Some(crate::path::resolve(&sh.cwd, if head.is_empty() { "." } else { head })) };
    let head = head.to_owned();
    let tail = if crate::path::IS_WIN { tail.to_lowercase() } else { tail.to_owned() };
    root.and_then(|path| std::fs::read_dir(path).ok()).into_iter().flatten().flatten()
        .take_while(move |_| !cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)))
        .filter_map(move |entry| {
            let name = crate::shell::encode_os_str(&entry.file_name(), false);
            if name.starts_with('.') && !tail.starts_with('.') { return None; }
            if crate::path::IS_WIN {
                if !name.to_lowercase().starts_with(&tail) { return None; }
            } else if !name.starts_with(&tail) { return None; }
            let directory = entry.file_type().is_ok_and(|f| f.is_dir() || f.is_symlink() && entry.path().is_dir());
            Some((format!("{head}{name}"), directory))
        })
}

impl Spec {
    fn callback(&mut self, sh: &Shell, io: &Io, prefix: &str, request: Option<&Request<'_>>) -> Option<Vec<String>> {
        let name = self.function.as_ref()?;
        let Some(function) = sh.funcs.get(name).cloned() else {
            if request.is_none() { sh.errf(io, format_args!("compgen: {name}: function not found")); }
            return None;
        };
        let mut child = sh.subshell_clone();
        let state = &mut child.rare.get_or_insert_with(Default::default).completion;
        if state.callbacks.contains(name) || state.callbacks.len() >= 32 {
            if request.is_none() { sh.errmsg(io, "compgen: recursive completion function"); }
            return None;
        }
        state.callbacks.push(name.clone());
        state.active = Some(self.options.clone());
        // Standalone compgen has a prefix but no live editor or command line.
        let (command, prev, line, point, index, words) = match request {
            Some(r) => {
                let prev = r.index.checked_sub(1).and_then(|i| r.words.get(i)).map_or("", String::as_str);
                (r.words.first()?.as_str(), prev, r.line, r.cursor, r.index as i64, r.words.to_vec())
            }
            None => ("compgen", "", "", 0, -1, Vec::new()),
        };
        let params = vec![command.into(), prefix.into(), prev.into()];
        child.locals.push(Some(crate::shell::HashMap::default()));
        let locals = child.locals.last_mut()?.as_mut()?;
        for name in ["COMP_LINE", "COMP_POINT", "COMP_CWORD", "COMP_WORDS", "COMPREPLY", "COMP_TYPE", "COMP_KEY"] {
            locals.insert(name.into(), crate::shell::Var::new(String::new()));
        }
        child.set_var_str("COMP_LINE", line).ok()?;
        child.set_var_int("COMP_POINT", point as i64).ok()?;
        child.set_var_int("COMP_CWORD", index).ok()?;
        child.set_var_int("COMP_TYPE", 9).ok()?;
        child.set_var_int("COMP_KEY", 9).ok()?;
        child.set_array("COMP_WORDS", words).ok()?;
        child.set_array("COMPREPLY", Vec::new()).ok()?;
        let mut redirected = io.clone();
        if request.is_some() {
            let null = std::fs::OpenOptions::new().read(true).write(true)
                .open(if cfg!(windows) { "NUL" } else { "/dev/null" }).ok().map(std::sync::Arc::new);
            for fd in 0..3 { redirected.set_fd(fd, null.clone()); }
        }
        let _ = child.call_function_owned(name, function, params, &mut redirected);
        if let Some(active) = child.rare.as_mut().and_then(|r| r.completion.active.take()) {
            self.options = active;
        }
        Some(match child.lookup("COMPREPLY").map(|v| &v.val) {
            Some(Value::Arr(array)) => array.values().cloned().collect(),
            Some(Value::Str(value)) if !value.is_empty() => vec![value.clone()],
            _ => Vec::new(),
        })
    }

    fn generate(&self, sh: &Shell, prefix: &str, cancel: Cancel<'_>, prefixes: &[String], interactive: bool) -> Vec<String> {
        let filenames = || prefixes.iter().flat_map(|p| paths(sh, p, cancel));
        let mut hits = self.words.as_deref().map_or_else(Vec::new, word_list);
        if let Some(glob) = &self.glob {
            hits.extend(sh.glob(&glob.chars().map(|c| (c, false)).collect::<Vec<_>>()));
        }
        let mut files = Vec::new();
        for action in &self.actions {
            match action.as_str() {
                "file" | "directory" => files.extend(filenames().filter(|(_, dir)| *dir || action == "file")),
                "alias" => hits.extend(sh.aliases_for_parser().into_iter().flat_map(|a| a.into_keys())),
                "function" => hits.extend(sh.funcs.keys().cloned()),
                "job" => hits.extend(sh.jobs.list.iter().filter(|j| !j.procsub).map(|j| j.cmd.clone())),
                "variable" => {
                    hits.extend(sh.globals.keys().cloned());
                    hits.extend(sh.locals.iter().flatten().flat_map(|frame| frame.keys().cloned()));
                }
                "keyword" => hits.extend("if then else elif fi case esac for select while until do done in function time coproc".split(' ').map(str::to_owned)),
                "builtin" | "command" => {
                    hits.extend(crate::builtins::BUILTINS.split(' ').filter(|n| sh.is_builtin_enabled(n)).map(str::to_owned));
                    if action == "command" {
                        hits.extend(crate::applets::names().split_ascii_whitespace().map(str::to_owned));
                        hits.extend(sh.funcs.keys().cloned());
                        hits.extend(sh.aliases_for_parser().into_iter().flat_map(|a| a.into_keys()));
                        if prefix.contains('/') || crate::path::IS_WIN && prefix.contains('\\') {
                            files.extend(filenames());
                        }
                        else {
                            for dir in sh.get_str("PATH").into_iter().flat_map(|s| crate::shell::split_path_list(&s)) {
                                if let Ok(entries) = std::fs::read_dir(crate::path::resolve(&sh.cwd, &dir)) {
                                    for entry in entries.flatten() {
                                        let n = crate::shell::encode_os_str(&entry.file_name(), false);
                                        if n.starts_with(prefix) && executable(&entry.path()) {
                                            hits.push(n);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        hits.retain(|s| s.starts_with(prefix));
        if interactive { filter_files(sh, &mut files); }
        hits.extend(files.into_iter().map(|(path, _)| path));
        hits
    }

    fn finish(&self, mut hits: Vec<String>, prefix: &str) -> Vec<String> {
        if let Some(filter) = &self.filter {
            let (keep, pattern) = filter.strip_prefix('!').map_or((false, filter.as_str()), |s| (true, s));
            let pattern = crate::pattern::compile_str_ext(&pattern.replace('&', prefix), true);
            hits.retain(|hit| pattern.matches(hit) == keep);
        }
        if !self.prefix.is_empty() || !self.suffix.is_empty() {
            for hit in &mut hits { *hit = format!("{}{}{}", self.prefix, hit, self.suffix); }
        }
        hits
    }
}

fn executable(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        path.extension().and_then(|s| s.to_str()).is_some_and(|ext| ["exe", "com", "bat", "cmd"].iter().any(|e| ext.eq_ignore_ascii_case(e)))
            && path.is_file()
    }
}

pub(super) struct Request<'a> {
    pub line: &'a str,
    pub cursor: usize,
    #[cfg(windows)]
    pub prefix: &'a str,
    #[cfg(windows)]
    pub paths: &'a [String],
    #[cfg(windows)]
    pub cancel: Cancel<'a>,
    pub words: &'a [String],
    pub index: usize,
}

#[cfg(windows)]
pub(super) struct Candidates {
    // A matched but empty -o default spec skips all newer rule layers.
    pub fallback: bool,
    pub items: Vec<String>,
    pub options: BTreeSet<String>,
}

#[cfg(windows)]
pub(super) fn run(sh: &Shell, io: &Io, request: Request<'_>) -> Option<Candidates> {
    if !sh.opts.shopt_enabled("progcomp") { return None; }
    let state = &sh.rare.as_ref()?.completion;
    let specs = &state.specs;
    let command = request.words.first()?.as_str();
    let prefix = request.prefix;
    let mut spec = (if request.index == 0 { specs.get(if prefix.is_empty() { "-E" } else { "-I" }) }
        else { state.command_spec(command) })
        .or_else(|| specs.get("-D"))?.clone();
    let mut hits = spec.generate(sh, prefix, request.cancel, request.paths, true);
    if request.cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) { return None; }
    if let Some(reply) = spec.callback(sh, io, prefix, Some(&request)) {
        hits.extend(reply);
    }
    if spec.options.contains("plusdirs") || hits.is_empty() && spec.options.contains("dirnames") {
        hits.extend(request.paths.iter().flat_map(|p| paths(sh, p, request.cancel)).filter_map(|(path, dir)| dir.then_some(path)));
    }
    if spec.actions.contains("file") || spec.actions.contains("directory") || spec.options.contains("plusdirs") || spec.options.contains("dirnames") {
        spec.options.insert("filenames".into());
    }
    let mut items = spec.finish(hits, prefix);
    if !spec.options.contains("nosort") { items.sort_unstable(); }
    let mut seen = BTreeSet::new();
    items.retain(|item| seen.insert(item.clone()));
    let fallback = items.is_empty() && (spec.options.contains("default") || spec.options.contains("bashdefault"));
    Some(Candidates { fallback, items, options: spec.options })
}
