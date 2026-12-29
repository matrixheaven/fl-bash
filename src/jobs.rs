//! Background jobs (r4): real PIDs, `kill` with signals / job specs, `wait -n`, `jobs`, `disown`.
//!
//! flash-sh runs subshells on threads, so a background job is one of two things:
//! * **Child** – `cmd args &` where `cmd` is an external program or an applet: it is started
//!   directly as a process and `$!` is that process's real PID (like bash).
//! * **Thread** – anything else (`{ ...; } &`, `( ... ) &`, pipelines, functions): it runs on a
//!   thread and gets a shell-side id. Every process the thread starts is recorded in its
//!   [`JobCtl`], so `kill %1` / `kill $!` reach them, and the thread stops at the next command.
use crate::ast::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_ID: AtomicU32 = AtomicU32::new(0);

/// Shell-side id for thread jobs and subshells ($BASHPID). Starts above the usual PID range.
pub fn synthetic_id() -> u32 {
    let base = 4_000_000 + (std::process::id() % 1000) * 1000;
    base + NEXT_ID.fetch_add(1, Ordering::Relaxed) % 1_000_000_000
}

#[derive(Default)]
pub struct JobCtl {
    /// 0 = running normally; otherwise the signal number the job was killed with.
    pub cancel: AtomicI32,
    pub exit_hup: AtomicBool,
    pub children: Mutex<Vec<u32>>,
    pub foreground: Option<Arc<AtomicBool>>,
    pub wait_for_foreground_input: bool,
    pub cooperative: bool,
    #[cfg(windows)]
    pub detached_input: AtomicBool,
    // Positive signal requests a pause. Its negative value means parked.
    pub(crate) pause: AtomicI32,
}

thread_local! {
    static CUR: RefCell<Option<Arc<JobCtl>>> = const { RefCell::new(None) };
}

pub fn current() -> Option<Arc<JobCtl>> {
    CUR.with(|c| c.borrow().clone())
}

pub fn is_foreground() -> bool {
    CUR.with(|slot| slot.borrow().as_ref().is_none_or(|ctl| {
        ctl.foreground.as_ref().is_some_and(|active| active.load(Ordering::Acquire))
    }))
}

/// Connect an auxiliary worker to the foreground interrupt only while its
/// caller is still using the worker's pipe.
pub struct ForegroundPipe(pub Arc<AtomicBool>);

impl Drop for ForegroundPipe {
    fn drop(&mut self) { self.0.store(false, Ordering::Release); }
}

pub fn set_current(c: Option<Arc<JobCtl>>) {
    CUR.with(|x| *x.borrow_mut() = c);
}

/// Signal number the current thread's job was killed with (checked between commands).
pub fn cancelled() -> Option<i32> {
    CUR.with(|c| c.borrow().as_ref().map(|j| j.cancel.load(Ordering::SeqCst)).filter(|&s| s != 0))
}

pub fn pause_checkpoint() {
    let active = CUR.with(|slot| slot.borrow().as_ref().filter(|job| job.pause.load(Ordering::Acquire) != 0).cloned());
    if let Some(job) = active {
        let sig = job.pause.load(Ordering::Acquire);
        if sig > 0 {
            let _ = job.pause.compare_exchange(sig, -sig, Ordering::AcqRel, Ordering::Acquire);
        }
        while job.pause.load(Ordering::Acquire) < 0 && job.cancel.load(Ordering::Acquire) == 0 {
            std::thread::park();
        }
    }
}

pub fn can_pause_script(ao: &AndOr, sh: &crate::shell::Shell) -> bool {
    fn pipeline(p: &Pipeline, sh: &crate::shell::Shell) -> bool {
        p.cmds.len() == 1 && match p.cmds[0].as_ref() {
            // Installing a literal HUP handler does not spawn or block.
            Command::Simple(simple) if simple.words.first().and_then(Word::as_plain).as_deref() == Some("trap") =>
                simple.assigns.is_empty() && simple.redirs.is_empty() && !sh.funcs.contains_key("trap")
                && sh.is_builtin_enabled("trap") && simple.words.len() == 3
                && matches!(simple.words[1].parts.as_slice(), [WordPart::SQ(_)])
                && simple.words[2].as_plain().as_deref() == Some("HUP"),
            Command::Simple(simple) => simple.assigns.is_empty() && simple.redirs.is_empty() &&
                simple.words.first().and_then(Word::as_plain).is_some_and(|name| {
                    !sh.funcs.contains_key(&name) && match name.as_str() {
                        "sleep" => crate::fast::enabled() && matches!(sh.resolve_command(&name), crate::shell::Resolved::Applet),
                        ":" | "read" | "printf" | "echo" => sh.is_builtin_enabled(&name),
                        _ => false,
                    }
                })
                && simple.words.iter().all(|word| word.as_plain().is_some()),
            Command::Compound(Compound::Brace(body) | Compound::Subshell(body, _), redirs) =>
                redirs.is_empty() && body.items.iter().all(|item| !item.background && can_pause_script(&item.cmd, sh)),
            _ => false,
        }
    }
    pipeline(&ao.first, sh) && ao.rest.iter().all(|(_, p)| pipeline(p, sh))
}

#[cfg(windows)]
pub(crate) fn console_stop(io: &crate::shell::Io) {
    if let Some(job) = current().filter(|job| job.cooperative && is_foreground()) {
        if crate::interactive::take_console_suspend(io) {
            let _ = job.pause.compare_exchange(0, TSTP, Ordering::AcqRel, Ordering::Acquire);
        }
    }
}

/// Called when a child process is reaped so its PID is not later signalled after OS PID reuse.
pub fn unnote_child(pid: u32) {
    if let Some(j) = current() {
        let mut v = j.children.lock().unwrap();
        if let Some(i) = v.iter().position(|&p| p == pid) {
            v.swap_remove(i);
        }
    }
}

pub enum Kind {
    // Read-only job metadata visible to `jobs` in a pipeline or $(...).
    Inherited,
    Completed,
    Thread(Option<std::thread::JoinHandle<i32>>),
    Child(crate::proc::Child),
}

pub struct Entry {
    pub num: usize,
    pub pid: u32,
    pub kind: Kind,
    pub ctl: Arc<JobCtl>,
    pub cmd: String,
    pub status: Option<i32>,
    pub reported_stopped: Option<bool>,
    pub procsub: bool,
    pub procsub_input: bool,
}

impl Entry {
    #[cfg(windows)]
    pub fn input_detached(&self) -> bool {
        matches!(&self.kind, Kind::Child(child) if child.detached_input)
            || self.ctl.detached_input.load(Ordering::Acquire)
    }

    pub fn stopped(&self) -> bool {
        self.stop_status().is_some()
    }

    pub fn stop_status(&self) -> Option<i32> {
        let sig = self.ctl.pause.load(Ordering::Acquire);
        (self.status.is_none() && sig < 0).then_some(128 - sig)
    }

    pub fn resume(&self) -> bool {
        if !self.ctl.cooperative { return false; }
        let resumed = self.ctl.pause.swap(0, Ordering::AcqRel) != 0;
        if resumed {
            if let Kind::Thread(Some(thread)) = &self.kind { thread.thread().unpark(); }
        }
        resumed
    }
    /// Non-blocking: has the job finished? Fills `status`.
    pub fn poll(&mut self) -> bool {
        if self.status.is_some() {
            return true;
        }
        let sig = self.ctl.cancel.load(Ordering::SeqCst);
        match &mut self.kind {
            Kind::Inherited | Kind::Completed => {}
            Kind::Thread(h) => {
                if h.as_ref().map_or(true, |h| h.is_finished()) {
                    let st = h.take().map(|h| h.join().unwrap_or(1)).unwrap_or(0);
                    self.status = Some(if sig != 0 { 128 + sig } else { st });
                }
            }
            Kind::Child(c) => {
                if let Ok(Some(s)) = c.try_wait() {
                    crate::proc::unregister(c.id());
                    self.status = Some(crate::proc::status_code(s));
                    self.kind = Kind::Completed;
                }
            }
        }
        self.status.is_some()
    }
    /// Blocking wait.
    pub fn finish(&mut self) -> i32 {
        if let Some(s) = self.status {
            return s;
        }
        let sig = self.ctl.cancel.load(Ordering::SeqCst);
        let st = match &mut self.kind {
            Kind::Inherited | Kind::Completed => return 127,
            Kind::Thread(h) => {
                let st = h.take().map(|h| h.join().unwrap_or(1)).unwrap_or(0);
                let sig = self.ctl.cancel.load(Ordering::SeqCst).max(sig);
                if sig != 0 {
                    128 + sig
                } else {
                    st
                }
            }
            Kind::Child(c) => {
                #[cfg(windows)]
                let r = c.wait_bg();
                #[cfg(not(windows))]
                let r = c.wait();
                let st = r.map(crate::proc::status_code).unwrap_or(1);
                crate::proc::unregister(c.id());
                st
            }
        };
        self.status = Some(st);
        st
    }
}

#[derive(Default)]
pub struct Table {
    pub list: Vec<Entry>,
    // A notification releases handles but does not consume wait -n.
    done: Vec<Completion>,
    exit_warned: bool,
    confirm_exit: bool,
}

struct Completion {
    pid: u32,
    status: i32,
    pending: bool,
}

// A cloned shell (substitution, pipeline or background job) has no children
// of its own yet. It must never join or consume a parent's job.
impl Clone for Table {
    fn clone(&self) -> Self { Self::default() }
}

impl Table {
    pub fn current_indices(&self) -> impl Iterator<Item = usize> + '_ {
        [true, false].into_iter().flat_map(|stopped| {
            self.list.iter().enumerate().rev().filter_map(move |(i, e)|
                (!e.procsub && e.stopped() == stopped).then_some(i))
        })
    }

    // A warning is valid for exactly the next submission, including Ctrl+D.
    // Prompt hooks do not count. Do not infer exit from unexpanded input.
    pub fn begin_input(&mut self) {
        self.confirm_exit = std::mem::take(&mut self.exit_warned);
    }

    // Notify only live jobs owned by this shell. Never emulate a Windows
    // hangup with TerminateProcess. Native programs have no POSIX HUP.
    pub fn hangup(&mut self) {
        fn notify(pid: u32) -> bool {
            #[cfg(windows)]
            { crate::proc::try_soft_signal(pid, 1) }
            #[cfg(unix)]
            {
                // Inspect a stop without consuming the child's wait status.
                let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                let stopped = unsafe {
                    libc::waitid(libc::P_PID, pid, &mut info,
                        libc::WSTOPPED | libc::WNOHANG | libc::WNOWAIT) == 0
                        && info.si_code == libc::CLD_STOPPED
                };
                let sent = signal_pgid(pid, libc::SIGHUP);
                if sent && stopped { signal_pgid(pid, libc::SIGCONT); }
                sent
            }
        }
        let mut pending = Vec::new();
        for entry in &mut self.list {
            if entry.procsub || entry.poll() { continue; }
            match &entry.kind {
                Kind::Child(child) => {
                    if !notify(child.id()) { continue; }
                }
                Kind::Thread(Some(_)) => {
                    entry.ctl.exit_hup.store(true, Ordering::Release);
                    entry.ctl.cancel.store(1, Ordering::SeqCst);
                    entry.resume();
                    for &pid in entry.ctl.children.lock().unwrap().iter() { notify(pid); }
                }
                _ => continue,
            }
            pending.push(entry);
        }
        // Give trap handlers time to flush, with one deadline for all jobs.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while !pending.is_empty() && std::time::Instant::now() < until {
            pending.retain_mut(|job| !job.poll());
            if !pending.is_empty() { std::thread::sleep(std::time::Duration::from_millis(5)); }
        }
    }

    // Poll without consuming a completion. wait must still see its status.
    pub fn check_exit(&mut self, io: &crate::shell::Io) -> bool {
        if std::mem::take(&mut self.confirm_exit) { return false; }
        for e in &mut self.list {
            if e.procsub || matches!(e.kind, Kind::Inherited) || e.poll() { continue; }
            if !self.exit_warned {
                io.err("There are active jobs. Exit again to leave the shell.\n");
                self.exit_warned = true;
            }
            let state = if e.stopped() { "Stopped" } else { "Running" };
            io.errf(format_args!("[{}] {} {}\n", e.num, state, e.cmd));
        }
        self.exit_warned
    }

    pub fn notify_completed(&mut self, io: &crate::shell::Io, monitor: bool) {
        let mut i = 0;
        while i < self.list.len() {
            let entry = &mut self.list[i];
            if matches!(entry.kind, Kind::Inherited) || !entry.poll() {
                i += 1;
                continue;
            }
            // Keep completed jobs visible to jobs and wait -n with set +m, after poll
            // has released their handles. Process substitutions are always silent.
            if !monitor && !entry.procsub {
                i += 1;
                continue;
            }
            let e = &self.list[i];
            if !e.procsub {
                let state = if e.status == Some(0) { "Done".to_string() }
                    else { format!("Exit {}", e.status.unwrap_or(1)) };
                io.errf(format_args!("[{}]  {:<24}{}\n", e.num, state, e.cmd.trim_end_matches(" &")));
            }
            self.report(i);
        }
        if !monitor {
            let completed = self.list.iter().filter(|e| !e.procsub && e.status.is_some()).count();
            let mut excess = completed.saturating_sub(4096);
            if excess > 0 {
                self.list.retain(|e| {
                    if excess > 0 && !e.procsub && e.status.is_some() {
                        excess -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
        }
    }

    pub fn inherit(&mut self, parent: &Self) {
        self.list.extend(parent.list.iter().map(|e| Entry {
            num: e.num, pid: e.pid, kind: Kind::Inherited,
            ctl: e.ctl.clone(), cmd: e.cmd.clone(), status: e.status, reported_stopped: e.reported_stopped,
            procsub: e.procsub, procsub_input: e.procsub_input,
        }));
    }

    // A view never contains live children. Discard it before starting or
    // waiting for this shell's own jobs, so a parent handle cannot be consumed.
    pub fn own_jobs(&mut self) {
        if self.list.first().is_some_and(|e| matches!(e.kind, Kind::Inherited)) {
            self.list.clear();
        }
    }

    pub fn report(&mut self, i: usize) {
        self.collect(i, true);
    }

    pub fn reap(&mut self, i: usize) -> (u32, i32) {
        self.collect(i, false)
    }

    fn collect(&mut self, i: usize, reported: bool) -> (u32, i32) {
        let mut entry = self.list.remove(i);
        let result = (entry.pid, entry.finish());
        if matches!(entry.kind, Kind::Inherited) { return result; }
        if self.done.len() == 4096 { self.done.remove(0); }
        self.done.push(Completion { pid: result.0, status: result.1, pending: reported && !entry.procsub });
        result
    }

    pub fn completed(&self, spec: &str) -> Option<(u32, i32)> {
        let pid = spec.parse::<u32>().ok()?;
        self.done.iter().rev().find(|e| e.pid == pid).map(|e| (pid, e.status))
    }

    pub fn take_reported(&mut self, args: &[String]) -> Option<(u32, i32)> {
        let e = self.done.iter_mut().find(|e| e.pending &&
            (args.is_empty() || args.iter().any(|arg| arg.parse::<u32>() == Ok(e.pid))))?;
        e.pending = false;
        Some((e.pid, e.status))
    }

    pub fn mark_waited(&mut self, pid: u32) {
        if let Some(e) = self.done.iter_mut().rev().find(|e| e.pid == pid) {
            e.pending = false;
        }
    }

    pub fn forget(&mut self, pid: u32) {
        self.done.retain(|e| e.pid != pid);
    }

    pub fn clear_done(&mut self) {
        self.done.clear();
    }

    pub fn detach(&mut self, i: usize) {
        let entry = self.list.remove(i);
        // A parked shell thread has no OS PID to which the caller can send
        // SIGCONT after removing it from this table.
        entry.resume();
        if let Kind::Child(child) = entry.kind {
            crate::proc::unregister(child.id());
            #[cfg(unix)]
            let _ = std::thread::Builder::new().spawn(move || {
                let mut child = child;
                let _ = child.wait();
            });
            #[cfg(windows)]
            drop(child);
        }
    }

    pub fn add(&mut self, pid: u32, kind: Kind, ctl: Arc<JobCtl>, cmd: String) -> usize {
        self.confirm_exit = false;
        self.exit_warned = false;
        self.add_inner(pid, kind, ctl, cmd, None)
    }

    pub fn add_procsub(&mut self, pid: u32, kind: Kind, ctl: Arc<JobCtl>, input: bool) -> usize {
        let cmd = if input { "<(...)" } else { ">(...)" };
        self.add_inner(pid, kind, ctl, cmd.into(), Some(input))
    }

    fn add_inner(&mut self, pid: u32, kind: Kind, ctl: Arc<JobCtl>, cmd: String, procsub: Option<bool>) -> usize {
        self.own_jobs();
        // Process IDs can be reused after the OS child has been reaped.
        if matches!(kind, Kind::Child(_)) {
            self.done.retain(|e| e.pid != pid);
            self.list.retain(|e| e.pid != pid || e.status.is_none());
        }
        let num = if procsub.is_some() { 0 } else { self.list.iter().map(|e| e.num).max().unwrap_or(0) + 1 };
        self.list.push(Entry { num, pid, kind, ctl, cmd, status: None, reported_stopped: None,
            procsub: procsub.is_some(), procsub_input: procsub == Some(true) });
        num
    }
    /// Resolve a job spec (`%1`, `%%`, `%+`, `%-`, `%name`, `%?text`) or a pid to an index.
    pub fn find(&self, spec: &str) -> Option<usize> {
        if let Some(s) = spec.strip_prefix('%') {
            return match s {
                "" | "%" | "+" => self.current_indices().next(),
                "-" => self.current_indices().nth(1).or_else(|| self.current_indices().next()),
                _ => {
                    if let Ok(k) = s.parse::<usize>() {
                        self.list.iter().position(|e| !e.procsub && e.num == k)
                    } else if let Some(t) = s.strip_prefix('?') {
                        self.list.iter().position(|e| !e.procsub && e.cmd.contains(t))
                    } else {
                        self.list.iter().position(|e| !e.procsub && e.cmd.starts_with(s))
                    }
                }
            };
        }
        let pid: u32 = spec.parse().ok()?;
        self.list.iter().position(|e| e.pid == pid)
    }
}

/// Send `sig` to one OS process (never a process group broadcast).
/// Returns false if `pid`/`sig` is out of range or the process cannot be signalled.
pub fn signal_pid(pid: u32, sig: i32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 || !(0..=64).contains(&sig) {
        return false;
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, sig) == 0
    }
    #[cfg(windows)]
    unsafe {
        if is_stop_or_continue(sig) { return false; }
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let alive = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        let ok = if sig == 0 {
            alive
        } else if alive && sig != 9 && crate::proc::try_soft_signal(pid, sig) {
            true
        } else {
            alive && TerminateProcess(h, 128 + sig as u32) != 0
        };
        CloseHandle(h);
        ok
    }
}

/// Send `sig` to a shell-owned child's process group (Unix) or process (Windows).
/// Refuses `pgid <= 1` and `pgid > i32::MAX` so `kill(-1, ...)` / `kill(0, ...)` can never happen.
pub fn signal_pgid(pgid: u32, sig: i32) -> bool {
    if pgid <= 1 || pgid > i32::MAX as u32 || !(0..=64).contains(&sig) {
        return false;
    }
    #[cfg(unix)]
    unsafe {
        // children run in their own process group when flash-sh is not on a terminal
        if sig != 0 && libc::kill(-(pgid as i32), sig) == 0 {
            return true;
        }
        libc::kill(pgid as i32, sig) == 0
    }
    #[cfg(windows)]
    {
        signal_pid(pgid, sig)
    }
}

/// Signal a job: a child process directly, a thread job through its control block.
pub fn signal_entry(e: &Entry, sig: i32) -> bool {
    match &e.kind {
        Kind::Inherited | Kind::Completed => false,
        Kind::Child(c) => {
            if e.status.is_some() {
                return false;
            }
            signal_pgid(c.id(), sig)
        }
        Kind::Thread(h) => {
            if e.status.is_some() || h.as_ref().map_or(true, |h| h.is_finished()) {
                return sig == 0 && e.status.is_none() && h.is_some();
            }
            if sig == 0 {
                return true;
            }
            if sig == CONT {
                if !e.ctl.cooperative { return false; }
                e.resume();
                return true;
            }
            if is_stop_or_continue(sig) {
                if !e.ctl.cooperative || !e.ctl.children.lock().unwrap().is_empty() { return false; }
                let _ = e.ctl.pause.compare_exchange(0, sig, Ordering::AcqRel, Ordering::Acquire);
                return true;
            }
            e.ctl.cancel.store(sig, Ordering::SeqCst);
            e.resume();
            for &p in e.ctl.children.lock().unwrap().iter() {
                signal_pgid(p, sig);
            }
            true
        }
    }
}

// ------------------------------------------------------------------ signals by name

#[cfg(unix)]
use libc::{SIGCONT as CONT, SIGSTOP as STOP, SIGTSTP as TSTP, SIGTTIN as TTIN, SIGTTOU as TTOU};
#[cfg(windows)]
const CONT: i32 = 18;
#[cfg(windows)]
const STOP: i32 = 19;
#[cfg(windows)]
const TSTP: i32 = 20;
#[cfg(windows)]
const TTIN: i32 = 21;
#[cfg(windows)]
const TTOU: i32 = 22;

pub(crate) fn is_stop_or_continue(sig: i32) -> bool { [CONT, STOP, TSTP, TTIN, TTOU].contains(&sig) }

pub const SIGNALS: &[(i32, &str)] = &[
    (1, "HUP"), (2, "INT"), (3, "QUIT"), (4, "ILL"), (5, "TRAP"), (6, "ABRT"), (7, "BUS"), (8, "FPE"), (9, "KILL"),
    (10, "USR1"), (11, "SEGV"), (12, "USR2"), (13, "PIPE"), (14, "ALRM"), (15, "TERM"), (16, "STKFLT"), (17, "CHLD"),
    (CONT, "CONT"), (STOP, "STOP"), (TSTP, "TSTP"), (TTIN, "TTIN"), (TTOU, "TTOU"), (23, "URG"), (24, "XCPU"), (25, "XFSZ"),
    (26, "VTALRM"), (27, "PROF"), (28, "WINCH"), (29, "IO"), (30, "PWR"), (31, "SYS"),
];

pub fn sig_num(s: &str) -> Option<i32> {
    if let Ok(n) = s.parse::<i32>() {
        return if (0..=64).contains(&n) { Some(n) } else { None };
    }
    let u = s.to_ascii_uppercase();
    let u = u.strip_prefix("SIG").unwrap_or(&u);
    if u == "EXIT" {
        return Some(0);
    }
    SIGNALS.iter().find(|(_, n)| *n == u).map(|(k, _)| *k)
}

pub fn sig_name(n: i32) -> Option<&'static str> {
    SIGNALS.iter().find(|(k, _)| *k == n).map(|(_, s)| *s)
}

// ------------------------------------------------------------------ command text for `jobs`

fn part_src(p: &WordPart, out: &mut String) {
    match p {
        WordPart::Lit(t) => out.push_str(t),
        WordPart::SQ(t) => {
            out.push('\'');
            out.push_str(t);
            out.push('\'');
        }
        WordPart::Translated(message) => {
            out.push_str("$\"");
            out.push_str(&message.0);
            out.push('"');
        }
        WordPart::ExtQuote(raw, _) => out.push_str(raw),
        WordPart::DQ(v) => {
            out.push('"');
            for x in v {
                part_src(x, out);
            }
            out.push('"');
        }
        WordPart::Param(pe) => {
            if matches!(pe.sub, Subscript::None) && matches!(pe.op, ParamOp::Plain) {
                out.push('$');
                out.push_str(&pe.name);
            } else {
                out.push_str("${");
                out.push_str(&pe.name);
                out.push('}');
            }
        }
        WordPart::CmdSub(_) => out.push_str("$(...)"),
        WordPart::CurrentCmdSub(_, reply) => out.push_str(if *reply { "${| ...; }" } else { "${ ...; }" }),
        WordPart::ProcSub(_, r) => out.push_str(if *r { "<(...)" } else { ">(...)" }),
        WordPart::Arith(w) => {
            out.push_str("$((");
            for x in &w.parts {
                part_src(x, out);
            }
            out.push_str("))");
        }
        WordPart::Tilde(u) => {
            out.push('~');
            out.push_str(u);
        }
    }
}

pub fn word_src(w: &Word) -> String {
    let mut s = String::new();
    for p in &w.parts {
        part_src(p, &mut s);
    }
    s
}

fn assign_src(a: &Assign) -> String {
    let mut s = a.name.clone();
    if let Some(ref idx) = a.index {
        s.push('[');
        s.push_str(&word_src(idx));
        s.push(']');
    }
    if a.append {
        s.push('+');
    }
    s.push('=');
    match &a.value {
        AssignValue::Scalar(w) => s.push_str(&word_src(w)),
        AssignValue::Array(ws) => {
            s.push('(');
            for (i, w) in ws.iter().enumerate() {
                if i > 0 { s.push(' '); }
                s.push_str(&word_src(w));
            }
            s.push(')');
        }
    }
    s
}

pub fn simple_cmd_src(sc: &SimpleCmd) -> String {
    let mut v: Vec<String> = sc.assigns.iter().map(assign_src).collect();
    v.extend(sc.words.iter().map(word_src));
    v.join(" ")
}

pub fn command_src(c: &Command) -> String {
    match c {
        Command::Simple(sc) => simple_cmd_src(sc),
        Command::Compound(Compound::Coproc(name, _), _) => format!("coproc {} {{ ... }}", name),
        Command::Compound(..) => "{ ... }".into(),
        Command::FuncDef(n, _, src) => format!("{} () {}", n, src),
    }
}

pub fn andor_src(ao: &AndOr) -> String {
    let pl = |p: &Pipeline| {
        let s: Vec<String> = p.cmds.iter().map(|c| command_src(c)).collect();
        format!("{}{}", if p.negate { "! " } else { "" }, s.join(" | "))
    };
    let mut s = pl(&ao.first);
    for (op, p) in &ao.rest {
        s.push_str(match op {
            AndOrOp::And => " && ",
            AndOrOp::Or => " || ",
        });
        s.push_str(&pl(p));
    }
    s
}
