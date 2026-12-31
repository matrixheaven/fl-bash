use super::completion;
use crate::shell::{Io, Shell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

#[derive(Clone, Copy, Default)]
pub(super) struct Settings {
    pub colors: Option<Theme>,
    pub highlight: bool,
    pub suggest: bool,
    pub menu: bool,
    pub git: bool,
    pub paste: bool,
    pub integration: Option<Host>,
    pub async_output: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Theme {
    Dark,
    Light,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Host {
    WindowsTerminal,
    VsCode,
}

impl Settings {
    pub fn read(sh: &Shell) -> Self {
        // Apply the interactive default only when unset. An explicit list
        // (including the empty string) replaces it, and never changes the environment.
        let configured = sh.get_str("FSH_MODERN");
        let value = configured.as_deref().unwrap_or("highlight,suggest,menu,integration");
        let flags: Vec<_> = value.split(',').map(str::trim).collect();
        let on =
            |flag| !flags.contains(&"off") && (flags.contains(&"all") || flags.contains(&flag));
        let host = match sh.get_str("FSH_TERMINAL").as_deref() {
            Some("windows-terminal") => Some(Host::WindowsTerminal),
            Some("vscode") => Some(Host::VsCode),
            Some("none") => None,
            _ if sh.get_str("TERM_PROGRAM").as_deref() == Some("vscode") => Some(Host::VsCode),
            _ if sh.get_str("WT_SESSION").is_some_and(|s| !s.is_empty()) => {
                Some(Host::WindowsTerminal)
            }
            _ => None,
        };
        let colors = if !sh.get_str("NO_COLOR").unwrap_or_default().is_empty() {
            None
        } else {
            match sh.get_str("FSH_THEME").as_deref() {
                Some("none") => None,
                Some("light") => Some(Theme::Light),
                _ => Some(Theme::Dark),
            }
        };
        Self {
            colors,
            highlight: on("highlight") && colors.is_some(),
            suggest: on("suggest"),
            menu: on("menu"),
            git: on("git"),
            paste: on("paste") && host.is_some(),
            integration: on("integration").then_some(host).flatten(),
            async_output: on("async-output"),
        }
    }

    pub fn needs_event(self) -> bool {
        self.highlight || self.menu || self.git || self.async_output
    }
}

impl Host {
    pub fn prompt(self, cwd: &Path, continued: bool) -> String {
        if continued {
            return if self == Self::VsCode {
                "\x1b]633;F\x07".into()
            } else {
                String::new()
            };
        }
        let path = cwd.to_string_lossy();
        if self == Self::VsCode {
            format!(
                "\x1b]633;P;Cwd={}\x07\x1b]633;A\x07",
                escape_property(&path, false)
            )
        } else {
            format!(
                "\x1b]9;9;\"{}\"\x07\x1b]133;A\x07",
                escape_property(&path, true)
            )
        }
    }

    pub fn after_prompt(self, continued: bool) -> &'static str {
        match (self, continued) {
            (Self::VsCode, true) => "\x1b]633;G\x07",
            (Self::VsCode, false) => "\x1b]633;B\x07",
            (Self::WindowsTerminal, false) => "\x1b]133;B\x07",
            _ => "",
        }
    }

    pub fn command_start(self) -> &'static str {
        match self {
            Self::VsCode => "\x1b]633;C\x07",
            Self::WindowsTerminal => "\x1b]133;C\x07",
        }
    }

    pub fn command_end(self, status: Option<i32>) -> String {
        let osc = if self == Self::VsCode { 633 } else { 133 };
        match status {
            Some(code) => format!("\x1b]{osc};D;{code}\x07"),
            None => format!("\x1b]{osc};D\x07"),
        }
    }
}

fn escape_property(path: &str, windows_terminal: bool) -> String {
    use std::fmt::Write as _;
    let mut safe = String::new();
    for c in path.chars() {
        if windows_terminal && (c.is_control() || matches!(c, '"' | ';' | '%')) {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(safe, "%{b:02X}");
            }
        } else if !windows_terminal && (c.is_control() || c == ';') {
            for b in c.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(safe, "\\x{b:02x}");
            }
        } else if !windows_terminal && c == '\\' {
            safe.push_str("\\\\");
        } else {
            safe.push(c);
        }
    }
    safe
}

// Auto-reset event. Each wake drains every ready source, so coalescing
// multiple writes or worker completions cannot lose a notification.
pub(super) struct Wake(HANDLE);
// Windows event objects are shared across threads. The last Arc closes it.
unsafe impl Send for Wake {}
unsafe impl Sync for Wake {}

impl Wake {
    fn new() -> Option<Arc<Self>> {
        let h = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        (!h.is_null()).then(|| Arc::new(Self(h)))
    }

    pub fn handle(&self) -> HANDLE {
        self.0
    }

    pub fn notify(&self) {
        unsafe {
            SetEvent(self.0);
        }
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct Task<T> {
    response: mpsc::Receiver<T>,
    cancel: Arc<AtomicBool>,
}

impl<T: Send + 'static> Task<T> {
    fn start(wake: &Arc<Wake>, f: impl FnOnce(&AtomicBool) -> T + Send + 'static) -> Option<Self> {
        let (tx, response) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let wake = wake.clone();
        std::thread::Builder::new()
            .spawn(move || {
                let answer = f(&stop);
                let _ = tx.send(answer);
                wake.notify();
            })
            .ok()?;
        Some(Self { response, cancel })
    }

    fn take(slot: &mut Option<Self>) -> Option<T> {
        let task = slot.as_ref()?;
        match task.response.try_recv() {
            Ok(value) => {
                *slot = None;
                Some(value)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                *slot = None;
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

type GitResult = (u64, GitKey, Option<String>, bool);
type CompletionResult = (u64, Option<completion::Matches>, String, usize);
type LookupResult = (u64, String, bool);

struct CompletionRequest {
    work: completion::Work,
    text: String,
    cursor: usize,
    generation: u64,
}

#[derive(Default)]
pub(super) struct Session {
    pub(super) preferences: completion::rank::Preferences,
    wake: Option<Arc<Wake>>,
    pub(super) cache: completion::project::Cache,
    completion: Option<Task<CompletionResult>>,
    ready_completion: Option<CompletionResult>,
    queued_completion: Option<CompletionRequest>,
    lookup: Option<Task<LookupResult>>,
    known: VecDeque<(String, bool)>,
    git: Option<Task<GitResult>>,
    git_key: Option<GitKey>,
    git_epoch: u64,
    lookup_epoch: u64,
    git_cache: VecDeque<(GitKey, Instant, Option<String>)>,
    generation: u64,
}

impl Session {
    pub fn wake(&mut self) -> Option<&Arc<Wake>> {
        if self.wake.is_none() {
            self.wake = Wake::new();
        }
        self.wake.as_ref()
    }

    pub fn collect(&mut self) {
        if let Some(value) = Task::take(&mut self.completion) {
            if value.0 == self.generation {
                self.ready_completion = Some(value);
            }
        }
        if self.completion.is_none() {
            if let Some(request) = self.queued_completion.take() {
                self.start_completion(request);
            }
        }
        if let Some((epoch, name, exists)) = Task::take(&mut self.lookup) {
            if epoch == self.lookup_epoch {
                if self.known.len() == 128 {
                    self.known.pop_front();
                }
                self.known.push_back((name, exists));
            }
        }
        if let Some((epoch, key, value, cancelled)) = Task::take(&mut self.git) {
            if !cancelled && epoch == self.git_epoch {
                self.git_cache.retain(|(k, _, _)| k != &key);
                if self.git_cache.len() == 32 {
                    self.git_cache.pop_front();
                }
                self.git_cache.push_back((key, Instant::now(), value));
            }
        }
    }

    pub fn begin_edit(&mut self) {
        self.invalidate_completion();
        if let Some(task) = &self.lookup {
            task.cancel();
        }
        self.lookup_epoch = self.lookup_epoch.wrapping_add(1);
        self.known.clear();
    }

    pub fn invalidate_completion(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.ready_completion = None;
        self.queued_completion = None;
        if let Some(task) = &self.completion {
            task.cancel();
        }
    }

    pub fn complete(&mut self, sh: &Shell, io: &Io, text: &str, cursor: usize) {
        if self.completion.as_ref().is_some_and(|task| !task.cancel.load(Relaxed)) { return; }
        let sh = sh.clone();
        let io = io.clone();
        let line = text.to_owned();
        self.enqueue(text, cursor, Box::new(move |cancel, cache| {
            completion::find(&sh, &io, &line, cursor, true, Some(cancel), None, Some(cache))
        }));
    }

    pub fn enqueue(&mut self, text: &str, cursor: usize, work: completion::Work) {
        if self
            .completion
            .as_ref()
            .is_some_and(|task| !task.cancel.load(Relaxed))
        {
            return;
        }
        let request = CompletionRequest {
            work,
            text: text.into(),
            cursor,
            generation: self.generation,
        };
        if self.completion.is_some() {
            self.queued_completion = Some(request);
        } else {
            self.start_completion(request);
        }
    }

    fn start_completion(&mut self, request: CompletionRequest) {
        let cache = self.cache.clone();
        let Some(wake) = self.wake() else {
            return;
        };
        self.completion = Task::start(wake, move |cancel| {
            (
                request.generation,
                (request.work)(cancel, &cache),
                request.text,
                request.cursor,
            )
        });
    }

    pub fn completion_pending(&self) -> bool {
        self.queued_completion.is_some()
            || self.completion.as_ref().is_some_and(|task| !task.cancel.load(Relaxed))
    }

    // Enter can arrive in the same console read as Tab. Give a fast local
    // result a bounded chance to arrive. Never submit an unfinished command
    // if a slow query is still pending.
    pub fn enter_after_tab(&mut self) -> Option<bool> {
        if self.queued_completion.is_some() {
            return Some(false);
        }
        let task = self.completion.as_ref()?;
        if task.cancel.load(Relaxed) {
            return None;
        }
        match task.response.recv_timeout(Duration::from_millis(30)) {
            Ok(result) => {
                self.completion = None;
                if result.0 == self.generation {
                    self.ready_completion = Some(result);
                    return Some(true);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => self.completion = None,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        Some(false)
    }

    // None is a stale or unrelated wake. Some(None) invalidates an open
    // project menu whose last candidate disappeared on refresh.
    pub fn take_completion(&mut self, text: &str, cursor: usize) -> Option<Option<completion::Matches>> {
        self.ready_completion
            .take()
            .filter(|(epoch, _, original, point)| *epoch == self.generation && original == text && *point == cursor)
            .map(|(_, matches, _, _)| matches)
    }

    pub fn unknown_command(&mut self, sh: &Shell, name: &str) -> bool {
        if sh.is_builtin_enabled(name)
            || sh.funcs.contains_key(name)
            || sh
                .aliases_for_parser()
                .is_some_and(|a| a.contains_key(name))
        {
            return false;
        }
        if let Some((_, exists)) = self.known.iter().find(|(n, _)| n == name) {
            return !exists;
        }
        if self.lookup.is_none() {
            let epoch = self.lookup_epoch;
            if let Some(wake) = self.wake() {
                let sh = sh.clone();
                let name = name.to_owned();
                self.lookup = Task::start(wake, move |cancel| {
                    let exists = cancel.load(Relaxed)
                        || !matches!(sh.resolve_command(&name), crate::shell::Resolved::NotFound);
                    (epoch, name, exists)
                });
            }
        }
        false
    }

    pub fn after_command(&mut self, cwd: &Path) {
        if let Some(task) = &self.git {
            task.cancel();
        }
        self.git_epoch = self.git_epoch.wrapping_add(1);
        for (key, at, _) in &mut self.git_cache {
            if key.cwd == cwd {
                *at -= Duration::from_secs(2);
            }
        }
    }

    pub fn git_label(&self, key: &GitKey) -> Option<&str> {
        self.git_cache
            .iter()
            .find(|(k, _, _)| k == key)
            .and_then(|(_, _, value)| value.as_deref())
    }

    // Return false if an older query must finish before the current one
    // can start. The wake from that worker retries the newest directory.
    pub fn refresh_git(&mut self, key: &GitKey) -> bool {
        if let Some(task) = &self.git {
            if self.git_key.as_ref() == Some(key) && !task.cancel.load(Relaxed) {
                return true;
            }
            task.cancel();
            return false;
        }
        if self
            .git_cache
            .iter()
            .any(|(k, at, _)| k == key && at.elapsed() < Duration::from_secs(2))
        {
            return true;
        }
        let epoch = self.git_epoch;
        if let Some(wake) = self.wake() {
            let key = key.clone();
            let query = key.clone();
            self.git = Task::start(wake, move |cancel| {
                let value = git_status(&query, cancel);
                (epoch, query, value, cancel.load(Relaxed))
            });
            self.git_key = Some(key);
        }
        true
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct GitKey {
    cwd: PathBuf,
    path: String,
}

impl GitKey {
    pub fn new(sh: &Shell) -> Self {
        Self {
            cwd: sh.cwd.clone(),
            path: sh.get_str("PATH").unwrap_or_default(),
        }
    }
}

fn git_status(key: &GitKey, cancel: &AtomicBool) -> Option<String> {
    use std::io::Read as _;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;

    let deadline = Instant::now() + Duration::from_millis(750);
    // Search only the shell's PATH, and pass an absolute executable path.
    let exe = crate::shell::split_path_list(&key.path)
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(|p| crate::path::resolve(&key.cwd, &p).join("git.exe"))
        .take_while(|_| !cancel.load(Relaxed) && Instant::now() < deadline)
        .find(|p| p.is_absolute() && p.is_file())?;
    if cancel.load(Relaxed) || Instant::now() >= deadline {
        return None;
    }
    // Git can be our first child and the editor thread can exit while the
    // query is still running. Use the shell's usual process-lifetime job.
    crate::proc::ensure_job();
    let mut child = Command::new(exe)
        .current_dir(&key.cwd)
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
            "--ignore-submodules=all",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut output = Vec::new();
    let mut block = [0; 4096];
    let mut exit = None;
    let mut capped = false;
    while !cancel.load(Relaxed) && Instant::now() < deadline {
        let mut ready = 0;
        let ok = unsafe {
            PeekNamedPipe(
                stdout.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut ready,
                std::ptr::null_mut(),
            )
        } != 0;
        if ok && ready != 0 {
            let cap = (ready as usize).min(block.len());
            match stdout.read(&mut block[..cap]) {
                Ok(n) => output.extend_from_slice(&block[..n]),
                Err(_) => break,
            }
            if output.len() >= 65536 {
                capped = true;
                break;
            }
        } else {
            match child.try_wait() {
                Ok(Some(code)) => {
                    exit = Some(code.success());
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(15)),
                Err(_) => break,
            }
        }
    }
    if exit.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if exit == Some(true) || capped {
        git_label(&String::from_utf8_lossy(&output))
    } else {
        None
    }
}

fn git_label(status: &str) -> Option<String> {
    let mut head = "";
    let mut oid = "";
    let mut dirty = false;
    for line in status.lines() {
        if let Some(name) = line.strip_prefix("# branch.head ") {
            head = name;
        } else if let Some(id) = line.strip_prefix("# branch.oid ") {
            oid = id;
        } else if !line.starts_with('#') && !line.is_empty() {
            dirty = true;
        }
    }
    if head.is_empty() {
        return None;
    }
    let head = if head == "(detached)" {
        oid.get(..8).unwrap_or(oid)
    } else {
        head
    };
    let safe: String = head.chars().filter(|c| !c.is_control()).take(64).collect();
    Some(format!(" [{safe}{}] ", if dirty { "*" } else { "" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_directory_result_requires_same_edit_and_cursor() {
        let mut sh = Shell::new("fsh", Vec::new());
        sh.cwd = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let io = Io::from_std();
        let line = "cd sr";
        let result = |epoch| {
            let matches = completion::find(&sh, &io, line, line.len(), true, None, None, None).unwrap();
            assert_eq!(matches.insert, "src/");
            (epoch, Some(matches), line.to_owned(), line.len())
        };
        // Hold a real directory result until the input generation has changed.
        let mut session = Session::default();
        let (tx, response) = mpsc::channel();
        session.completion = Some(Task { response, cancel: Arc::new(AtomicBool::new(false)) });
        let old = result(session.generation);
        session.invalidate_completion();
        tx.send(old).ok().unwrap();
        session.collect();
        assert!(session.ready_completion.is_none());
        for (text, point) in [("cd xx", line.len()), (line, 3)] {
            session.ready_completion = Some(result(session.generation));
            assert!(session.take_completion(text, point).is_none());
        }
        session.ready_completion = Some(result(session.generation));
        assert!(matches!(session.take_completion(line, line.len()), Some(Some(_))));
        session.ready_completion = Some((session.generation, None, line.into(), line.len()));
        assert!(matches!(session.take_completion(line, line.len()), Some(None)));
    }

    #[test]
    fn git_status_and_control_escaping() {
        assert_eq!(
            git_label("# branch.oid 123456789abc\n# branch.head (detached)\n? z\n").as_deref(),
            Some(" [12345678*] ")
        );
        assert_eq!(
            git_label("# branch.head 中文\x1b\n").as_deref(),
            Some(" [中文] ")
        );
        assert_eq!(git_label(""), None);
        assert_eq!(
            escape_property("C:\\a;\x07\u{009c}", false),
            "C:\\\\a\\x3b\\x07\\xc2\\x9c"
        );
        assert_eq!(
            escape_property("C:\\a;\x07\u{009c}", true),
            "C:\\a%3B%07%C2%9C"
        );
    }
}
