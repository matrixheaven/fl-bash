//! Shell state and the executor (walks the AST and runs it).
use crate::ast::*;
use crate::{runtime, builtins, path, proc};
use std::collections::BTreeMap;

/// Hash map with a fast non-cryptographic hasher (variable names are short and not attacker-chosen).
pub type HashMap<K, V> = std::collections::HashMap<K, V, rustc_hash::FxBuildHasher>;

/// Global variables, shared copy-on-write: `$(...)`, pipelines and subshells clone the whole
/// shell, but most of them never assign a global, so the table is only copied on first write.
#[derive(Clone, Default)]
pub struct Globals(Arc<HashMap<String, Var>>);

impl std::ops::Deref for Globals {
    type Target = HashMap<String, Var>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Globals {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub type Fd = Arc<File>;

/// Set when flash-sh runs a script file (not -c / stdin): bash then exits with 1, not 127,
/// after a fatal expansion error (`${x:?}`, set -u).
pub static SCRIPT_FILE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set when this process was launched by a parent `flash-sh` (via `Resolved::SelfShell`,
/// or `env`), meaning inherited CLI args and OS env vars are already
/// encoded in flash-sh's raw-byte tunnel format and must not be double-escaped.
pub static INHERITED_ENCODED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub static RNG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn fatal_expansion_status() -> i32 {
    if SCRIPT_FILE.load(std::sync::atomic::Ordering::Relaxed) {
        1
    } else {
        127
    }
}

/// The file descriptors a command sees (0..9 inline, >=10 in `extra`). Cloning shares the underlying files.
#[derive(Clone, Default)]
pub struct Io {
    pub fds: [Option<Fd>; 10],
    pub extra: Option<Box<Vec<(usize, Fd)>>>,
}

/// Escape prefix for literal Unicode scalars in `U+10FF7F..=U+10FFFF` inside shell strings so
/// they never collide with the `U+10FF80..=U+10FFFF` raw-byte sentinels (`0x80..=0xFF`).
pub const RAW_BYTE_ESC: char = '\u{10FF7F}';

/// Base code point for raw non-UTF-8 byte sentinels (`RAW_BYTE_BASE + b` for `b in 0x80..=0xFF`).
pub const RAW_BYTE_BASE: u32 = 0x10FF00;

/// Returns `true` iff `s` contains `RAW_BYTE_ESC` (`U+10FF7F`) or any raw-byte sentinel
/// (`U+10FF80..=U+10FFFF`). Fast-paths strings without the UTF-8 lead byte `0xF4`.
#[inline]
pub fn has_raw_tunnel(s: &str) -> bool {
    memchr::memchr(0xF4, s.as_bytes()).is_some()
        && s.chars().any(|c| (0x10FF7F..=0x10FFFF).contains(&(c as u32)))
}

/// Returns `true` iff `s` contains at least one **unescaped** `U+10FF80..=U+10FFFF` sentinel
/// (i.e. at least one genuine non-UTF-8 raw byte). Returns `false` if every `U+10FF7F..=U+10FFFF`
/// character is preceded by `RAW_BYTE_ESC`.
pub fn has_raw_bytes(s: &str) -> bool {
    if memchr::memchr(0xF4, s.as_bytes()).is_none() {
        return false;
    }
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == RAW_BYTE_ESC {
            if let Some(nx) = it.next() {
                if (0x10FF7F..=0x10FFFF).contains(&(nx as u32)) {
                    continue;
                }
            }
        } else if (0x10FF80..=0x10FFFF).contains(&(c as u32)) {
            return true;
        }
    }
    false
}

#[inline]
fn push_escaped_utf8(out: &mut String, s: &str) {
    if !has_raw_tunnel(s) {
        out.push_str(s);
        return;
    }
    for c in s.chars() {
        if (0x10FF7F..=0x10FFFF).contains(&(c as u32)) {
            out.push(RAW_BYTE_ESC);
        }
        out.push(c);
    }
}

/// Encode arbitrary raw bytes into a Rust String losslessly and reversibly (zero `unsafe`):
/// - Valid UTF-8 chunks pass through untouched, except literal scalars in `U+10FF7F..=U+10FFFF`
///   are escaped with a leading `RAW_BYTE_ESC` (`U+10FF7F`).
/// - Invalid UTF-8 bytes `b` (`0x80..=0xFF`) are mapped to unescaped `U+10FF80..=U+10FFFF`.
pub fn encode_raw_bytes(bytes: &[u8]) -> String {
    if memchr::memchr(0xF4, bytes).is_none() {
        if let Ok(s) = std::str::from_utf8(bytes) {
            return s.to_string();
        }
    } else if let Ok(s) = std::str::from_utf8(bytes) {
        if !has_raw_tunnel(s) {
            return s.to_string();
        }
        let mut out = String::with_capacity(bytes.len() + 8);
        push_escaped_utf8(&mut out, s);
        return out;
    }
    let mut out = String::with_capacity(bytes.len() + 8);
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                push_escaped_utf8(&mut out, s);
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    push_escaped_utf8(&mut out, std::str::from_utf8(&rest[..valid]).unwrap());
                }
                let bad_len = e.error_len().unwrap_or(rest.len() - valid);
                for &b in &rest[valid..valid + bad_len] {
                    if b >= 0x80 {
                        out.push(char::from_u32(RAW_BYTE_BASE + b as u32).unwrap_or('\u{FFFD}'));
                    } else {
                        out.push(b as char);
                    }
                }
                rest = &rest[valid + bad_len..];
            }
        }
    }
    out
}

/// Zero-copy `Vec<u8> -> String` variant of `encode_raw_bytes` when `buf` is valid UTF-8 with no `0xF4`.
#[inline]
pub fn encode_raw_vec(buf: Vec<u8>) -> String {
    if memchr::memchr(0xF4, &buf).is_none() {
        String::from_utf8(buf).unwrap_or_else(|e| encode_raw_bytes(e.as_bytes()))
    } else {
        encode_raw_bytes(&buf)
    }
}

/// Zero-copy `&[u8] -> Cow<'_, str>` variant of `encode_raw_bytes` for valid UTF-8 with no raw tunnel.
#[inline]
pub fn encode_raw_cow(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(s) if !has_raw_tunnel(s) => std::borrow::Cow::Borrowed(s),
        _ => std::borrow::Cow::Owned(encode_raw_bytes(bytes)),
    }
}

/// Restore any unescaped `U+10FF80..=U+10FFFF` raw-byte sentinels back to `0x80..=0xFF`, and
/// unescape `RAW_BYTE_ESC + c` (`c in U+10FF7F..=U+10FFFF`) back to literal UTF-8 bytes of `c`.
/// Zero-copy fast path when no raw-tunnel code points are present.
pub fn decode_raw_bytes(s: &str) -> std::borrow::Cow<'_, [u8]> {
    if !has_raw_tunnel(s) {
        return std::borrow::Cow::Borrowed(s.as_bytes());
    }
    let mut out = Vec::with_capacity(s.len());
    let mut tmp = [0u8; 4];
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == RAW_BYTE_ESC {
            if let Some(nx) = it.next() {
                if (0x10FF7F..=0x10FFFF).contains(&(nx as u32)) {
                    out.extend_from_slice(nx.encode_utf8(&mut tmp).as_bytes());
                } else {
                    out.extend_from_slice(RAW_BYTE_ESC.encode_utf8(&mut tmp).as_bytes());
                    out.extend_from_slice(nx.encode_utf8(&mut tmp).as_bytes());
                }
            } else {
                out.extend_from_slice(RAW_BYTE_ESC.encode_utf8(&mut tmp).as_bytes());
            }
        } else {
            let u = c as u32;
            if (0x10FF80..=0x10FFFF).contains(&u) {
                out.push((u - RAW_BYTE_BASE) as u8);
            } else {
                out.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Count logical characters in an encoded shell string, treating each escaped `RAW_BYTE_ESC + c`
/// (`c in U+10FF7F..=U+10FFFF`) as a single character.
#[inline]
pub fn logical_char_count(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    if !has_raw_tunnel(s) {
        return s.chars().count();
    }
    let mut n = 0usize;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == RAW_BYTE_ESC {
            if let Some(nx) = it.next() {
                if (0x10FF7F..=0x10FFFF).contains(&(nx as u32)) {
                    n += 1;
                    continue;
                }
                n += 2;
                continue;
            }
        }
        n += 1;
    }
    n
}

/// Slice `[start .. start + take)` logical characters from an encoded shell string without ever
/// splitting an escaped `RAW_BYTE_ESC + c` pair.
pub fn logical_char_slice(s: &str, start: usize, take: usize) -> String {
    if take == 0 {
        return String::new();
    }
    if !has_raw_tunnel(s) {
        return s.chars().skip(start).take(take).collect();
    }
    let mut out = String::new();
    let mut idx = 0usize;
    let mut taken = 0usize;
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if taken >= take {
            break;
        }
        if c == RAW_BYTE_ESC {
            if let Some(nx) = it.next() {
                if (0x10FF7F..=0x10FFFF).contains(&(nx as u32)) {
                    if idx >= start {
                        out.push(RAW_BYTE_ESC);
                        out.push(nx);
                        taken += 1;
                    }
                    idx += 1;
                    continue;
                }
                if idx >= start {
                    out.push(RAW_BYTE_ESC);
                    taken += 1;
                }
                idx += 1;
                if taken < take {
                    if idx >= start {
                        out.push(nx);
                        taken += 1;
                    }
                    idx += 1;
                }
                continue;
            }
        }
        if idx >= start {
            out.push(c);
            taken += 1;
        }
        idx += 1;
    }
    out
}

/// Encode an `OsStr` from the OS boundary (CLI args / OS env) into shell representation when
/// `already_encoded` is `false`; preserve it verbatim when inherited from a parent `flash-sh`.
pub fn encode_os_str(os: &std::ffi::OsStr, already_encoded: bool) -> String {
    if already_encoded {
        return os.to_string_lossy().into_owned();
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        encode_raw_bytes(os.as_bytes())
    }
    #[cfg(not(unix))]
    {
        let s = os.to_string_lossy();
        if has_raw_tunnel(&s) {
            encode_raw_bytes(s.as_bytes())
        } else {
            s.into_owned()
        }
    }
}

impl Io {
    pub fn from_std() -> Io {
        let mut io = Io::default();
        io.fds[0] = dup_std(0).map(Arc::new);
        io.fds[1] = dup_std(1).map(Arc::new);
        io.fds[2] = dup_std(2).map(Arc::new);
        io
    }

    pub fn adopt_inherited_extra_fds(&mut self, spec: Option<&str>) {
        #[cfg(windows)]
        {
            let Some(spec) = spec else { return };
            use std::os::windows::io::{FromRawHandle, RawHandle};
            use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let cur = unsafe { GetCurrentProcess() };
            let std_raw = [
                unsafe { GetStdHandle(STD_INPUT_HANDLE) },
                unsafe { GetStdHandle(STD_OUTPUT_HANDLE) },
                unsafe { GetStdHandle(STD_ERROR_HANDLE) },
            ];
            let mut to_close: Vec<HANDLE> = Vec::new();
            for entry in spec.split(',') {
                let Some((fd_s, h_s)) = entry.split_once(':') else { continue };
                let Ok(fd_num) = fd_s.parse::<usize>() else { continue };
                let Ok(raw_val) = h_s.parse::<usize>() else { continue };
                if fd_num < 3 || fd_num > 1023 || raw_val == 0 {
                    continue;
                }
                let raw_h = raw_val as HANDLE;
                if raw_h.is_null() || raw_h == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut dup: HANDLE = std::ptr::null_mut();
                let ok = unsafe {
                    DuplicateHandle(cur, raw_h, cur, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS)
                };
                if ok != 0 && !dup.is_null() && dup != INVALID_HANDLE_VALUE {
                    let f = unsafe { File::from_raw_handle(dup as RawHandle) };
                    self.set_fd(fd_num, Some(Arc::new(f)));
                }
                if !std_raw.contains(&raw_h) && !to_close.contains(&raw_h) {
                    to_close.push(raw_h);
                }
            }
            for h in to_close {
                unsafe { CloseHandle(h) };
            }
        }
        #[cfg(unix)]
        {
            for fd in 3..10i32 {
                let fl = unsafe { libc::fcntl(fd, libc::F_GETFD) };
                if fl >= 0 && (fl & libc::FD_CLOEXEC) == 0 {
                    if let Some(f) = dup_std(fd) {
                        self.set_fd(fd as usize, Some(Arc::new(f)));
                    }
                }
            }
            if let Some(spec) = spec {
                for entry in spec.split(',') {
                    let Ok(fd) = entry.parse::<i32>() else { continue };
                    if fd >= 10 && fd <= 1023 {
                        let fl = unsafe { libc::fcntl(fd, libc::F_GETFD) };
                        if fl >= 0 && (fl & libc::FD_CLOEXEC) == 0 {
                            if let Some(f) = dup_std(fd) {
                                self.set_fd(fd as usize, Some(Arc::new(f)));
                            }
                        }
                    }
                }
            }
        }
    }
    #[inline(always)]
    pub fn get_fd(&self, n: usize) -> Option<&Fd> {
        if n < 10 {
            self.fds[n].as_ref()
        } else {
            self.get_extra_fd(n)
        }
    }
    #[cold]
    #[inline(never)]
    fn get_extra_fd(&self, n: usize) -> Option<&Fd> {
        self.extra.as_deref()?.iter().find(|(k, _)| *k == n).map(|(_, f)| f)
    }
    #[inline(always)]
    pub fn set_fd(&mut self, n: usize, f: Option<Fd>) {
        if n < 10 {
            self.fds[n] = f;
        } else {
            self.set_extra_fd(n, f);
        }
    }
    #[cold]
    #[inline(never)]
    fn set_extra_fd(&mut self, n: usize, f: Option<Fd>) {
        match f {
            Some(file) => {
                let v = self.extra.get_or_insert_with(|| Box::new(Vec::new()));
                if let Some((_, slot)) = v.iter_mut().find(|(k, _)| *k == n) {
                    *slot = file;
                } else {
                    v.push((n, file));
                }
            }
            None => {
                if let Some(v) = self.extra.as_deref_mut() {
                    v.retain(|(k, _)| *k != n);
                }
            }
        }
    }
    pub fn alloc_fd(&self) -> usize {
        let mut n = 10;
        while self.get_fd(n).is_some() {
            n += 1;
        }
        n
    }
    pub fn write(&self, fd: usize, data: &[u8]) -> bool {
        match self.get_fd(fd) {
            Some(f) if fd == 2 => {
                flush_out();
                write_raw(f, data)
            }
            Some(f) => buffered_write(f, data),
            None => false,
        }
    }
    pub fn out(&self, s: &str) -> bool {
        self.write(1, &decode_raw_bytes(s))
    }
    #[inline(never)]
    pub fn outf(&self, args: std::fmt::Arguments<'_>) -> bool {
        let mut s = String::new();
        let _ = std::fmt::write(&mut s, args);
        self.out(&s)
    }
    #[cold]
    #[inline(never)]
    pub fn err(&self, s: &str) {
        self.write(2, &decode_raw_bytes(s));
    }
    #[cold]
    #[inline(never)]
    pub fn errf(&self, args: std::fmt::Arguments<'_>) {
        let mut s = String::new();
        let _ = std::fmt::write(&mut s, args);
        self.err(&s);
    }
}

// ------------------------------------------------------------------ output buffering (r4)
//
// Builtins (echo, printf, ...) used to make one write() system call per call. Writes to a *pipe*
// are now collected per thread, up to 16 KiB or 50 ms, and flushed before anything that could
// observe the order: starting a process, a pipeline, $(...), read, wait,
// and the end of the thread / script. Regular files and consoles are still written directly,
// so `echo x > f; [ -s f ]` and interactive output behave exactly as before.

const OUTBUF_MAX: usize = 16 * 1024;
const OUTBUF_AGE: std::time::Duration = std::time::Duration::from_millis(50);

#[derive(Default)]
struct OutBuf {
    fd: Option<Fd>,
    data: Vec<u8>,
    since: Option<std::time::Instant>,
    /// last "is this a pipe?" answer; the Weak keeps the allocation (and so the address) unique
    kind: Option<(std::sync::Weak<File>, bool)>,
}

impl OutBuf {
    fn flush(&mut self) -> bool {
        let ok = match self.fd.take() {
            Some(f) if !self.data.is_empty() => write_raw(&f, &self.data),
            _ => true,
        };
        self.data.clear();
        self.since = None;
        ok
    }
}

thread_local! {
    static OUTBUF: std::cell::RefCell<OutBuf> = std::cell::RefCell::new(OutBuf::default());
    /// set when a write hit a closed pipe: the command list stops with status 141 (SIGPIPE)
    pub static PIPE_BROKEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn outbuf_enabled() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FLASH_SH_NO_OUTBUF").is_none())
}

fn write_raw(f: &Fd, data: &[u8]) -> bool {
    crate::builtins::before_fd_write(f);
    #[cfg(windows)]
    if let Some(ok) = crate::interactive::route_console_output(f, data) {
        return ok;
    }
    #[cfg(windows)]
    // A script or -c may inherit the same non-UTF-8 console as an interactive shell.
    if !data.is_ascii() {
        if let Some(ok) = crate::interactive::write_console(f, data) {
            return ok;
        }
    }
    match (&**f).write_all(data) {
        Ok(()) => true,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::BrokenPipe || e.raw_os_error() == Some(232) {
                PIPE_BROKEN.with(|b| b.set(true));
            }
            false
        }
    }
}

#[cfg(unix)]
pub(crate) fn is_pipe(f: &File) -> bool {
    use std::os::unix::fs::FileTypeExt;
    f.metadata().map(|m| m.file_type().is_fifo() || m.file_type().is_socket()).unwrap_or(false)
}

#[cfg(windows)]
pub(crate) fn is_pipe(f: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    unsafe { windows_sys::Win32::Storage::FileSystem::GetFileType(f.as_raw_handle() as _) == 3 /* FILE_TYPE_PIPE */ }
}

fn buffered_write(f: &Fd, data: &[u8]) -> bool {
    if !outbuf_enabled() {
        return write_raw(f, data);
    }
    OUTBUF.with(|b| {
        let mut b = b.borrow_mut();
        let same = b.fd.as_ref().is_some_and(|g| Arc::ptr_eq(g, f));
        if !same {
            if !b.flush() {
                return false;
            }
            let pipe = match &b.kind {
                Some((w, k)) if std::sync::Weak::ptr_eq(w, &Arc::downgrade(f)) => *k,
                _ => {
                    let k = is_pipe(f);
                    b.kind = Some((Arc::downgrade(f), k));
                    k
                }
            };
            if !pipe || data.len() >= OUTBUF_MAX {
                return write_raw(f, data);
            }
            b.fd = Some(f.clone());
            b.since = Some(std::time::Instant::now());
        }
        b.data.extend_from_slice(data);
        if b.data.len() >= OUTBUF_MAX || b.since.is_some_and(|t| t.elapsed() >= OUTBUF_AGE) {
            return b.flush();
        }
        true
    })
}

/// Write out this thread's buffered builtin output (see above).
pub fn flush_out() {
    OUTBUF.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut() {
            b.flush();
        }
    });
}

#[cfg(unix)]
fn dup_std(n: i32) -> Option<File> {
    use std::os::fd::BorrowedFd;
    if n < 0 || unsafe { libc::fcntl(n, libc::F_GETFD) } < 0 {
        return None;
    }
    let b = unsafe { BorrowedFd::borrow_raw(n) };
    b.try_clone_to_owned().ok().map(File::from)
}

#[cfg(windows)]
fn dup_std(n: i32) -> Option<File> {
    use std::os::windows::io::AsHandle;
    let h = match n {
        0 => std::io::stdin().as_handle().try_clone_to_owned(),
        1 => std::io::stdout().as_handle().try_clone_to_owned(),
        _ => std::io::stderr().as_handle().try_clone_to_owned(),
    };
    h.ok().map(File::from)
}

pub fn make_pipe() -> std::io::Result<(File, File)> {
    make_pipe_sized(256 * 1024)
}

pub fn make_pipe_sized(win_buf: u32) -> std::io::Result<(File, File)> {
    #[cfg(unix)]
    {
        let _ = win_buf;
        use std::os::fd::OwnedFd;
        let (r, w) = std::io::pipe()?;
        Ok((File::from(OwnedFd::from(r)), File::from(OwnedFd::from(w))))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::{FromRawHandle, RawHandle};
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::Pipes::CreatePipe;
        let mut r: HANDLE = std::ptr::null_mut();
        let mut w: HANDLE = std::ptr::null_mut();
        let ok = unsafe { CreatePipe(&mut r, &mut w, std::ptr::null(), win_buf) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        unsafe { Ok((File::from_raw_handle(r as RawHandle), File::from_raw_handle(w as RawHandle))) }
    }
}

/// Non-local control flow.
#[derive(Debug, Clone)]
pub enum Flow {
    Break(usize),
    BreakErr(usize),
    Continue(usize),
    Return(i32),
    Exit(i32),
    /// Expansion/subscript/readonly error that aborts the current top-level line (caught by `run_top_line`).
    CmdAbort(i32),
    /// Arithmetic expansion / negative-substring error (`$(( 1+ ))`, `${s:0:-9}`): aborts current
    /// top-level line without triggering `set -e`; exits with `fatal_status()` under `set -o posix`.
    ArithAbort(i32),
    /// Integer-variable arithmetic error (`declare -i` / `n=1/0`): aborts current line in script files, exits in `-c`/`eval`.
    IntArith(i32),
}

/// A failure while applying command redirections: either a normal diagnostic message or a control-flow unwind.
pub enum RedirErr {
    Msg(String),
    MsgAt(String, Option<Fd>),
    Flow(Flow),
}

impl From<String> for RedirErr {
    fn from(s: String) -> Self { RedirErr::Msg(s) }
}
impl From<Flow> for RedirErr {
    fn from(f: Flow) -> Self { RedirErr::Flow(f) }
}

pub type R<T> = Result<T, Flow>;

/// Associative array that lists its keys in the order bash does: bash keeps them in a hash
/// table of 1024 buckets (FNV-1 hash of the key), walks the buckets in order and puts the newest
/// key first within a bucket. Scripts' output (`${!h[@]}`, `declare -p`) then matches bash.
#[derive(Clone, Debug, Default)]
pub struct AMap {
    m: HashMap<String, (u64, String)>,
    seq: u64,
}

fn bash_hash_bucket(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.bytes() {
        h = h.wrapping_mul(16777619);
        h ^= b as u32;
    }
    h & 1023
}

impl AMap {
    pub fn get(&self, k: &str) -> Option<&String> {
        self.m.get(k).map(|x| &x.1)
    }
    pub fn get_mut(&mut self, k: &str) -> Option<&mut String> {
        self.m.get_mut(k).map(|x| &mut x.1)
    }
    pub fn insert(&mut self, k: String, v: String) {
        match self.m.entry(k) {
            std::collections::hash_map::Entry::Occupied(mut o) => {
                o.get_mut().1 = v;
            }
            std::collections::hash_map::Entry::Vacant(va) => {
                self.seq += 1;
                va.insert((self.seq, v));
            }
        }
    }
    pub fn remove(&mut self, k: &str) -> Option<String> {
        self.m.remove(k).map(|x| x.1)
    }
    pub fn contains_key(&self, k: &str) -> bool {
        self.m.contains_key(k)
    }
    pub fn len(&self) -> usize {
        self.m.len()
    }
    pub fn is_empty(&self) -> bool {
        self.m.is_empty()
    }
    /// entries in bash's order
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        let mut v: Vec<(u32, u64, &String, &String)> =
            self.m.iter().map(|(k, (q, val))| (bash_hash_bucket(k), *q, k, val)).collect();
        // Insertion sequence uniquely breaks bucket ties; no stable sort or second Vec needed.
        crate::runtime::sort_cold(&mut v, |a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        v.into_iter().map(|(_, _, k, val)| (k, val))
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(k, _)| k)
    }
    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(_, v)| v)
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Str(String),
    Int(i64),
    Arr(BTreeMap<usize, String>),
    Assoc(AMap),
}

#[derive(Clone, Debug)]
pub struct Var {
    pub val: Value,
    pub exported: bool,
    pub readonly: bool,
    pub integer: bool,
    pub case: u8, // 0, or the persistent declare -u/-l attribute
    /// `local x` without value: declared but unset
    pub unset: bool,
    /// `declare -n` / `local -n`: the value is the name of the variable this one refers to
    pub nref: bool,
}

impl Var {
    pub fn new(s: String) -> Var {
        Var { val: Value::Str(s), exported: false, readonly: false, integer: false, case: 0, unset: false, nref: false }
    }
    pub fn flags(&self) -> String {
        let mut flags = String::new();
        match self.val {
            Value::Arr(_) => flags.push('a'),
            Value::Assoc(_) => flags.push('A'),
            _ => {}
        }
        if self.integer { flags.push('i'); }
        if self.nref { flags.push('n'); }
        if self.readonly { flags.push('r'); }
        if self.exported { flags.push('x'); }
        if self.case != 0 { flags.push(self.case as char); }
        flags
    }
    pub fn apply_case(case: u8, val: String) -> String {
        match case {
            b'u' => val.to_uppercase(),
            b'l' => val.to_lowercase(),
            b'c' => {
                let mut chars = val.chars();
                let Some(first) = chars.next() else { return val };
                let mut out = String::with_capacity(val.len());
                for c in first.to_uppercase() {
                    out.push(c);
                }
                for c in chars {
                    for lc in c.to_lowercase() {
                        out.push(lc);
                    }
                }
                out
            }
            _ => val,
        }
    }
    pub fn convert(&self, val: String) -> String {
        Self::apply_case(self.case, val)
    }
    pub fn scalar(&self) -> Option<String> {
        if self.unset {
            return None;
        }
        match &self.val {
            Value::Str(s) => Some(s.clone()),
            Value::Int(n) => Some(n.to_string()),
            Value::Arr(m) => m.get(&0).cloned(),
            Value::Assoc(m) => m.get("0").cloned(),
        }
    }
}

// Shell flags changed by 'set', distinct from shopt. 'local -' saves only
// these flags, without cloning the shopt names or allocating per call.
#[derive(Clone, Copy, Default, Debug)]
pub struct SetOpts {
    pub errexit: bool,
    pub noexec: bool,
    pub posix: bool,
    pub errtrace: bool,
    pub functrace: bool,
    pub nounset: bool,
    pub pipefail: bool,
    pub xtrace: bool,
    pub noglob: bool,
    pub nolog: bool,
    pub noclobber: bool,
    pub allexport: bool,
    pub nobraceexpand: bool,
    pub nohash: bool,
    pub histexpand: bool,
    pub no_interactive_comments: bool,
    pub monitor: bool,
    pub notify: bool,
    pub physical: bool,
    pub ignoreeof: bool,
    pub history: Option<bool>,
    pub verbose: bool,
    pub onecmd: bool,
    pub keyword: bool,
    pub edit_mode: crate::interactive::EditMode,
}

#[derive(Clone, Default, Debug)]
pub struct Opts {
    pub set: SetOpts,
    pub inherit_errexit: bool,
    pub lastpipe: bool,
    pub localvar_unset: bool,
    pub varredir_close: bool,
    pub nullglob: bool,
    pub dotglob: bool,
    pub failglob: bool,
    pub globstar: bool,
    pub nocasematch: bool,
    pub nocaseglob: bool,
    pub xpg_echo: bool,
    pub expand_aliases: bool,
    pub interactive: bool,
    pub login_shell: bool,
    pub strict_line_endings: bool,
    /// Other shopt names whose state differs from the default.
    pub misc_shopt: Vec<String>,
}

impl std::ops::Deref for Opts {
    type Target = SetOpts;
    fn deref(&self) -> &SetOpts { &self.set }
}
impl std::ops::DerefMut for Opts {
    fn deref_mut(&mut self) -> &mut SetOpts { &mut self.set }
}
impl Opts {
    pub fn strip_data_cr(&self) -> bool {
        path::IS_WIN && !self.strict_line_endings
    }

    pub fn comments_enabled(&self) -> bool {
        !self.interactive || !self.no_interactive_comments
    }

    pub fn history_enabled(&self) -> bool {
        self.history.unwrap_or(self.interactive)
    }

    pub fn extglob(&self) -> bool {
        self.misc_shopt.iter().any(|x| x == "extglob")
    }
    pub fn extdebug(&self) -> bool {
        self.misc_shopt.iter().any(|x| x == "extdebug")
    }
    pub fn extquote(&self) -> bool {
        !self.misc_shopt.iter().any(|x| x == "extquote")
    }
    pub fn globskipdots(&self) -> bool {
        !self.misc_shopt.iter().any(|x| x == "globskipdots")
    }
    pub fn shopt_enabled(&self, name: &str) -> bool {
        crate::builtins::shopt_is_enabled(self, name)
    }
}

#[derive(Clone, Debug)]
pub struct FuncEntry {
    pub name: Arc<str>,
    pub body: Arc<Command>,
    pub src: Arc<str>,
    pub def_source: Arc<str>,
    pub exported: bool,
    pub readonly: bool,
}

#[derive(Clone, Debug)]
pub enum CallFrame {
    Func { entry: Arc<FuncEntry>, call_line: usize },
    Script { func: &'static str, source: Arc<str>, call_line: usize },
}

impl CallFrame {
    pub fn func_name(&self) -> &str {
        match self {
            CallFrame::Func { entry, .. } => &entry.name,
            CallFrame::Script { func, .. } => func,
        }
    }
    pub fn def_source(&self) -> &str {
        match self {
            CallFrame::Func { entry, .. } => &entry.def_source,
            CallFrame::Script { source, .. } => source,
        }
    }
    pub fn call_line(&self) -> usize {
        match self {
            CallFrame::Func { call_line, .. } | CallFrame::Script { call_line, .. } => *call_line,
        }
    }
}

#[derive(Clone, Default)]
pub struct RareShell {
    #[cfg(windows)]
    pub(crate) no_user_providers: bool,
    pub(crate) history: Option<std::sync::Arc<crate::interactive::history::History>>,
    pub bash_command: String,
    pub temp_saved: Vec<(usize, Option<Fd>)>,
    pub pipe_outsubs: Vec<u32>,
    pub dir_stack: Vec<PathBuf>,
    pub subshell_traps: HashMap<String, String>,
    pub seconds_base: Option<(std::time::Instant, i64)>,
    pub exec_string: Option<String>,
    pub from_stdin: bool,
    pub signal_exit: bool,
    pub disabled_builtins: Vec<String>,
    pub test_v: Vec<(String, bool)>,
    pub aliases: HashMap<String, String>,
    coprocs: HashMap<String, CoprocFds>,
    pub(crate) completion: crate::interactive::CompletionState,
    pub(crate) keymaps: crate::interactive::Keymaps,
    pub arith_warns: Vec<String>,
    pub exit_trap_status: Option<i32>,
}

#[derive(Clone)]
struct CoprocFds {
    pid: u32,
    ends: [(usize, std::sync::Weak<File>); 2],
}

impl CoprocFds {
    fn close(&self, io: &mut Io) {
        for (fd, end) in &self.ends {
            if end.upgrade().zip(io.get_fd(*fd)).is_some_and(|(end, f)| Arc::ptr_eq(&end, f)) {
                io.set_fd(*fd, None);
            }
        }
    }
}

#[derive(Clone)]
pub struct Shell {
    pub local_opts: Option<SetOpts>,
    pub globals: Globals,
    pub locals: Vec<Option<HashMap<String, Var>>>,
    pub funcs: HashMap<String, Arc<FuncEntry>>,
    pub pos: Vec<String>,
    pub arg0: String,
    pub status: i32,
    pub opts: Opts,
    pub cwd: PathBuf,
    pub cond_depth: usize,
    pub call_frames: Vec<CallFrame>,
    pub func_depth: usize,
    pub loop_depth: usize,
    pub last_bg: Option<u32>,
    pub jobs: crate::jobs::Table,
    /// $BASHPID: the process id for the main shell, a shell-side id for thread subshells.
    pub bashpid: u32,
    pub in_trap: bool,
    /// counts $(...) runs: an assignment-only command takes the status of its last one
    pub cmdsubs: u64,
    /// set once any nameref exists, so plain scripts skip the resolution step
    pub has_nref: bool,
    /// $_ : last argument of the previous simple command
    pub last_arg: String,
    /// while a trap runs, $LINENO reports the line that triggered it (like bash)
    pub trap_line: Option<usize>,
    pub traps: HashMap<String, String>,
    pub subshell: usize,
    /// inside `( )` or `$( )`: a fatal expansion error (`set -u`) ends it with status 1, as in
    /// bash, not the 127 of the main shell or a pipeline element
    pub paren_sub: bool,
    pub line: usize,
    pub start: std::time::Instant,
    pub shell_pid: u32,
    pub getopts_sub: usize,
    pub source_depth: usize,
    /// > 0 while a `${!x}` target's subscript is evaluated: arithmetic may only read
    /// (no `=`, compound assignment, `++` or `--`), even through variable values
    pub arith_ro: u32,
    /// a fatal error inside a builtin that reports by status (`read 'a[1+]'`): the status
    /// the shell exits with once the builtin returns, like bash's expansion errors
    pub pending_exit: Option<i32>,
    /// Current file creation mask (`umask`), defaults to 0o022.
    pub umask: u32,
    /// True if `set -- ...` replaced positional parameters inside the current `source` frame.
    pub pos_replaced: bool,
    /// True if the current function frame declared a local `OPTIND` (to restore `getopts_sub`).
    pub optind_local: bool,
    /// Bumped whenever `trap` sets or clears DEBUG (so functions know whether DEBUG was modified).
    pub trap_debug_gen: u32,
    pub trap_err_gen: u32,
    /// Recursion guard for subscripted nameref resolution (separate from `${!x}` read-only `arith_ro`).
    pub nref_depth: u8,
    /// True while top of `self.locals` is a temporary prefix-assignment frame (`K=v cmd`).
    pub temp_frame: bool,
    /// True once `run_exit_trap` has started in this shell (prevents re-firing self-installed EXIT traps).
    pub exit_trap_done: bool,
    /// True while executing a top-level script file (not `-c` / eval / subshell).
    pub in_file_top: bool,
    /// Sticky flag set if `FUNCNEST` was ever defined, letting `call_function` skip lookup.
    pub has_funcnest: bool,
    /// Cached flag: true when global `PIPESTATUS` is a plain `[0]` array (skips HashMap+BTreeMap checks per command).
    pub pipestatus_zero: bool,
    /// Set by `exec_builtin` when a bare `exec` / `command exec` commits persistent redirections.
    pub bare_exec_persisted: bool,
    /// Infrequently used state ($BASH_COMMAND, saved temp fds), boxed so `Shell::clone()` stays small & fast.
    pub rare: Option<Box<RareShell>>,
    command_cache: Option<Arc<CmdCache>>,
}


pub enum Resolved {
    Path(PathBuf),
    /// `sh` / `bash`: this flash-sh itself, started again (see `self_shell`)
    SelfShell,
    NotFound,
}

/// `/dev/stdin` `/dev/stdout` `/dev/stderr` `/dev/fd/N`: the descriptor they name.
fn dev_std_fd(target: &str) -> Option<usize> {
    match target {
        "/dev/stdin" => Some(0),
        "/dev/stdout" => Some(1),
        "/dev/stderr" => Some(2),
        _ => target.strip_prefix("/dev/fd/")?.parse::<usize>().ok(),
    }
}

/// `sh` and `bash` run this flash-sh. Always on Windows (there is no sh there, and `bash` on
/// PATH is usually System32\bash.exe, the WSL launcher); elsewhere only when PATH has neither
/// (FLASH_SH_SELF_SH=1 forces it, for tests). FLASH_SH_SELF_SH=0 turns it off.
pub(crate) fn self_shell(name: &str) -> bool {
    self_shell_with(name, std::env::var("FLASH_SH_SELF_SH").ok().as_deref())
}

fn self_shell_with(name: &str, setting: Option<&str>) -> bool {
    if path::IS_WIN && name == "fsh" {
        return true;
    }
    if name != "sh" && name != "bash" {
        return false;
    }
    match setting {
        Some("0") => false,
        Some("1") => true,
        _ => path::IS_WIN,
    }
}

#[cold]
#[inline(never)]
fn err_readonly(name: &str) -> String {
    format!("{}: readonly variable", name)
}

#[cold]
#[inline(never)]
fn err_bad_sub(name: &str, idx: Option<i64>) -> String {
    match idx {
        Some(i) => format!("{}[{}]: bad array subscript", name, i),
        None => format!("{}: bad array subscript", name),
    }
}

#[cold]
#[inline(never)]
fn err_bad_fd(target: &str) -> String {
    format!("{}: Bad file descriptor", target)
}

#[cold]
#[inline(never)]
fn err_target_io(target: &str, e: &std::io::Error) -> String {
    format!("{}: {}", target, io_err_text(e))
}

impl Shell {
    #[inline(never)]
    fn run_case(&mut self, word: &Word, arms: &[(Vec<Word>, Program, CaseTerm)], io: &mut Io) -> R<i32> {
        if !self.traps.is_empty() {
            match self.maybe_debug_cmd(|| "case ...".to_string(), io)? {
                Some(Ok(true)) => return Ok(0),
                Some(Err(e)) => return Err(e),
                _ => {}
            }
        }
        // Zero-allocation subject for literals, `$((...))`, plain scalar `$x` / `"$x"` (up to 256 B),
        // and stack-formatted integers (`Value::Int`), immune to body mutations on `;;&`.
        let mut subj_stack = [0u8; 256];
        let borrowed_lit: Option<&str> = match word.parts.as_slice() {
            [WordPart::Lit(t)] | [WordPart::SQ(t)] => Some(t.as_str()),
            _ => None,
        };
        let stack_len: Option<usize> = if borrowed_lit.is_some() {
            None
        } else {
            let arith_opt = match word.parts.as_slice() {
                [WordPart::Arith(aw)] => Some(aw),
                [WordPart::DQ(inner)] => match inner.as_slice() {
                    [WordPart::Arith(aw)] => Some(aw),
                    _ => None,
                },
                _ => None,
            };
            if let Some(aw) = arith_opt {
                let n = self.arith_word(aw, io)?;
                Some(fmt_i64_bytes(n, &mut subj_stack))
            } else if !self.has_nref {
                let pe_opt = match word.parts.as_slice() {
                    [WordPart::Param(pe)] => Some(pe),
                    [WordPart::DQ(inner)] => match inner.as_slice() {
                        [WordPart::Param(pe)] => Some(pe),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(pe) = pe_opt {
                    if matches!(pe.sub, Subscript::None)
                        && matches!(pe.op, ParamOp::Plain)
                        && !may_be_special_read(&pe.name)
                    {
                        match self.lookup(&pe.name) {
                            Some(Var { val: Value::Int(n), unset: false, .. }) => {
                                Some(fmt_i64_bytes(*n, &mut subj_stack))
                            }
                            Some(Var { val: Value::Str(s), unset: false, .. }) if s.len() <= subj_stack.len() => {
                                subj_stack[..s.len()].copy_from_slice(s.as_bytes());
                                Some(s.len())
                            }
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
            }
        };
        let subject_owned;
        let subject: &str = if let Some(lit) = borrowed_lit {
            lit
        } else if let Some(len) = stack_len {
            std::str::from_utf8(&subj_stack[..len]).unwrap()
        } else {
            subject_owned = self.expand_nosplit(word, io)?;
            subject_owned.as_str()
        };
        let nocase = self.opts.nocasematch;
        let extglob = self.opts.extglob();
        let mut i = 0;
        let mut fall = false;
        let mut st = 0;
        while i < arms.len() {
            let (pats, body, term) = &arms[i];
            let mut hit = fall;
            if !hit {
                for p in pats {
                    let matched = match p.parts.as_slice() {
                        [WordPart::Lit(ps)] => {
                            if let Some(m) = fast_case_lit_match(subject, ps, extglob, nocase) {
                                m
                            } else {
                                cond_glob_get(self, ps, nocase).matches(subject)
                            }
                        }
                        [WordPart::SQ(ps)] if !nocase => subject == ps.as_str(),
                        [WordPart::SQ(ps)] if subject.is_ascii() && ps.is_ascii() => subject.eq_ignore_ascii_case(ps),
                        _ => {
                            let mut pat = self.expand_pattern(p, io)?;
                            pat.nocase = nocase;
                            pat.matches(subject)
                        }
                    };
                    if matched {
                        hit = true;
                        break;
                    }
                }
            }
            if hit {
                if body.items.is_empty() {
                    st = 0;
                } else if !self.opts.errexit
                    && !self.opts.xtrace
                    && self.traps.is_empty()
                    && body.items.len() == 1
                    && !body.items[0].background
                    && body.items[0].cmd.rest.is_empty()
                    && !body.items[0].cmd.first.negate
                    && body.items[0].cmd.first.time.is_none()
                    && body.items[0].cmd.first.cmds.len() == 1
                {
                    if let Command::Compound(Compound::Arith(bw, bline), redirs) = &*body.items[0].cmd.first.cmds[0] {
                        if redirs.is_empty() {
                            self.line = *bline;
                            st = match self.arith_cmd(bw, io)? {
                                Some(v) if v != 0 => 0,
                                _ => 1,
                            };
                            self.status = st;
                            self.set_pipestatus(&[st]);
                        } else {
                            st = self.run_program(body, io)?;
                        }
                    } else {
                        st = self.run_program(body, io)?;
                    }
                } else {
                    st = self.run_program(body, io)?;
                }
                match term {
                    CaseTerm::Break => return Ok(st),
                    CaseTerm::Fallthrough => fall = true,
                    CaseTerm::Continue => fall = false,
                }
            }
            i += 1;
        }
        Ok(st)
    }

    /// Zero-parse integer read for `$1`..`$9`, plain scalar `$x`, `${x:-N}`, `${m[$k]:-N}`, `${m[$k]}`.
    /// Only returns `Some(n)` when the value is strictly a plain decimal integer (no expressions,
    /// no nounset errors, no namerefs) so all error / complex cases fall through to the full parser.
    fn try_param_as_i64(&self, pe: &ParamExp) -> Option<i64> {
        if self.has_nref {
            return None;
        }
        let default_int = |op: &ParamOp| -> Option<(bool, i64)> {
            if let ParamOp::Default(colon, w) = op {
                let s = match w.parts.as_slice() {
                    [WordPart::Lit(t)] | [WordPart::SQ(t)] => t.as_str(),
                    _ => return None,
                };
                return Some((*colon, crate::arith::plain_int(s)?));
            }
            None
        };
        match &pe.sub {
            Subscript::None => {
                if matches!(pe.op, ParamOp::Plain)
                    && pe.name.len() == 1
                    && (b'1'..=b'9').contains(&pe.name.as_bytes()[0])
                {
                    let idx = (pe.name.as_bytes()[0] - b'1') as usize;
                    return self.pos.get(idx).and_then(|s| crate::arith::plain_int(s));
                }
                if may_be_special_read(&pe.name) {
                    return None;
                }
                if matches!(pe.op, ParamOp::Plain) {
                    return match self.lookup(&pe.name) {
                        Some(Var { val: Value::Int(n), unset: false, .. }) => Some(*n),
                        Some(Var { val: Value::Str(s), unset: false, .. }) => crate::arith::plain_int(s),
                        _ => None,
                    };
                }
                if matches!(pe.op, ParamOp::Length) {
                    return match self.lookup(&pe.name) {
                        Some(Var { val: Value::Str(s), unset: false, .. }) => {
                            Some((if s.is_ascii() { s.len() } else { s.chars().count() }) as i64)
                        }
                        Some(Var { val: Value::Int(n), unset: false, .. }) => {
                            let mut nb = [0u8; 24];
                            Some(fmt_i64_bytes(*n, &mut nb) as i64)
                        }
                        Some(Var { unset: true, .. }) | None if !self.opts.nounset => Some(0),
                        _ => None,
                    };
                }
                let (colon, def_n) = default_int(&pe.op)?;
                match self.lookup(&pe.name) {
                    Some(Var { val: Value::Int(n), unset: false, .. }) => Some(*n),
                    Some(Var { val: Value::Str(s), unset: false, .. }) => {
                        if s.is_empty() && colon {
                            Some(def_n)
                        } else {
                            crate::arith::plain_int(s)
                        }
                    }
                    Some(Var { unset: true, .. }) | None => Some(def_n),
                    _ => None,
                }
            }
            Subscript::Index(idx_w) => {
                if may_be_special_read(&pe.name) {
                    return None;
                }
                let is_plain = matches!(pe.op, ParamOp::Plain);
                let def_opt = if is_plain { None } else { Some(default_int(&pe.op)?) };
                let Some(var) = self.lookup(&pe.name) else {
                    return None;
                };
                if var.unset {
                    return None;
                }
                match &var.val {
                    Value::Arr(arr) => {
                        let idx_i: i64 = match idx_w.parts.as_slice() {
                            [WordPart::Lit(t)] | [WordPart::SQ(t)] => crate::arith::plain_int(t)?,
                            [WordPart::Param(kp)]
                                if matches!(kp.sub, Subscript::None)
                                    && matches!(kp.op, ParamOp::Plain)
                                    && !may_be_special_read(&kp.name) =>
                            {
                                match self.lookup(&kp.name) {
                                    Some(Var { val: Value::Int(n), unset: false, .. }) => *n,
                                    Some(Var { val: Value::Str(s), unset: false, .. }) => crate::arith::plain_int(s)?,
                                    _ => return None,
                                }
                            }
                            _ => return None,
                        };
                        if idx_i < 0 {
                            return None;
                        }
                        match arr.get(&(idx_i as usize)) {
                            Some(s) => {
                                if s.is_empty() {
                                    if let Some((true, def_n)) = def_opt {
                                        Some(def_n)
                                    } else {
                                        None
                                    }
                                } else {
                                    crate::arith::plain_int(s)
                                }
                            }
                            None => def_opt.map(|(_, d)| d),
                        }
                    }
                    Value::Assoc(map) => {
                        let mut kbuf = [0u8; 128];
                        let key_s: &str = match idx_w.parts.as_slice() {
                            [WordPart::Lit(t)] | [WordPart::SQ(t)] if !t.is_empty() => t.as_str(),
                            [WordPart::Param(kp)]
                                if matches!(kp.sub, Subscript::None)
                                    && matches!(kp.op, ParamOp::Plain)
                                    && !may_be_special_read(&kp.name) =>
                            {
                                match self.lookup(&kp.name) {
                                    Some(Var { val: Value::Str(s), unset: false, .. }) if !s.is_empty() => s.as_str(),
                                    Some(Var { val: Value::Int(n), unset: false, .. }) => {
                                        let len = fmt_i64_bytes(*n, &mut kbuf);
                                        std::str::from_utf8(&kbuf[..len]).unwrap()
                                    }
                                    _ => return None,
                                }
                            }
                            _ => return None,
                        };
                        match map.get(key_s) {
                            Some(s) => {
                                if s.is_empty() {
                                    if let Some((true, def_n)) = def_opt {
                                        Some(def_n)
                                    } else {
                                        None
                                    }
                                } else {
                                    crate::arith::plain_int(s)
                                }
                            }
                            None => def_opt.map(|(_, d)| d),
                        }
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Zero-parse fast path for `(( var op= $param ))` / `(( var = $param ))` (e.g. `(( s += $1 ))`).
    /// Bypasses string concatenation, lexing, AST allocation, and `PARSE_CACHE` thrashing.
    #[inline(never)]
    fn try_fast_param_arith_cmd(&mut self, w: &Word) -> Option<i64> {
        if self.has_nref || self.opts.allexport {
            return None;
        }
        let (pre, pe) = match w.parts.as_slice() {
            [WordPart::Lit(pre), WordPart::Param(pe)] => (pre.as_str(), pe),
            [WordPart::Lit(pre), WordPart::Param(pe), WordPart::Lit(post)] if post.trim().is_empty() => {
                (pre.as_str(), pe)
            }
            _ => return None,
        };
        let pre = pre.trim();
        let (var_part, op) = if let Some(v) = pre.strip_suffix("+=") {
            (v, b'+')
        } else if let Some(v) = pre.strip_suffix("-=") {
            (v, b'-')
        } else if let Some(v) = pre.strip_suffix("*=") {
            (v, b'*')
        } else if let Some(v) = pre.strip_suffix("/=") {
            (v, b'/')
        } else if let Some(v) = pre.strip_suffix("%=") {
            (v, b'%')
        } else if let Some(v) = pre.strip_suffix('=') {
            if matches!(v.as_bytes().last(), Some(b'=' | b'!' | b'<' | b'>' | b'&' | b'^' | b'|')) {
                return None;
            }
            (v, b'=')
        } else {
            return None;
        };
        let var = var_part.trim();
        let vb = var.as_bytes();
        if vb.is_empty()
            || !(vb[0].is_ascii_alphabetic() || vb[0] == b'_')
            || !vb[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
            || may_be_special_read(var)
            || matches!(var, "OPTIND" | "PATH" | "PATHEXT" | "RANDOM" | "SECONDS" | "FUNCNEST" | "SHELLOPTS" | "BASHOPTS")
        {
            return None;
        }
        let rhs = self.try_param_as_i64(pe)?;
        if matches!(op, b'/' | b'%') && rhs == 0 {
            return None;
        }
        let old = match self.lookup_raw(var) {
            Some(v) => {
                if v.readonly || v.nref || v.case != 0 {
                    return None;
                }
                if op == b'=' {
                    0
                } else if v.unset {
                    if self.opts.nounset {
                        return None;
                    }
                    0
                } else {
                    match &v.val {
                        Value::Int(n) => *n,
                        Value::Str(s) => {
                            if s.trim().is_empty() {
                                0
                            } else {
                                crate::arith::plain_int(s)?
                            }
                        }
                        _ => return None,
                    }
                }
            }
            None => {
                if op != b'=' && self.opts.nounset {
                    return None;
                }
                0
            }
        };
        if matches!(op, b'/' | b'%') && old == i64::MIN && rhs == -1 {
            return None;
        }
        let nv = match op {
            b'=' => rhs,
            b'+' => old.wrapping_add(rhs),
            b'-' => old.wrapping_sub(rhs),
            b'*' => old.wrapping_mul(rhs),
            b'/' => old.wrapping_div(rhs),
            b'%' => old.wrapping_rem(rhs),
            _ => unreachable!(),
        };
        self.set_var_int(var, nv).ok()?;
        Some(nv)
    }

    /// Zero-parse fast path for `$(( $param op CONST ))` / `$(( ${m[$k]:-0} + 1 ))` / `$(( CONST op $param ))`.
    #[inline(never)]
    fn try_fast_param_arith_word(&self, w: &Word) -> Option<i64> {
        if self.has_nref {
            return None;
        }
        let apply_op = |lhs: i64, op: u8, rhs: i64| -> Option<i64> {
            match op {
                b'+' => Some(lhs.wrapping_add(rhs)),
                b'-' => Some(lhs.wrapping_sub(rhs)),
                b'*' => Some(lhs.wrapping_mul(rhs)),
                b'/' if rhs != 0 && !(lhs == i64::MIN && rhs == -1) => Some(lhs.wrapping_div(rhs)),
                b'%' if rhs != 0 && !(lhs == i64::MIN && rhs == -1) => Some(lhs.wrapping_rem(rhs)),
                _ => None,
            }
        };
        let tail_opt: Option<(&ParamExp, &str)> = match w.parts.as_slice() {
            [WordPart::Param(pe), WordPart::Lit(tail)] => Some((pe, tail.as_str())),
            [WordPart::Lit(lead), WordPart::Param(pe), WordPart::Lit(tail)] if lead.trim().is_empty() => {
                Some((pe, tail.as_str()))
            }
            _ => None,
        };
        if let Some((pe, tail)) = tail_opt {
            let t = tail.trim();
            let tb = t.as_bytes();
            if tb.len() >= 2 && matches!(tb[0], b'+' | b'-' | b'*' | b'/' | b'%') {
                let op = tb[0];
                let next = tb[1];
                if next == b'=' || next == op {
                    return None;
                }
                let rhs = crate::arith::plain_int(t[1..].trim())?;
                let lhs = self.try_param_as_i64(pe)?;
                return apply_op(lhs, op, rhs);
            }
        }
        // Flat additive chain with params/vars/ints, e.g. `$(( n + ${#a} + ${#b} ))` or `$(( a - $b + 1 ))`.
        if w.parts.len() >= 2 {
            let mut acc: i64 = 0;
            let mut sign: i64 = 1;
            let mut expect_term = true;
            let mut any_term = false;
            let eval_ident = |tok: &str| -> Option<i64> {
                if let Some(n) = crate::arith::plain_int(tok) {
                    return Some(n);
                }
                let tb = tok.as_bytes();
                if tb.is_empty()
                    || !(tb[0].is_ascii_alphabetic() || tb[0] == b'_')
                    || !tb[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    || may_be_special_read(tok)
                {
                    return None;
                }
                match self.lookup(tok) {
                    Some(Var { val: Value::Int(n), unset: false, .. }) => Some(*n),
                    Some(Var { val: Value::Str(s), unset: false, .. }) => {
                        if s.trim().is_empty() { Some(0) } else { crate::arith::plain_int(s) }
                    }
                    Some(Var { unset: true, .. }) | None if !self.opts.nounset => Some(0),
                    _ => None,
                }
            };
            for part in &w.parts {
                match part {
                    WordPart::Param(pe) => {
                        if !expect_term {
                            return None;
                        }
                        let v = self.try_param_as_i64(pe)?;
                        acc = if sign >= 0 { acc.wrapping_add(v) } else { acc.wrapping_sub(v) };
                        expect_term = false;
                        any_term = true;
                    }
                    WordPart::Lit(lit) => {
                        let bs = lit.as_bytes();
                        let mut i = 0usize;
                        while i < bs.len() {
                            while i < bs.len() && bs[i].is_ascii_whitespace() {
                                i += 1;
                            }
                            if i >= bs.len() {
                                break;
                            }
                            let c = bs[i];
                            if c == b'+' || c == b'-' {
                                if expect_term || bs.get(i + 1) == Some(&c) || bs.get(i + 1) == Some(&b'=') {
                                    return None;
                                }
                                sign = if c == b'+' { 1 } else { -1 };
                                expect_term = true;
                                i += 1;
                            } else if c.is_ascii_alphanumeric() || c == b'_' {
                                if !expect_term {
                                    return None;
                                }
                                let start = i;
                                while i < bs.len() && (bs[i].is_ascii_alphanumeric() || bs[i] == b'_') {
                                    i += 1;
                                }
                                let v = eval_ident(&lit[start..i])?;
                                acc = if sign >= 0 { acc.wrapping_add(v) } else { acc.wrapping_sub(v) };
                                expect_term = false;
                                any_term = true;
                            } else {
                                return None;
                            }
                        }
                    }
                    _ => return None,
                }
            }
            if any_term && !expect_term {
                return Some(acc);
            }
        }
        None
    }

    /// The `(( ))` command and the three parts of `for (( ; ; ))`: like bash, an evaluation
    /// error there (readonly variable, division by 0, bad syntax) prints the message and
    /// makes the command fail with status 1 (`None`) instead of ending the script. An
    /// expansion error, and `set -u` on an unset name, still go the fatal way as before.
    pub fn arith_cmd(&mut self, w: &Word, io: &Io) -> R<Option<i64>> {
        if w.parts.len() >= 2 {
            if let Some(v) = self.try_fast_param_arith_cmd(w) {
                return Ok(Some(v));
            }
        }
        let owned;
        let s: &str = match w.parts.as_slice() {
            [WordPart::Lit(t)] => t.as_str(),
            _ => {
                owned = self.expand_nosplit(w, io)?;
                &owned
            }
        };
        let r = crate::arith::eval_cmd(s, self);
        self.arith_eval_result(r, io)
    }

    #[inline]
    pub fn flush_arith_warns(&mut self, io: &Io) {
        if self.rare.is_some() {
            self.flush_arith_warns_slow(io);
        }
    }

    #[cold]
    #[inline(never)]
    fn flush_arith_warns_slow(&mut self, io: &Io) {
        if let Some(warns) = self.rare.as_deref_mut().and_then(|r| {
            if r.arith_warns.is_empty() { None } else { Some(std::mem::take(&mut r.arith_warns)) }
        }) {
            for w in warns {
                self.errmsg(io, &w);
            }
        }
    }

    fn arith_eval_result(&mut self, res: Result<i64, (String, bool)>, io: &Io) -> R<Option<i64>> {
        self.flush_arith_warns(io);
        match res {
            Ok(v) => Ok(Some(v)),
            Err((e, is_sub)) => {
                // bash: `((: 1/0 : division by 0 (...)`; a readonly name or array subscript error is reported bare
                if !is_sub && crate::arith::is_expr_err(&e) {
                    self.errf(io, format_args!("((: {}", e));
                } else {
                    self.errmsg(io, &e);
                }
                if crate::arith::is_unbound(&e) {
                    Err(Flow::Exit(self.fatal_status()))
                } else if is_sub && crate::arith::is_expr_err(&e) {
                    Err(Flow::IntArith(1))
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn arith_word_result(&mut self, res: Result<i64, (String, bool)>, io: &Io) -> R<i64> {
        self.flush_arith_warns(io);
        match res {
            Ok(v) => Ok(v),
            Err((e, is_sub)) => {
                self.errmsg(io, &e);
                // `set -u` and an unset name: like any unbound expansion (127 for -c, 1 for a
                // script file); bad array subscript aborts the line (or `-c` with 1); other
                // arithmetic expansion errors abort the command (and exit under `set -o posix`).
                if crate::arith::is_unbound(&e) {
                    Err(Flow::Exit(self.fatal_status()))
                } else if is_sub && crate::arith::is_expr_err(&e) {
                    Err(Flow::IntArith(1))
                } else {
                    Err(Flow::ArithAbort(1))
                }
            }
        }
    }

    pub fn arith_word(&mut self, w: &Word, io: &Io) -> R<i64> {
        if w.parts.len() >= 2 {
            if let Some(v) = self.try_fast_param_arith_word(w) {
                return Ok(v);
            }
        }
        // `(( i < 10 ))`: plain text needs no expansion - evaluate it in place, no copy
        let owned;
        let s: &str = match w.parts.as_slice() {
            [WordPart::Lit(t)] => t.as_str(),
            _ => {
                owned = self.expand_nosplit(w, io)?;
                &owned
            }
        };
        let res = crate::arith::eval_cmd(s, self);
        self.arith_word_result(res, io)
    }

    /// `[[ a -eq b ]]` operand: an arithmetic error prints `[[: ...` and makes this comparison
    /// false (bash: `[[ 1/0 -eq 1 || 1 -eq 1 ]]` is true, `[[ ! 1/0 -eq 1 ]]` too).
    fn cond_arith(&mut self, s: &str, io: &Io) -> R<Option<i64>> {
        if let Some(n) = crate::arith::plain_int(s) {
            return Ok(Some(n));
        }
        match crate::arith::eval(s, self) {
            Ok(v) => Ok(Some(v)),
            Err(e) => {
                if crate::arith::is_expr_err(&e) {
                    self.errf(io, format_args!("[[: {}", e));
                } else {
                    self.errmsg(io, &e);
                }
                if crate::arith::is_unbound(&e) {
                    return Err(Flow::Exit(self.fatal_status()));
                }
                Ok(None)
            }
        }
    }

    /// Zero-allocation helper reading a plain decimal literal or scalar integer variable from a `Word`.
    /// Used by `[[ $i -gt N ]]` and `[ "$i" -gt N ]` hot loops.
    fn try_word_as_i64(&self, w: &Word, allow_unquoted_var: bool) -> Option<i64> {
        match w.parts.as_slice() {
            [WordPart::Lit(s)] | [WordPart::SQ(s)] => crate::arith::plain_int(s),
            [WordPart::DQ(inner)] => match inner.as_slice() {
                [WordPart::SQ(s)] | [WordPart::Lit(s)] => crate::arith::plain_int(s),
                [WordPart::Param(pe)]
                    if matches!(pe.sub, Subscript::None)
                        && matches!(pe.op, ParamOp::Plain)
                        && !(may_be_special_read(&pe.name) && is_special_arith_var(&pe.name)) =>
                {
                    match self.lookup_raw(&pe.name) {
                        Some(Var { val: Value::Int(n), unset: false, .. }) => Some(*n),
                        Some(Var { val: Value::Str(s), unset: false, .. }) => crate::arith::plain_int(s),
                        _ => None,
                    }
                }
                _ => None,
            },
            [WordPart::Param(pe)]
                if allow_unquoted_var
                    && matches!(pe.sub, Subscript::None)
                    && matches!(pe.op, ParamOp::Plain)
                    && !(may_be_special_read(&pe.name) && is_special_arith_var(&pe.name)) =>
            {
                match self.lookup_raw(&pe.name) {
                    Some(Var { val: Value::Int(n), unset: false, .. }) => Some(*n),
                    Some(Var { val: Value::Str(s), unset: false, .. }) => crate::arith::plain_int(s),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn eval_cond(&mut self, e: &CondExpr, io: &Io) -> R<Option<bool>> {
        Ok(Some(match e {
            CondExpr::And(a, b) => match self.eval_cond(a, io)? {
                None => return Ok(None),
                Some(false) => false,
                Some(true) => match self.eval_cond(b, io)? {
                    None => return Ok(None),
                    Some(v) => v,
                },
            },
            CondExpr::Or(a, b) => match self.eval_cond(a, io)? {
                Some(true) => true,
                Some(false) | None => match self.eval_cond(b, io)? {
                    None => return Ok(None),
                    Some(v) => v,
                },
            },
            CondExpr::Not(a) => match self.eval_cond(a, io)? {
                Some(true) => false,
                Some(false) | None => true,
            },
            CondExpr::Word(w) => !self.expand_nosplit(w, io)?.is_empty(),
            CondExpr::Unary(op, w) => {
                let v = self.expand_nosplit(w, io)?;
                if op == "-v" {
                    return Ok(Some(self.var_test_set(&v, io, true)?));
                }
                builtins::test_unary(self, io, op, &v)
            }
            CondExpr::Binary(op, a, b) => {
                if matches!(op.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge") && !self.has_nref {
                    if let (Some(li), Some(ri)) = (self.try_word_as_i64(a, true), self.try_word_as_i64(b, true)) {
                        return Ok(Some(match op.as_str() {
                            "-eq" => li == ri,
                            "-ne" => li != ri,
                            "-lt" => li < ri,
                            "-le" => li <= ri,
                            "-gt" => li > ri,
                            _ => li >= ri,
                        }));
                    }
                }
                if matches!(op.as_str(), "==" | "=" | "!=") && !self.has_nref {
                    if let [WordPart::Param(pe)] = a.parts.as_slice() {
                        if matches!(pe.sub, Subscript::None)
                            && matches!(pe.op, ParamOp::Plain)
                            && !(may_be_special_read(&pe.name) && is_special_arith_var(&pe.name))
                        {
                            if let Some(Var { val: Value::Str(l), unset: false, .. }) = self.lookup_raw(&pe.name) {
                                match b.parts.as_slice() {
                                    [WordPart::Lit(ps)] => {
                                        let m = cond_glob_get(self, ps, self.opts.nocasematch).matches(l);
                                        return Ok(Some(if op == "!=" { !m } else { m }));
                                    }
                                    [WordPart::SQ(ps)] if !self.opts.nocasematch => {
                                        let m = l.as_str() == ps.as_str();
                                        return Ok(Some(if op == "!=" { !m } else { m }));
                                    }
                                    [WordPart::SQ(ps)] if l.is_ascii() && ps.is_ascii() => {
                                        let m = l.eq_ignore_ascii_case(ps);
                                        return Ok(Some(if op == "!=" { !m } else { m }));
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                if op == "=~" && !self.has_nref {
                    // Zero-allocation stack-buffer fast path for `[[ "pre$var" =~ lit ]]` / `[[ "$var" =~ lit ]]`.
                    let stack_lhs = |sh: &Shell, buf: &mut [u8; 256]| -> Option<usize> {
                        let parts = match a.parts.as_slice() {
                            [WordPart::DQ(inner)] => inner.as_slice(),
                            other => other,
                        };
                        let mut len = 0usize;
                        for p in parts {
                            match p {
                                WordPart::Lit(t) | WordPart::SQ(t) => {
                                    let tb = t.as_bytes();
                                    if len + tb.len() > buf.len() { return None; }
                                    buf[len..len + tb.len()].copy_from_slice(tb);
                                    len += tb.len();
                                }
                                WordPart::Param(pe)
                                    if matches!(pe.sub, Subscript::None)
                                        && matches!(pe.op, ParamOp::Plain)
                                        && !may_be_special_read(&pe.name) =>
                                {
                                    match sh.lookup(&pe.name) {
                                        Some(Var { val: Value::Str(s), unset: false, .. }) => {
                                            let sb = s.as_bytes();
                                            if len + sb.len() > buf.len() { return None; }
                                            buf[len..len + sb.len()].copy_from_slice(sb);
                                            len += sb.len();
                                        }
                                        Some(Var { val: Value::Int(n), unset: false, .. }) => {
                                            let mut nb = [0u8; 24];
                                            let nl = fmt_i64_bytes(*n, &mut nb);
                                            if len + nl > buf.len() { return None; }
                                            buf[len..len + nl].copy_from_slice(&nb[..nl]);
                                            len += nl;
                                        }
                                        Some(Var { unset: true, .. }) | None if !sh.opts.nounset => {}
                                        _ => return None,
                                    }
                                }
                                _ => return None,
                            }
                        }
                        Some(len)
                    };
                    let mut rbuf = [0u8; 256];
                    let re_fast: Option<&str> = match b.parts.as_slice() {
                        [WordPart::Lit(re_lit)] => Some(re_lit.as_str()),
                        [WordPart::Param(pe)]
                            if matches!(pe.sub, Subscript::None)
                                && matches!(pe.op, ParamOp::Plain)
                                && !may_be_special_read(&pe.name) =>
                        {
                            match self.lookup(&pe.name) {
                                Some(Var { val: Value::Str(s), unset: false, .. }) if s.len() <= rbuf.len() => {
                                    rbuf[..s.len()].copy_from_slice(s.as_bytes());
                                    std::str::from_utf8(&rbuf[..s.len()]).ok()
                                }
                                Some(Var { val: Value::Int(n), unset: false, .. }) => {
                                    let nl = fmt_i64_bytes(*n, &mut rbuf);
                                    std::str::from_utf8(&rbuf[..nl]).ok()
                                }
                                Some(Var { unset: true, .. }) | None if !self.opts.nounset => Some(""),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    if let Some(re_lit) = re_fast {
                        let mut lbuf = [0u8; 256];
                        if let Some(llen) = stack_lhs(self, &mut lbuf) {
                            let l_str = std::str::from_utf8(&lbuf[..llen]).unwrap();
                            let nocase = self.opts.nocasematch;
                            if let Some(sr) = crate::runtime::regex::parse_simple_re(re_lit) {
                                if let Some(found) = sr.find(l_str, nocase) {
                                    return Ok(Some(match found {
                                        Some((s, e)) => {
                                            set_rematch_single(self, &l_str[s..e]);
                                            true
                                        }
                                        None => {
                                            clear_rematch(self);
                                            false
                                        }
                                    }));
                                }
                            }
                            let Some(m) = cond_regex_match(self, io, l_str, re_lit, nocase) else {
                                return Ok(None);
                            };
                            return Ok(Some(m));
                        }
                    }
                }
                let l = self.expand_nosplit(a, io)?;
                match op.as_str() {
                    "==" | "=" | "!=" => {
                        let m = match b.parts.as_slice() {
                            [WordPart::Lit(ps)] => cond_glob_get(self, ps, self.opts.nocasematch).matches(&l),
                            [WordPart::SQ(ps)] if !self.opts.nocasematch => l.as_str() == ps.as_str(),
                            [WordPart::SQ(ps)] if l.is_ascii() && ps.is_ascii() => l.eq_ignore_ascii_case(ps),
                            _ => {
                                let mut pat = self.expand_pattern(b, io)?;
                                pat.nocase = self.opts.nocasematch;
                                pat.matches(&l)
                            }
                        };
                        if op == "!=" {
                            !m
                        } else {
                            m
                        }
                    }
                    "=~" => {
                        let owned;
                        let re_raw: &str = match b.parts.as_slice() {
                            [WordPart::Lit(t)] => t.as_str(),
                            _ => {
                                owned = self.expand_regex(b, io)?;
                                &owned
                            }
                        };
                        let nocase = self.opts.nocasematch;
                        if let Some(sr) = crate::runtime::regex::parse_simple_re(re_raw) {
                            if let Some(found) = sr.find(&l, nocase) {
                                match found {
                                    Some((s, e)) => {
                                        let matched = if s == 0 && e == l.len() { l } else { l[s..e].to_string() };
                                        let _ = self.set_array("BASH_REMATCH", vec![matched]);
                                        true
                                    }
                                    None => {
                                        let _ = self.set_array("BASH_REMATCH", vec![]);
                                        false
                                    }
                                }
                            } else {
                                let Some(m) = cond_regex_match(self, io, &l, re_raw, nocase) else { return Ok(None) };
                                m
                            }
                        } else {
                            let Some(m) = cond_regex_match(self, io, &l, re_raw, nocase) else { return Ok(None) };
                            m
                        }
                    }
                    "<" => l < self.expand_nosplit(b, io)?,
                    ">" => l > self.expand_nosplit(b, io)?,
                    _ => {
                        let r = self.expand_nosplit(b, io)?;
                        if matches!(op.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge") {
                            // operands that are already plain decimal numbers skip the arithmetic evaluator
                            let Some(li) = self.cond_arith(&l, io)? else { return Ok(Some(false)) };
                            let Some(ri) = self.cond_arith(&r, io)? else { return Ok(Some(false)) };
                            match op.as_str() {
                                "-eq" => li == ri,
                                "-ne" => li != ri,
                                "-lt" => li < ri,
                                "-le" => li <= ri,
                                "-gt" => li > ri,
                                _ => li >= ri,
                            }
                        } else {
                            match builtins::test_binary(self, op, &l, &r) {
                                Some(b) => b,
                                None => return Ok(None),
                            }
                        }
                    }
                }
            }
        }))
    }

    // [[ -v ]] expands a quoted associative subscript once even under
    // assoc_expand_once. The test builtin receives an already expanded argument.
    pub fn var_test_set(&mut self, v: &str, io: &Io, conditional: bool) -> R<bool> {
        if !v.contains('[') {
            return Ok(self.is_set(v));
        }
        let (name, key) = match crate::expand::split_subscripted(v) {
            Some(x) => x,
            None => return Ok(false),
        };
        let val = match self.lookup(name) {
            Some(x) if !x.unset => &x.val,
            _ => return Ok(false),
        };
        if matches!(val, Value::Assoc(_)) {
            if (conditional || !self.opts.shopt_enabled("assoc_expand_once"))
                && key.contains(['$', '\\', '\'', '"', '`'])
            {
                if let Ok(w) = crate::parser::parse_subscript(key) {
                    if crate::expand::inert_parts(&w.parts) {
                        let k = self.expand_nosplit(&w, io)?;
                        return Ok(matches!(self.lookup(name).filter(|x| !x.unset).map(|x| &x.val), Some(Value::Assoc(m)) if m.contains_key(&k)));
                    }
                }
            }
            return Ok(matches!(val, Value::Assoc(m) if m.contains_key(key)));
        }
        match key {
            "" => return Ok(false),
            "@" | "*" => {
                return Ok(match val {
                    Value::Arr(m) => !m.is_empty(),
                    _ => true,
                })
            }
            _ => {}
        }
        let idx = match crate::arith::eval(key, self) {
            Ok(i) => i,
            Err(e) => {
                self.errmsg(io, &e);
                if crate::arith::is_unbound(&e) {
                    return Err(Flow::Exit(self.fatal_status()));
                }
                return Err(Flow::Exit(1));
            }
        };
        // Evaluating an index can change the array. Reborrow instead of cloning
        // every element before evaluation. Only negative indices need the end.
        let Some(val) = self.lookup(name).filter(|v| !v.unset).map(|v| &v.val) else { return Ok(false); };
        let i = match val {
            Value::Arr(m) if idx < 0 => m.keys().next_back().map_or(0, |k| *k as i64 + 1) + idx,
            _ => idx,
        };
        if i < 0 {
            self.errf(io, format_args!("{}: bad array subscript", name));
            return Ok(false);
        }
        Ok(match val {
            Value::Arr(m) => m.contains_key(&(i as usize)),
            _ => i == 0,
        })
    }

    // ------------------------------------------------------- simple commands

    #[cold]
    #[inline(never)]
    fn maybe_debug_cmd(&mut self, cmd_src: impl FnOnce() -> String, io: &mut Io) -> R<Option<Result<bool, Flow>>> {
        if !self.in_trap && self.traps.contains_key("DEBUG") {
            self.rare.get_or_insert_with(Default::default).bash_command = cmd_src();
            match self.run_trap("DEBUG", io) {
                Ok(rc) => {
                    if self.opts.extdebug() && rc != 0 {
                        if rc == 2 && (self.func_depth > 0 || self.source_depth > 0) {
                            return Err(Flow::Return(rc));
                        }
                        return Ok(Some(Ok(true)));
                    }
                }
                Err(f @ (Flow::Break(_) | Flow::Continue(_))) => {
                    return Ok(Some(Err(f)));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    #[cold]
    #[inline(never)]
    fn maybe_debug_simple(&mut self, sc: &SimpleCmd, io: &mut Io) -> R<Option<Result<bool, Flow>>> {
        self.maybe_debug_cmd(|| crate::jobs::simple_cmd_src(sc), io)
    }

    // ------------------------------------------------------------ assignments

    /// Zero-allocation fast path for simple single-param assignments (`y=${x##*/}`, `z=${y%.*}`,
    /// `t=${s//pat/rep}`, `x=${s:3:8}`, `x=${s,,}`, `n=${#s}`). Outlined with a single 256-byte
    /// stack buffer so `do_assign` stays compact for arithmetic/literal loops.
    #[inline(never)]
    fn try_fast_param_assign(&mut self, dst_name: &str, w: &Word) -> Option<Result<(), String>> {
        let parts_slice: &[WordPart] = match w.parts.as_slice() {
            [WordPart::DQ(inner)] => inner.as_slice(),
            other => other,
        };
        let (pre_s, pe, suf_s): (&str, &ParamExp, &str) = match parts_slice {
            [WordPart::Param(pe)] => ("", pe, ""),
            [WordPart::Param(pe), WordPart::Lit(suf) | WordPart::SQ(suf)] => ("", pe, suf.as_str()),
            [WordPart::Lit(pre) | WordPart::SQ(pre), WordPart::Param(pe)] => (pre.as_str(), pe, ""),
            [WordPart::Lit(pre) | WordPart::SQ(pre), WordPart::Param(pe), WordPart::Lit(suf) | WordPart::SQ(suf)] => {
                (pre.as_str(), pe, suf.as_str())
            }
            _ => return None,
        };
        if !matches!(pe.sub, Subscript::None) || may_be_special_read(&pe.name) {
            return None;
        }
        let pre_b = pre_s.as_bytes();
        let suf_b = suf_s.as_bytes();
        if pre_b.len() + suf_b.len() >= 256 {
            return None;
        }
        let mut stack = [0u8; 256];
        let total_len: usize = match &pe.op {
            ParamOp::RemPrefix(..) | ParamOp::RemSuffix(..) if pre_b.is_empty() && suf_b.is_empty() => {
                let Var { val: Value::Str(src), unset: false, .. } = self.lookup(&pe.name)? else {
                    return None;
                };
                let (lo, hi) = crate::expand::try_fast_strip_bounds(src, &pe.op)?;
                let len = hi - lo;
                if len > stack.len() {
                    return None;
                }
                stack[..len].copy_from_slice(&src.as_bytes()[lo..hi]);
                len
            }
            ParamOp::Replace(..) if !self.opts.nocasematch => {
                let Var { val: Value::Str(src), unset: false, .. } = self.lookup(&pe.name)? else {
                    return None;
                };
                stack[..pre_b.len()].copy_from_slice(pre_b);
                let avail = stack.len() - pre_b.len() - suf_b.len();
                let mid = crate::expand::try_fast_replace_into(
                    src,
                    &pe.op,
                    &mut stack[pre_b.len()..pre_b.len() + avail],
                )?;
                let end_mid = pre_b.len() + mid;
                stack[end_mid..end_mid + suf_b.len()].copy_from_slice(suf_b);
                end_mid + suf_b.len()
            }
            ParamOp::Substr(off_w, len_w) => {
                let parse_non_octal_i64 = |raw: &str| -> Option<i64> {
                    let ts = raw.trim();
                    let digits = ts.strip_prefix('-').or_else(|| ts.strip_prefix('+')).unwrap_or(ts);
                    if digits.is_empty() || (digits.len() > 1 && digits.starts_with('0')) {
                        return None;
                    }
                    ts.parse::<i64>().ok()
                };
                let eval_simple_i64 = |sh: &Shell, word: &Word| -> Option<i64> {
                    match word.parts.as_slice() {
                        [WordPart::Lit(t)] | [WordPart::SQ(t)] => {
                            if let Some(v) = parse_non_octal_i64(t) {
                                return Some(v);
                            }
                            let ts = t.trim();
                            let b = ts.as_bytes();
                            if !b.is_empty()
                                && (b[0].is_ascii_alphabetic() || b[0] == b'_')
                                && b.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_')
                                && !may_be_special_read(ts)
                            {
                                if let Some(Var { val: Value::Str(vs), unset: false, .. }) = sh.lookup(ts) {
                                    return parse_non_octal_i64(vs);
                                }
                            }
                            None
                        }
                        [WordPart::Param(vp)]
                            if matches!(vp.sub, Subscript::None)
                                && matches!(vp.op, ParamOp::Plain)
                                && !may_be_special_read(&vp.name) =>
                        {
                            if let Some(Var { val: Value::Str(vs), unset: false, .. }) = sh.lookup(&vp.name) {
                                parse_non_octal_i64(vs)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    }
                };
                let o = eval_simple_i64(self, off_w)?;
                let l_opt = match len_w {
                    None => None,
                    Some(lw) => Some(eval_simple_i64(self, lw)?),
                };
                let Var { val: Value::Str(src), unset: false, .. } = self.lookup(&pe.name)? else {
                    return None;
                };
                if !src.is_ascii() {
                    return None;
                }
                let n = src.len() as i64;
                let (s0, e0) = if (o < 0 && n + o < 0) || o > n {
                    (0usize, 0usize)
                } else {
                    let start = if o < 0 { n + o } else { o };
                    match l_opt {
                        None => (start as usize, n as usize),
                        Some(l) if l >= 0 => (start as usize, (start + l).min(n) as usize),
                        Some(l) if n + l >= start => (start as usize, (n + l) as usize),
                        Some(_) => return None,
                    }
                };
                let mid = e0 - s0;
                let tot = pre_b.len() + mid + suf_b.len();
                if tot > stack.len() {
                    return None;
                }
                stack[..pre_b.len()].copy_from_slice(pre_b);
                stack[pre_b.len()..pre_b.len() + mid].copy_from_slice(&src.as_bytes()[s0..e0]);
                stack[pre_b.len() + mid..tot].copy_from_slice(suf_b);
                tot
            }
            ParamOp::Case(all, mode, None) => {
                let Var { val: Value::Str(src), unset: false, .. } = self.lookup(&pe.name)? else {
                    return None;
                };
                let tot = pre_b.len() + src.len() + suf_b.len();
                if !src.is_ascii() || tot > stack.len() {
                    return None;
                }
                stack[..pre_b.len()].copy_from_slice(pre_b);
                let mid_slice = &mut stack[pre_b.len()..pre_b.len() + src.len()];
                mid_slice.copy_from_slice(src.as_bytes());
                if *all {
                    match mode {
                        1 => mid_slice.make_ascii_uppercase(),
                        0 => mid_slice.make_ascii_lowercase(),
                        _ => {
                            for b in mid_slice.iter_mut() {
                                if b.is_ascii_uppercase() {
                                    *b = b.to_ascii_lowercase();
                                } else {
                                    *b = b.to_ascii_uppercase();
                                }
                            }
                        }
                    }
                } else if let Some(b0) = mid_slice.first_mut() {
                    match mode {
                        1 => *b0 = b0.to_ascii_uppercase(),
                        0 => *b0 = b0.to_ascii_lowercase(),
                        _ => {
                            *b0 = if b0.is_ascii_uppercase() {
                                b0.to_ascii_lowercase()
                            } else {
                                b0.to_ascii_uppercase()
                            };
                        }
                    }
                }
                stack[pre_b.len() + src.len()..tot].copy_from_slice(suf_b);
                tot
            }
            ParamOp::Length if pre_b.len() + suf_b.len() + 24 <= stack.len() => {
                let Var { val: Value::Str(src), unset: false, .. } = self.lookup(&pe.name)? else {
                    return None;
                };
                if !src.is_ascii() {
                    return None;
                }
                let mut nb = [0u8; 24];
                let nlen = fmt_i64_bytes(src.len() as i64, &mut nb);
                let tot = pre_b.len() + nlen + suf_b.len();
                stack[..pre_b.len()].copy_from_slice(pre_b);
                stack[pre_b.len()..pre_b.len() + nlen].copy_from_slice(&nb[..nlen]);
                stack[pre_b.len() + nlen..tot].copy_from_slice(suf_b);
                tot
            }
            _ => return None,
        };
        let s = std::str::from_utf8(&stack[..total_len]).unwrap();
        Some(self.set_var_str(dst_name, s))
    }

    /// Outlined zero-allocation in-place associative-array update for `m[$k]=<simple>`:
    /// handles `$((...))`, `"lit"`, `$v`, `"pre$v"`, `"pre$((...))"`.
    #[inline(never)]
    fn try_fast_assoc_assign(
        &mut self,
        name: &str,
        idx: &Word,
        w: &Word,
        io: &Io,
    ) -> R<Option<Result<(), String>>> {
        let is_assoc = matches!(self.lookup(name).map(|v| &v.val), Some(Value::Assoc(_)));
        if !is_assoc {
            return Ok(None);
        }
        let mut kbuf = [0u8; 128];
        let klen: Option<usize> = match idx.parts.as_slice() {
            [WordPart::Lit(t)] | [WordPart::SQ(t)] if !t.is_empty() && t.len() <= kbuf.len() => {
                kbuf[..t.len()].copy_from_slice(t.as_bytes());
                Some(t.len())
            }
            [WordPart::Param(kp)]
                if matches!(kp.sub, Subscript::None)
                    && matches!(kp.op, ParamOp::Plain)
                    && !may_be_special_read(&kp.name) =>
            {
                match self.lookup(&kp.name) {
                    Some(Var { val: Value::Str(s), unset: false, .. })
                        if !s.is_empty() && s.len() <= kbuf.len() =>
                    {
                        kbuf[..s.len()].copy_from_slice(s.as_bytes());
                        Some(s.len())
                    }
                    Some(Var { val: Value::Int(n), unset: false, .. }) => {
                        Some(fmt_i64_bytes(*n, &mut kbuf))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(kl) = klen else { return Ok(None) };
        let mut vbuf = [0u8; 128];
        let vlen: Option<usize> = match w.parts.as_slice() {
            [WordPart::Arith(aw)] => {
                let n = self.arith_word(aw, io)?;
                Some(fmt_i64_bytes(n, &mut vbuf))
            }
            [WordPart::Lit(t)] | [WordPart::SQ(t)] if t.len() <= vbuf.len() => {
                vbuf[..t.len()].copy_from_slice(t.as_bytes());
                Some(t.len())
            }
            [WordPart::Param(vp)]
                if matches!(vp.sub, Subscript::None)
                    && matches!(vp.op, ParamOp::Plain)
                    && !may_be_special_read(&vp.name) =>
            {
                match self.lookup(&vp.name) {
                    Some(Var { val: Value::Str(s), unset: false, .. }) if s.len() <= vbuf.len() => {
                        vbuf[..s.len()].copy_from_slice(s.as_bytes());
                        Some(s.len())
                    }
                    Some(Var { val: Value::Int(n), unset: false, .. }) => {
                        Some(fmt_i64_bytes(*n, &mut vbuf))
                    }
                    _ => None,
                }
            }
            [WordPart::DQ(inner)] => match inner.as_slice() {
                [] => Some(0),
                [WordPart::Lit(t)] | [WordPart::SQ(t)] if t.len() <= vbuf.len() => {
                    vbuf[..t.len()].copy_from_slice(t.as_bytes());
                    Some(t.len())
                }
                [WordPart::Param(vp)]
                    if matches!(vp.sub, Subscript::None)
                        && matches!(vp.op, ParamOp::Plain)
                        && !may_be_special_read(&vp.name) =>
                {
                    match self.lookup(&vp.name) {
                        Some(Var { val: Value::Str(s), unset: false, .. }) if s.len() <= vbuf.len() => {
                            vbuf[..s.len()].copy_from_slice(s.as_bytes());
                            Some(s.len())
                        }
                        Some(Var { val: Value::Int(n), unset: false, .. }) => {
                            Some(fmt_i64_bytes(*n, &mut vbuf))
                        }
                        _ => None,
                    }
                }
                [WordPart::SQ(pre) | WordPart::Lit(pre), WordPart::Param(vp)]
                    if pre.len() <= 96
                        && matches!(vp.sub, Subscript::None)
                        && matches!(vp.op, ParamOp::Plain)
                        && !may_be_special_read(&vp.name) =>
                {
                    match self.lookup(&vp.name) {
                        Some(Var { val: Value::Str(s), unset: false, .. })
                            if pre.len() + s.len() <= vbuf.len() =>
                        {
                            vbuf[..pre.len()].copy_from_slice(pre.as_bytes());
                            vbuf[pre.len()..pre.len() + s.len()].copy_from_slice(s.as_bytes());
                            Some(pre.len() + s.len())
                        }
                        Some(Var { val: Value::Int(n), unset: false, .. }) => {
                            vbuf[..pre.len()].copy_from_slice(pre.as_bytes());
                            let mut nb = [0u8; 24];
                            let nl = fmt_i64_bytes(*n, &mut nb);
                            vbuf[pre.len()..pre.len() + nl].copy_from_slice(&nb[..nl]);
                            Some(pre.len() + nl)
                        }
                        _ => None,
                    }
                }
                [WordPart::SQ(pre) | WordPart::Lit(pre), WordPart::Arith(aw)] if pre.len() <= 96 => {
                    let n = self.arith_word(aw, io)?;
                    vbuf[..pre.len()].copy_from_slice(pre.as_bytes());
                    let mut nb = [0u8; 24];
                    let nl = fmt_i64_bytes(n, &mut nb);
                    vbuf[pre.len()..pre.len() + nl].copy_from_slice(&nb[..nl]);
                    Some(pre.len() + nl)
                }
                _ => None,
            },
            _ => None,
        };
        let Some(vl) = vlen else { return Ok(None) };
        let key_s = std::str::from_utf8(&kbuf[..kl]).unwrap();
        let val_s = std::str::from_utf8(&vbuf[..vl]).unwrap();
        let allexport = self.opts.allexport;
        if let Some(var) = self.lookup_mut_raw(name) {
            if !var.readonly && !var.integer && var.case == 0 {
                if let Value::Assoc(m) = &mut var.val {
                    if let Some(slot) = m.get_mut(key_s) {
                        slot.clear();
                        slot.push_str(val_s);
                    } else {
                        m.insert(key_s.to_owned(), val_s.to_owned());
                    }
                    var.unset = false;
                    if allexport {
                        var.exported = true;
                    }
                    return Ok(Some(Ok(())));
                }
            }
        }
        Ok(None)
    }

    /// Outlined fast path for single-element push `a+=($i)` / `a+=("v$i")` / `a+=("$x")` / `a+=(lit)`
    /// onto an existing mutable plain indexed array (single target HashMap lookup on fast values).
    #[inline(never)]
    fn try_fast_array_push(
        &mut self,
        name: &str,
        w: &Word,
        io: &Io,
    ) -> R<bool> {
        let fast_val: Option<String> = match w.parts.as_slice() {
            [WordPart::Param(vp)]
                if matches!(vp.sub, Subscript::None)
                    && matches!(vp.op, ParamOp::Plain)
                    && !may_be_special_read(&vp.name)
                    && self.ifs_str() == " \t\n" =>
            {
                match self.lookup(&vp.name) {
                    Some(Var { val: Value::Int(n), unset: false, .. }) => {
                        let mut nb = [0u8; 24];
                        let nl = fmt_i64_bytes(*n, &mut nb);
                        Some(std::str::from_utf8(&nb[..nl]).unwrap().to_owned())
                    }
                    Some(Var { val: Value::Str(s), unset: false, .. })
                        if !s.is_empty()
                            && !s.as_bytes().iter().any(|&b| {
                                matches!(b, b' ' | b'\t' | b'\n' | b'*' | b'?' | b'[' | b'\\' | b'(')
                            }) =>
                    {
                        Some(s.clone())
                    }
                    _ => return Ok(false),
                }
            }
            [WordPart::SQ(t)] => Some(t.clone()),
            [WordPart::Lit(t)]
                if !t.is_empty()
                    && !t.as_bytes().iter().any(|&b| {
                        matches!(b, b'[' | b'{' | b'*' | b'?' | b'\\' | b'(')
                    }) =>
            {
                Some(t.clone())
            }
            [WordPart::DQ(inner)] => {
                match inner.as_slice() {
                    [] => Some(String::new()),
                    [WordPart::SQ(t)] | [WordPart::Lit(t)] => Some(t.clone()),
                    [WordPart::Param(vp)]
                        if matches!(vp.sub, Subscript::None)
                            && matches!(vp.op, ParamOp::Plain)
                            && !may_be_special_read(&vp.name) =>
                    {
                        match self.lookup(&vp.name) {
                            Some(Var { val: Value::Str(s), unset: false, .. }) => Some(s.clone()),
                            Some(Var { val: Value::Int(n), unset: false, .. }) => {
                                let mut nb = [0u8; 24];
                                let nl = fmt_i64_bytes(*n, &mut nb);
                                Some(std::str::from_utf8(&nb[..nl]).unwrap().to_owned())
                            }
                            _ => None,
                        }
                    }
                    [WordPart::SQ(pre) | WordPart::Lit(pre), WordPart::Param(vp)]
                        if matches!(vp.sub, Subscript::None)
                            && matches!(vp.op, ParamOp::Plain)
                            && !may_be_special_read(&vp.name) =>
                    {
                        match self.lookup(&vp.name) {
                            Some(Var { val: Value::Str(s), unset: false, .. }) => {
                                let mut out = String::with_capacity(pre.len() + s.len());
                                out.push_str(pre);
                                out.push_str(s);
                                Some(out)
                            }
                            Some(Var { val: Value::Int(n), unset: false, .. }) => {
                                let mut nb = [0u8; 24];
                                let nl = fmt_i64_bytes(*n, &mut nb);
                                let mut out = String::with_capacity(pre.len() + nl);
                                out.push_str(pre);
                                out.push_str(std::str::from_utf8(&nb[..nl]).unwrap());
                                Some(out)
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                }
            }
            _ => return Ok(false),
        };
        if let Some(val) = fast_val {
            if let Some(Var { val: Value::Arr(map), readonly: false, integer: false, case: 0, unset: false, .. }) =
                self.binding_mut(name, false)
            {
                let next = map.keys().last().map_or(0, |k| k + 1);
                map.insert(next, val);
                return Ok(true);
            }
            return Ok(false);
        }
        let ready_arr = matches!(
            self.binding(name, false),
            Some(Var { val: Value::Arr(_), readonly: false, integer: false, case: 0, unset: false, .. })
        );
        if !ready_arr {
            return Ok(false);
        }
        let val = self.expand_nosplit(w, io)?;
        if let Some(var) = self.binding_mut(name, false) {
            if let Value::Arr(map) = &mut var.val {
                let next = map.keys().last().map_or(0, |k| k + 1);
                map.insert(next, val);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Returns Ok(Err(msg)) for a non-fatal assignment error.
    pub fn do_assign(&mut self, a: &Assign, io: &Io, global: bool) -> R<Result<(), String>> {
        match &a.value {
            AssignValue::Scalar(w) => {
                if a.index.is_none() && !a.append {
                    if let [WordPart::Arith(aw)] = w.parts.as_slice() {
                        let n = self.arith_word(aw, io)?;
                        return Ok(self.set_var_int_scoped(&a.name, n, global));
                    }
                    // Zero-allocation fast path for `k="prefix$((arith))"` (e.g. `k="k$((i%100))"`).
                    if !global && !self.has_nref {
                        if let [WordPart::DQ(inner)] = w.parts.as_slice() {
                            if let [WordPart::SQ(pre) | WordPart::Lit(pre), WordPart::Arith(aw)] = inner.as_slice() {
                                if pre.len() <= 96 {
                                    let n = self.arith_word(aw, io)?;
                                    let mut stack = [0u8; 128];
                                    stack[..pre.len()].copy_from_slice(pre.as_bytes());
                                    let mut nb = [0u8; 24];
                                    let nlen = fmt_i64_bytes(n, &mut nb);
                                    stack[pre.len()..pre.len() + nlen].copy_from_slice(&nb[..nlen]);
                                    let s = std::str::from_utf8(&stack[..pre.len() + nlen]).unwrap();
                                    return Ok(self.set_var_str(&a.name, s));
                                }
                            }
                        }
                    }
                    // Zero-allocation fast paths for `y=${x##*/}`, `z=${y%.*}`, `t=${s//pat/rep}`,
                    // `x=${s:3:8}`, `x=${s,,}`, `n=${#s}` (outlined to keep `do_assign` frame tiny).
                    if !global && !self.has_nref {
                        if let Some(res) = self.try_fast_param_assign(&a.name, w) {
                            return Ok(res);
                        }
                    }
                }
                if a.index.is_none() && a.append && !global && !self.has_nref {
                    // Zero-allocation in-place append for `s+="lit"` / `s+='lit'` / `s+=lit`.
                    let lit_opt: Option<&str> = match w.parts.as_slice() {
                        [] => Some(""),
                        [WordPart::Lit(t)] | [WordPart::SQ(t)] => Some(t.as_str()),
                        [WordPart::DQ(inner)] => match inner.as_slice() {
                            [] => Some(""),
                            [WordPart::SQ(t)] | [WordPart::Lit(t)] => Some(t.as_str()),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(lit) = lit_opt {
                        let is_special = a.name.len() >= 4
                            && matches!(a.name.as_bytes()[0], b'B' | b'F' | b'O' | b'P' | b'R' | b'S')
                            && matches!(
                                a.name.as_str(),
                                "OPTIND" | "PATH" | "PATHEXT" | "RANDOM" | "SECONDS" | "FUNCNEST" | "SHELLOPTS" | "BASHOPTS"
                            );
                        if !is_special && !self.has_nref {
                            let allexport = self.opts.allexport;
                            if let Some(v) = self.binding_mut(&a.name, false) {
                                if !v.readonly && !v.integer && v.case == 0 {
                                    if let Value::Str(s) = &mut v.val {
                                        if v.unset {
                                            s.clear();
                                            v.unset = false;
                                        }
                                        s.push_str(lit);
                                        if allexport {
                                            v.exported = true;
                                        }
                                        return Ok(Ok(()));
                                    }
                                }
                            }
                        }
                    }
                }
                // Outlined zero-allocation in-place associative-array update for `m[$k]=<simple>`.
                if !global && !a.append && !self.has_nref {
                    if let Some(idx) = &a.index {
                        if let Some(res) = self.try_fast_assoc_assign(&a.name, idx, w, io)? {
                            return Ok(res);
                        }
                    }
                }
                let v = self.expand_nosplit(w, io)?;
                if let Some(idx) = &a.index {
                    if idx.parts.is_empty() {
                        return Ok(Err(format!("{}[]: bad array subscript", a.name)));
                    }
                    let is_assoc = matches!(self.binding(&a.name, global).map(|v| &v.val), Some(Value::Assoc(_)));
                    let (key, i) = if is_assoc {
                        let key = self.expand_nosplit(idx, io)?;
                        if !global && !a.append && !self.has_nref && !key.is_empty() {
                            if let Some(var) = self.lookup_mut_raw(&a.name) {
                                if !var.readonly && !var.integer && var.case == 0 {
                                    if let Value::Assoc(m) = &mut var.val {
                                        if let Some(slot) = m.get_mut(&key) {
                                            *slot = v;
                                        } else {
                                            m.insert(key, v);
                                        }
                                        var.unset = false;
                                        return Ok(Ok(()));
                                    }
                                }
                            }
                        }
                        (key, 0)
                    } else {
                        let i = self.arith_word(idx, io)?;
                        (i.to_string(), i)
                    };
                    return Ok(self.set_elem_mode(&a.name, &key, i, v, a.append));
                }
                Ok(self.set_scalar_mode(&a.name, v, global, a.append))
            }
            AssignValue::Array(ws) => {
                // Outlined fast path for single-element push `a+=($i)` / `a+=("v$i")` onto an existing plain indexed array.
                if a.append && !global && !self.has_nref && ws.len() == 1 && a.name != "PIPESTATUS" {
                    if self.try_fast_array_push(&a.name, &ws[0], io)? {
                        return Ok(Ok(()));
                    }
                }
                let is_assoc = matches!(self.binding(&a.name, global).map(|v| &v.val), Some(Value::Assoc(_)));
                if is_assoc {
                    // Bash selects [key]=value / [key]+=value or alternating key/value from the
                    // first word. Expand all words before replacing the old map.
                    let explicit = ws.first().is_some_and(|w| split_compound_elem(w).is_some());
                    let mut entries: Vec<(String, bool, String)> = Vec::with_capacity(ws.len());
                    let mut mixed_err: Option<String> = None;
                    if explicit {
                        for w in ws {
                            if let Some((kw, app, vw)) = split_compound_elem(w) {
                                let k = self.expand_nosplit(&kw, io)?;
                                let v = self.expand_nosplit(&vw, io)?;
                                entries.push((k, app, v));
                            } else {
                                let bad = self.expand_nosplit(w, io)?;
                                mixed_err = Some(format!(
                                    "{}: {}: must use subscript when assigning associative array",
                                    a.name, bad
                                ));
                                break;
                            }
                        }
                    } else {
                        let mut it = ws.iter();
                        while let Some(kw) = it.next() {
                            let k = self.expand_nosplit(kw, io)?;
                            let v = match it.next() {
                                Some(vw) => self.expand_nosplit(vw, io)?,
                                None => String::new(),
                            };
                            entries.push((k, false, v));
                        }
                    }
                    let (is_ro, is_int, case) = match self.binding(&a.name, global) {
                        Some(v) => (v.readonly, v.integer, v.case),
                        None => return Ok(Ok(())),
                    };
                    if is_ro { return Ok(Err(err_readonly(&a.name))); }
                    if a.name == "PIPESTATUS" {
                        self.pipestatus_zero = false;
                    }
                    if let Some(var) = self.binding_mut(&a.name, global) {
                        if let Value::Assoc(map) = &mut var.val {
                            if !a.append { *map = AMap::default(); }
                        }
                        var.unset = false;
                    }
                    for (key, elem_append, val) in entries {
                        if key.is_empty() { self.errmsg(io, "bad array subscript"); return Ok(Ok(())); }
                        let val = if is_int {
                            let old = if elem_append {
                                self.binding(&a.name, global).and_then(|v| match &v.val {
                                    Value::Assoc(m) => m.get(&key).cloned(),
                                    _ => None,
                                })
                            } else { None };
                            match self.eval_int_val(&val, elem_append, old.as_deref()) {
                                Ok(s) => s,
                                Err(e) => return Ok(Err(e)),
                            }
                        } else if elem_append {
                            let old = self.binding(&a.name, global).and_then(|v| match &v.val {
                                Value::Assoc(m) => m.get(&key).cloned(),
                                _ => None,
                            });
                            old.unwrap_or_default() + &val
                        } else {
                            val
                        };
                        let val = Var::apply_case(case, val);
                        if let Some(Var { val: Value::Assoc(map), .. }) = self.binding_mut(&a.name, global) {
                            map.insert(key, val);
                        }
                    }
                    if let Some(e) = mixed_err {
                        return Ok(Err(e));
                    }
                    return Ok(Ok(()));
                }
                // Fast path: plain non-append indexed array with no `[k]=` subscripts (`a=({1..20000})`).
                let has_sub = ws.iter().any(|w| split_compound_elem(w).is_some());
                if !has_sub && !a.append {
                    let expanded = self.expand_words(ws, io)?;
                    let mut is_int = false;
                    let mut case = 0u8;
                    if let Some(var) = self.binding(&a.name, global) {
                        if var.readonly {
                            return Ok(Err(err_readonly(&a.name)));
                        }
                        is_int = var.integer;
                        case = var.case;
                    }
                    let mut m = BTreeMap::new();
                    for (idx, mut val) in expanded.into_iter().enumerate() {
                        if is_int {
                            val = match self.eval_int_val(&val, false, None) {
                                Ok(s) => s,
                                Err(e) => return Ok(Err(e)),
                            };
                        }
                        val = Var::apply_case(case, val);
                        m.insert(idx, val);
                    }
                    if a.name == "PIPESTATUS" {
                        self.pipestatus_zero = false;
                    }
                    if let Some(var) = self.binding_mut(&a.name, global) {
                        var.val = Value::Arr(m);
                        var.unset = false;
                    } else {
                        self.globals.insert(a.name.clone(), Var { val: Value::Arr(m), ..Var::new(String::new()) });
                    }
                    return Ok(Ok(()));
                }
                let mut vals: Vec<(Option<i64>, bool, String)> = vec![];
                for w in ws {
                    if let Some((kw, app, vw)) = split_compound_elem(w) {
                        let i = self.arith_word(&kw, io)?;
                        let v = self.expand_nosplit(&vw, io)?;
                        vals.push((Some(i), app, v));
                        continue;
                    }
                    for s in self.expand_words(std::slice::from_ref(w), io)? {
                        vals.push((None, false, s));
                    }
                }
                // All expansions have completed. Update in-place for plain append/assign
                // without moving the BTreeMap out when no arithmetic or keyed subscripts apply.
                let mut is_int = false;
                let mut case = 0u8;
                let mut m = BTreeMap::new();
                if let Some(var) = self.binding_mut(&a.name, global) {
                    if var.readonly {
                        return Ok(Err(err_readonly(&a.name)));
                    }
                    is_int = var.integer;
                    case = var.case;
                    if !is_int && vals.iter().all(|(i, app, _)| i.is_none() && !app) {
                        if !a.append || var.unset {
                            var.val = Value::Arr(BTreeMap::new());
                        } else if let Value::Str(s) = &mut var.val {
                            let mut mm = BTreeMap::new();
                            mm.insert(0usize, std::mem::take(s));
                            var.val = Value::Arr(mm);
                        } else if let Value::Int(n) = var.val {
                            let mut mm = BTreeMap::new();
                            mm.insert(0usize, n.to_string());
                            var.val = Value::Arr(mm);
                        }
                        var.unset = false;
                        if let Value::Arr(map) = &mut var.val {
                            let mut next = map.keys().last().map_or(0, |k| k + 1);
                            for (_, _, v) in vals {
                                let v = Var::apply_case(case, v);
                                map.insert(next, v);
                                next += 1;
                            }
                        }
                        return Ok(Ok(()));
                    }
                    if a.append && !var.unset {
                        match &mut var.val {
                            Value::Arr(old) => m = std::mem::take(old),
                            Value::Str(s) => { m.insert(0usize, std::mem::take(s)); }
                            Value::Int(n) => { m.insert(0usize, n.to_string()); }
                            _ => {}
                        }
                    }
                }
                let mut next = m.keys().last().map_or(0, |k| k + 1);
                for (i, elem_append, v) in vals {
                    let idx = match i {
                        // `[-1]=v` counts from the end; before the first element bash reports
                        // "[-9]=v: bad array subscript" and skips it (no write to element 0)
                        Some(x) if x < 0 => {
                            let r = m.keys().last().map_or(0, |k| *k as i64 + 1) + x;
                            if r < 0 {
                                self.errf(io, format_args!("[{}]={}: bad array subscript", x, v));
                                continue;
                            }
                            r as usize
                        }
                        Some(x) => x as usize,
                        None => next,
                    };
                    let v = if is_int {
                        let old = if elem_append { m.get(&idx).cloned() } else { None };
                        match self.eval_int_val(&v, elem_append, old.as_deref()) {
                            Ok(s) => s,
                            Err(e) => {
                                if a.name == "PIPESTATUS" {
                                    self.pipestatus_zero = false;
                                }
                                if let Some(var) = self.binding_mut(&a.name, global) {
                                    var.val = Value::Arr(m);
                                    var.unset = false;
                                }
                                return Ok(Err(e));
                            }
                        }
                    } else if elem_append {
                        m.get(&idx).cloned().unwrap_or_default() + &v
                    } else {
                        v
                    };
                    let v = Var::apply_case(case, v);
                    m.insert(idx, v);
                    next = idx + 1;
                }
                if a.name == "PIPESTATUS" {
                    self.pipestatus_zero = false;
                }
                if let Some(v) = self.binding_mut(&a.name, global) {
                    v.val = Value::Arr(m);
                    v.unset = false;
                } else {
                    self.globals.insert(a.name.clone(), Var { val: Value::Arr(m), ..Var::new(String::new()) });
                }
                Ok(Ok(()))
            }
        }
    }

    pub fn get_elem(&self, name: &str, key: &str, idx: i64) -> Option<String> {
        match &self.lookup(name).filter(|v| !v.unset)?.val {
            Value::Str(s) => {
                if idx == 0 {
                    Some(s.clone())
                } else {
                    None
                }
            }
            Value::Int(n) => {
                if idx == 0 {
                    Some(n.to_string())
                } else {
                    None
                }
            }
            Value::Arr(m) => {
                let i = if idx < 0 {
                    let len = m.keys().last().map_or(0, |k| *k as i64 + 1);
                    len + idx
                } else {
                    idx
                };
                if i < 0 {
                    return None;
                }
                m.get(&(i as usize)).cloned()
            }
            Value::Assoc(m) => m.get(key).cloned(),
        }
    }

    /// Run the EXIT trap (once). Returns the exit status if the trap itself ran `exit N`.
    pub fn run_exit_trap(&mut self, io: &mut Io) -> Option<i32> {
        if self.exit_trap_done {
            return None;
        }
        if let Some(t) = self.traps.remove("EXIT") {
            self.exit_trap_done = true;
            if t.is_empty() {
                return None;
            }
            let st = self.status;
            self.rare.get_or_insert_with(Default::default).exit_trap_status = Some(st);
            let r = self.run_source(&t, io);
            if let Some(rare) = self.rare.as_mut() {
                rare.exit_trap_status = None;
            }
            self.status = st;
            self.traps.remove("EXIT");
            if let Err(Flow::Exit(n)) = r {
                return Some(n);
            }
        }
        None
    }

    /// Exit status for a fatal expansion error here (see `paren_sub`).
    pub fn fatal_status(&self) -> i32 {
        if self.paren_sub || self.opts.errexit {
            1
        } else {
            fatal_expansion_status()
        }
    }

    pub(crate) fn expansion_error(&self) -> Flow {
        if self.opts.interactive && self.subshell == 0 {
            Flow::CmdAbort(1)
        } else {
            Flow::Exit(self.fatal_status())
        }
    }

    /// A copy of the shell for a subshell: own $BASHPID, traps reset (ignored signals stay ignored).
    pub fn subshell_clone(&self) -> Shell {
        let mut sub = self.clone();
        sub.subshell += 1;
        sub.loop_depth = 0;
        sub.exit_trap_done = false;
        sub.bare_exec_persisted = false;
        if let Some(rare) = sub.rare.as_mut() {
            rare.exit_trap_status = None;
            rare.temp_saved.clear();
            rare.pipe_outsubs.clear();
        }
        sub.bashpid = crate::jobs::synthetic_id();
        if !self.traps.is_empty() {
            sub.rare.get_or_insert_with(Default::default).subshell_traps = self.traps.clone();
        }
        sub.traps.retain(|k, v| {
            v.is_empty()
                || (self.opts.errtrace && k == "ERR")
                || (self.opts.functrace && (k == "DEBUG" || k == "RETURN"))
        });
        sub
    }

    /// Run a trap's command text with $? and $PIPESTATUS preserved; control flow propagates.
    pub fn run_trap(&mut self, name: &str, io: &mut Io) -> R<i32> {
        let cmd = match self.traps.get(name) {
            Some(c) if !c.is_empty() => c.clone(),
            _ => return Ok(0),
        };
        if self.in_trap {
            return Ok(0);
        }
        self.in_trap = true;
        let st = self.status;
        let line = self.line;
        let saved_ps = self.globals.get("PIPESTATUS").cloned();
        self.trap_line = Some(line);
        let r = self.run_source(&cmd, io);
        let trap_rc = match &r {
            Ok(c) => *c,
            Err(Flow::Return(n)) => *n,
            _ => self.status,
        };
        self.trap_line = None;
        self.in_trap = false;
        self.status = st;
        self.line = line;
        if let Some(ps) = saved_ps {
            self.pipestatus_zero = false;
            self.globals.insert("PIPESTATUS".into(), ps);
        }
        match r {
            Err(Flow::Exit(n)) => Err(Flow::Exit(n)),
            Err(Flow::Return(n)) => Err(Flow::Return(n)),
            Err(Flow::Break(n)) => Err(Flow::Break(n)),
            Err(Flow::Continue(n)) => Err(Flow::Continue(n)),
            _ => Ok(trap_rc),
        }
    }

    /// Synchronize signal-trap / ignored-signal flags to `crate::proc` (top-level shell only).
    pub fn sync_proc_traps(&self) {
        if self.subshell > 0 {
            return;
        }
        let has_any = self.traps.iter().any(|(k, _)| {
            k == "EXIT" || crate::jobs::sig_num(k).is_some()
        });
        crate::proc::set_has_trap(has_any);
        for &(num, name) in crate::jobs::SIGNALS {
            let ign = self.traps.get(name).is_some_and(|cmd| cmd.is_empty());
            crate::proc::set_sig_ignored(num, ign);
        }
    }

    /// Deliver any pending external soft/OS signals (`kill` / `timeout`) to this shell.
    pub fn check_pending_signals(&mut self, io: &mut Io) -> R<()> {
        if crate::proc::interactive_interrupt() {
            return Err(Flow::CmdAbort(130));
        }
        if self.subshell > 0 {
            return Ok(());
        }
        while let Some(sig) = crate::proc::take_pending_signal() {
            let name = crate::jobs::sig_name(sig);
            match name.and_then(|n| self.traps.get(n).cloned()) {
                Some(cmd) if cmd.is_empty() => {}
                Some(_) => {
                    if let Some(n) = name {
                        self.run_trap(n, io)?;
                    }
                }
                None => {
                    self.rare.get_or_insert_with(Default::default).signal_exit = true;
                    flush_out();
                    return Err(Flow::Exit(128 + sig));
                }
            }
        }
        Ok(())
    }

    /// After a builtin: deliver a signal the script sent to itself (`kill -TERM $$`).
    #[inline]
    fn after_builtin(&mut self, io: &mut Io) -> R<()> {
        if crate::proc::has_pending_signal() {
            self.check_pending_signals(io)?;
        }
        if SELF_SIG_ANY.load(std::sync::atomic::Ordering::Relaxed) {
            self.after_builtin_self_sig(io)?;
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn after_builtin_self_sig(&mut self, io: &mut Io) -> R<()> {
        let pend: Vec<String> = SIG_TRAP_PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
        for cmd in pend {
            let st = self.status;
            let r = self.run_source(&cmd, io);
            self.status = st;
            if let Err(Flow::Exit(n)) = r {
                return Err(Flow::Exit(n));
            }
        }
        let sig = SELF_SIGNAL.with(|s| s.replace(0));
        if sig != 0 {
            self.rare.get_or_insert_with(Default::default).signal_exit = true;
            flush_out();
            return Err(Flow::Exit(128 + sig));
        }
        Ok(())
    }
}

struct CondFastCap1 {
    anchored_start: bool,
    anchored_end: bool,
    prefix: Vec<u8>,
    class: Box<[bool; 256]>,
    suffix: Vec<u8>,
}

impl CondFastCap1 {
    /// Returns `Some((full_s, full_e, cap_s, cap_e))` if matched.
    #[inline]
    fn find(&self, hay: &str) -> Option<(usize, usize, usize, usize)> {
        let b = hay.as_bytes();
        let plen = self.prefix.len();
        let slen = self.suffix.len();
        if self.anchored_start && self.anchored_end {
            if b.len() <= plen + slen {
                return None;
            }
            if !b.starts_with(&self.prefix) || !b.ends_with(&self.suffix) {
                return None;
            }
            let cs = plen;
            let ce = b.len() - slen;
            if b[cs..ce].iter().all(|&x| self.class[x as usize]) {
                return Some((0, b.len(), cs, ce));
            }
            return None;
        }
        if self.anchored_start {
            if b.len() <= plen + slen || !b.starts_with(&self.prefix) {
                return None;
            }
            let cs = plen;
            let mut ce = cs;
            while ce < b.len() && self.class[b[ce] as usize] {
                ce += 1;
            }
            if ce > cs && b[ce..].starts_with(&self.suffix) {
                return Some((0, ce + slen, cs, ce));
            }
            return None;
        }
        let mut pos = 0usize;
        while pos < b.len() {
            let rel = memchr::memmem::find(&b[pos..], &self.prefix)?;
            let hit = pos + rel;
            let cs = hit + plen;
            let mut ce = cs;
            while ce < b.len() && self.class[b[ce] as usize] {
                ce += 1;
            }
            if ce > cs && b[ce..].starts_with(&self.suffix) {
                let me = ce + slen;
                if !self.anchored_end || me == b.len() {
                    return Some((hit, me, cs, ce));
                }
            }
            pos = hit + 1;
        }
        None
    }
}

fn parse_cond_fast_cap1(pat: &str, nocase: bool) -> Option<CondFastCap1> {
    if nocase || pat.is_empty() {
        return None;
    }
    let mut bs = pat.as_bytes();
    let anchored_start = if bs.first() == Some(&b'^') {
        bs = &bs[1..];
        true
    } else {
        false
    };
    let anchored_end = if bs.last() == Some(&b'$') {
        bs = &bs[..bs.len() - 1];
        true
    } else {
        false
    };
    let is_meta = |b: u8| b < 0x20 || b >= 0x80 || b"^$.[]|()*+?{}\\".contains(&b);
    let mut i = 0usize;
    let mut prefix = Vec::new();
    while i < bs.len() && bs[i] != b'(' {
        if is_meta(bs[i]) {
            return None;
        }
        prefix.push(bs[i]);
        i += 1;
    }
    if i + 5 > bs.len() || bs[i] != b'(' || bs[i + 1] != b'[' {
        return None;
    }
    i += 2;
    if bs.get(i) == Some(&b'^') {
        return None;
    }
    let mut lut = [false; 256];
    let body_start = i;
    while i < bs.len() {
        let b = bs[i];
        if b == b']' && i > body_start {
            break;
        }
        if b == b'\\' || b >= 0x80 || (b == b'[' && bs.get(i + 1) == Some(&b':')) {
            return None;
        }
        if bs.get(i + 1) == Some(&b'-') && bs.get(i + 2).is_some_and(|&hi| hi != b']' && hi < 0x80 && hi != b'\\') {
            let hi = bs[i + 2];
            if b > hi {
                return None;
            }
            for c in b..=hi {
                lut[c as usize] = true;
            }
            i += 3;
        } else {
            lut[b as usize] = true;
            i += 1;
        }
    }
    if i + 3 > bs.len() || bs[i] != b']' || bs[i + 1] != b'+' || bs[i + 2] != b')' {
        return None;
    }
    i += 3;
    let mut suffix = Vec::new();
    while i < bs.len() {
        if is_meta(bs[i]) {
            return None;
        }
        suffix.push(bs[i]);
        i += 1;
    }
    if !lut.iter().any(|&v| v) {
        return None;
    }
    if !anchored_start && prefix.is_empty() {
        return None;
    }
    if !(anchored_start && anchored_end) && !suffix.is_empty() && lut[suffix[0] as usize] {
        return None;
    }
    if !anchored_start && anchored_end && !suffix.is_empty() {
        return None;
    }
    Some(CondFastCap1 { anchored_start, anchored_end, prefix, class: Box::new(lut), suffix })
}

struct CondRegex {
    re: regex::Regex,
    posix_alts: Option<(usize, Vec<(regex::Regex, Vec<usize>)>)>,
    fast_cap1: Option<CondFastCap1>,
    fixed_cap1: Option<(usize, usize)>,
    cap_locs: std::cell::RefCell<Option<regex::CaptureLocations>>,
}

/// If `pat` is case-sensitive and has the shape `PREFIX(INNER)SUFFIX` with plain literal
/// `PREFIX`/`SUFFIX` and a single non-nested capturing group `(INNER)`, returns `Some((pre, suf))`
/// so `[[ $s =~ pat ]]` can use pure-DFA `find` instead of the NFA capture engine.
fn cond_single_fixed_cap1(pat: &str, nocase: bool) -> Option<(usize, usize)> {
    if nocase {
        return None;
    }
    let bs = pat.as_bytes();
    let mut open = None;
    for (i, &b) in bs.iter().enumerate() {
        if b == b'(' {
            open = Some(i);
            break;
        }
        if b >= 0x80 || b == b'\n' || b"^$.[]|)*+?{}\\".contains(&b) {
            return None;
        }
    }
    let open = open?;
    if bs.get(open + 1) == Some(&b'?') {
        return None;
    }
    let mut i = open + 1;
    let mut in_class = false;
    let mut close = None;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(i + 1) == Some(&b'^') {
                        i += 1;
                    }
                    if bs.get(i + 1) == Some(&b']') {
                        i += 1;
                    }
                }
                b'(' => return None,
                b')' => {
                    close = Some(i);
                    break;
                }
                _ => {}
            }
        }
        i += 1;
    }
    let close = close?;
    let suffix = &bs[close + 1..];
    if suffix.iter().any(|&b| b >= 0x80 || b == b'\n' || b"^$.[]|()*+?{}\\".contains(&b)) {
        return None;
    }
    Some((open, suffix.len()))
}

thread_local! {
    /// emptied function-local variable tables, reused by call_function
    static FRAME_POOL: std::cell::RefCell<Vec<HashMap<String, Var>>> = const { std::cell::RefCell::new(Vec::new()) };
    /// emptied positional-argument Vecs, reused by call_function_owned
    static POS_POOL: std::cell::RefCell<Vec<Vec<String>>> = const { std::cell::RefCell::new(Vec::new()) };
    /// bounded O(1) cache for `[[ =~ ]]` compiled regexes (avoids recompiling and preserves DFA cache via Rc)
    static COND_RE_CACHE: std::cell::RefCell<crate::runtime::regex::BoundedReCache<Option<std::rc::Rc<CondRegex>>>> =
        std::cell::RefCell::new(crate::runtime::regex::BoundedReCache::new(2048));
    /// bounded O(1) cache for literal glob patterns in `[[ == ]]` and `case`
    static COND_GLOB_CACHE: std::cell::RefCell<crate::runtime::regex::BoundedReCache<std::rc::Rc<crate::pattern::Pattern>>> =
        std::cell::RefCell::new(crate::runtime::regex::BoundedReCache::new(1024));
}

#[inline]
fn fmt_i64_bytes(n: i64, dst: &mut [u8]) -> usize {
    let mut tmp = [0u8; 24];
    let mut v = n.unsigned_abs();
    let mut pos = tmp.len();
    loop {
        pos -= 1;
        tmp[pos] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if n < 0 {
        pos -= 1;
        tmp[pos] = b'-';
    }
    let len = tmp.len() - pos;
    dst[..len].copy_from_slice(&tmp[pos..]);
    len
}

fn cond_glob_get(sh: &Shell, raw: &str, nocase: bool) -> std::rc::Rc<crate::pattern::Pattern> {
    // The shared literal cache is keyed only by pattern and case sensitivity.
    if raw.contains('[') && (sh.shell_is_c_locale() || !sh.opts.shopt_enabled("globasciiranges")) {
        let mut pat = crate::pattern::compile_str(raw);
        pat.configure_ranges(sh);
        pat.nocase = nocase;
        return std::rc::Rc::new(pat);
    }
    COND_GLOB_CACHE.with(|c| {
        if let Some(hit) = c.borrow().get(raw, nocase) {
            return hit;
        }
        let chars: Vec<(char, bool)> = raw.chars().map(|ch| (ch, false)).collect();
        let mut pat = crate::pattern::compile(&chars);
        pat.nocase = nocase;
        let rc = std::rc::Rc::new(pat);
        c.borrow_mut().insert(raw, nocase, rc.clone());
        rc
    })
}

#[inline]
fn is_plain_reg_ident(name: &str) -> bool {
    let b = name.as_bytes();
    if b.is_empty() || !(b[0].is_ascii_alphabetic() || b[0] == b'_') {
        return false;
    }
    if !b[1..].iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        return false;
    }
    !matches!(
        name,
        "RANDOM" | "SRANDOM" | "EPOCHSECONDS" | "EPOCHREALTIME" | "_" | "SECONDS" | "LINENO"
        | "BASHPID" | "BASH_SUBSHELL" | "FUNCNAME" | "BASH_SOURCE" | "BASH_LINENO"
        | "SHELLOPTS" | "BASHOPTS" | "DIRSTACK" | "BASH_EXECUTION_STRING"
        | "OPTIND" | "PATH" | "PATHEXT" | "IFS" | "FUNCNEST" | "PIPESTATUS"
    )
}

#[inline]
fn fast_case_lit_match(subject: &str, pat: &str, extglob: bool, nocase: bool) -> Option<bool> {
    let pb = pat.as_bytes();
    if pb == b"*" {
        return Some(true);
    }
    let has_meta = |s: &[u8]| {
        s.iter().any(|&b| {
            matches!(b, b'*' | b'?' | b'[' | b'\\') || (extglob && b == b'(')
        })
    };
    if !has_meta(pb) {
        if !nocase {
            return Some(subject == pat);
        }
        if subject.is_ascii() && pat.is_ascii() {
            return Some(subject.eq_ignore_ascii_case(pat));
        }
        return None;
    }
    if nocase {
        return None;
    }
    if pb[0] == b'*' {
        let rest = &pb[1..];
        if !rest.is_empty() && rest[rest.len() - 1] == b'*' {
            let mid = &rest[..rest.len() - 1];
            if !has_meta(mid) {
                return Some(mid.is_empty() || memchr::memmem::find(subject.as_bytes(), mid).is_some());
            }
        } else if !has_meta(rest) {
            return Some(subject.as_bytes().ends_with(rest));
        }
    } else if pb[pb.len() - 1] == b'*' {
        let pre = &pb[..pb.len() - 1];
        if !has_meta(pre) {
            return Some(subject.as_bytes().starts_with(pre));
        }
    }
    None
}

fn cond_regex_get(raw: &str, nocase: bool) -> Option<std::rc::Rc<CondRegex>> {
    COND_RE_CACHE.with(|c| {
        if let Some(hit) = c.borrow().get(raw, nocase) {
            return hit;
        }
        let pat = crate::runtime::regex::ere_to_rust(raw);
        let src = if nocase { format!("(?i){}", pat) } else { pat.clone() };
        let compiled = regex::Regex::new(&src).ok().map(|re| {
            let posix_alts = crate::runtime::regex::expand_posix_alts_caps(raw, 64).and_then(|(total_caps, branches)| {
                let mut v = Vec::with_capacity(branches.len());
                for (b, map) in branches {
                    let bp = crate::runtime::regex::ere_to_rust(&b);
                    let bs = if nocase { format!("(?i){}", bp) } else { bp };
                    let bre = regex::Regex::new(&bs).ok()?;
                    if bre.captures_len() != map.len() {
                        return None;
                    }
                    v.push((bre, map));
                }
                Some((total_caps, v))
            });
            let fast_cap1 = if posix_alts.is_none() {
                parse_cond_fast_cap1(&pat, nocase)
            } else {
                None
            };
            let fixed_cap1 = if posix_alts.is_none() && fast_cap1.is_none() {
                cond_single_fixed_cap1(&pat, nocase)
            } else {
                None
            };
            std::rc::Rc::new(CondRegex { re, posix_alts, fast_cap1, fixed_cap1, cap_locs: std::cell::RefCell::new(None) })
        });
        c.borrow_mut().insert(raw, nocase, compiled.clone());
        compiled
    })
}

fn set_rematch_from_spans(sh: &mut Shell, hay: &str, spans: &[Option<(usize, usize)>]) {
    let n = spans.len();
    if let Some(Var { val: Value::Arr(arr), readonly: false, case: 0, nref: false, unset, .. }) =
        sh.lookup_mut("BASH_REMATCH")
    {
        *unset = false;
        for (i, sp) in spans.iter().enumerate() {
            let text = sp.map_or("", |(s, e)| &hay[s..e]);
            if let Some(slot) = arr.get_mut(&i) {
                slot.clear();
                slot.push_str(text);
            } else {
                arr.insert(i, text.to_string());
            }
        }
        if arr.len() > n {
            arr.split_off(&n);
        }
        return;
    }
    let v: Vec<String> = spans
        .iter()
        .map(|sp| sp.map_or(String::new(), |(s, e)| hay[s..e].to_string()))
        .collect();
    let _ = sh.set_array("BASH_REMATCH", v);
}

fn set_rematch_pair(sh: &mut Shell, s0: &str, s1: &str) {
    if let Some(Var { val: Value::Arr(arr), readonly: false, case: 0, nref: false, unset, .. }) =
        sh.lookup_mut("BASH_REMATCH")
    {
        *unset = false;
        for (i, text) in [(0usize, s0), (1usize, s1)] {
            if let Some(slot) = arr.get_mut(&i) {
                slot.clear();
                slot.push_str(text);
            } else {
                arr.insert(i, text.to_string());
            }
        }
        if arr.len() > 2 {
            arr.split_off(&2);
        }
        return;
    }
    let _ = sh.set_array("BASH_REMATCH", vec![s0.to_string(), s1.to_string()]);
}

fn set_rematch_from_locs(sh: &mut Shell, hay: &str, locs: &regex::CaptureLocations) {
    let n = locs.len();
    if let Some(Var { val: Value::Arr(arr), readonly: false, case: 0, nref: false, unset, .. }) =
        sh.lookup_mut("BASH_REMATCH")
    {
        *unset = false;
        for i in 0..n {
            let text = locs.get(i).map_or("", |(s, e)| &hay[s..e]);
            if let Some(slot) = arr.get_mut(&i) {
                slot.clear();
                slot.push_str(text);
            } else {
                arr.insert(i, text.to_string());
            }
        }
        if arr.len() > n {
            arr.split_off(&n);
        }
        return;
    }
    let v: Vec<String> = (0..n)
        .map(|i| locs.get(i).map_or(String::new(), |(s, e)| hay[s..e].to_string()))
        .collect();
    let _ = sh.set_array("BASH_REMATCH", v);
}

fn set_rematch_single(sh: &mut Shell, s: &str) {
    if let Some(Var { val: Value::Arr(arr), readonly: false, case: 0, nref: false, unset, .. }) =
        sh.lookup_mut("BASH_REMATCH")
    {
        *unset = false;
        if let Some(slot) = arr.get_mut(&0) {
            slot.clear();
            slot.push_str(s);
        } else {
            arr.insert(0, s.to_string());
        }
        if arr.len() > 1 {
            arr.split_off(&1);
        }
        return;
    }
    let _ = sh.set_array("BASH_REMATCH", vec![s.to_string()]);
}

fn clear_rematch(sh: &mut Shell) {
    if let Some(Var { val: Value::Arr(arr), readonly: false, case: 0, nref: false, unset, .. }) =
        sh.lookup_mut("BASH_REMATCH")
    {
        *unset = false;
        arr.clear();
        return;
    }
    let _ = sh.set_array("BASH_REMATCH", vec![]);
}

fn posix_spans_better(cand: &[Option<(usize, usize)>], best: &[Option<(usize, usize)>]) -> bool {
    let (cs0, ce0) = cand[0].unwrap();
    let (bs0, be0) = best[0].unwrap();
    if cs0 != bs0 {
        return cs0 < bs0;
    }
    if ce0 != be0 {
        return ce0 > be0;
    }
    let n = cand.len().min(best.len());
    for i in 1..n {
        match (cand[i], best[i]) {
            (Some((cs, ce)), Some((bs, be))) if (ce - cs) != (be - bs) => {
                return (ce - cs) > (be - bs);
            }
            (Some(_), None) => return true,
            (None, Some(_)) => return false,
            _ => {}
        }
    }
    false
}

fn cond_regex_match(sh: &mut Shell, io: &Io, l: &str, re_raw: &str, nocase: bool) -> Option<bool> {
    match cond_regex_get(re_raw, nocase) {
        Some(cr) => {
            if let Some((total_caps, ref alts)) = cr.posix_alts {
                let mut best: Option<Vec<Option<(usize, usize)>>> = None;
                let mut cand: Vec<Option<(usize, usize)>> = vec![None; total_caps];
                for (alt, map) in alts {
                    let mut locs = alt.capture_locations();
                    if alt.captures_read(&mut locs, l).is_some() {
                        cand.fill(None);
                        for (li, &gi) in map.iter().enumerate() {
                            cand[gi] = locs.get(li);
                        }
                        if best.as_ref().is_none_or(|b| posix_spans_better(&cand, b)) {
                            best = Some(cand.clone());
                        }
                    }
                }
                match best {
                    Some(spans) => {
                        set_rematch_from_spans(sh, l, &spans);
                        Some(true)
                    }
                    None => {
                        clear_rematch(sh);
                        Some(false)
                    }
                }
            } else if let Some(ref fc) = cr.fast_cap1 {
                match fc.find(l) {
                    Some((fs, fe, cs, ce)) => {
                        set_rematch_pair(sh, &l[fs..fe], &l[cs..ce]);
                        Some(true)
                    }
                    None => {
                        clear_rematch(sh);
                        Some(false)
                    }
                }
            } else if cr.re.captures_len() == 1 {
                match cr.re.find(l) {
                    Some(m) => {
                        set_rematch_single(sh, m.as_str());
                        Some(true)
                    }
                    None => {
                        clear_rematch(sh);
                        Some(false)
                    }
                }
            } else if let Some((pre, suf)) = cr.fixed_cap1 {
                match cr.re.find(l) {
                    Some(m) => {
                        let (ms, me) = (m.start(), m.end());
                        set_rematch_pair(sh, &l[ms..me], &l[ms + pre..me - suf]);
                        Some(true)
                    }
                    None => {
                        clear_rematch(sh);
                        Some(false)
                    }
                }
            } else {
                let mut locs = cr.cap_locs.borrow_mut().take().unwrap_or_else(|| cr.re.capture_locations());
                let matched = cr.re.captures_read(&mut locs, l).is_some();
                if matched {
                    set_rematch_from_locs(sh, l, &locs);
                } else {
                    clear_rematch(sh);
                }
                *cr.cap_locs.borrow_mut() = Some(locs);
                Some(matched)
            }
        }
        None => {
            sh.errf(io, format_args!("[[: invalid regular expression '{}'", re_raw));
            None
        }
    }
}

// None seals the registry once the process starts shutting down.
static PROCSUB_TEMPS: Mutex<Option<Vec<PathBuf>>> = Mutex::new(Some(Vec::new()));

/// A pending `>(cmd)`: cmd runs with the file as its stdin once the command that wrote the file
/// is done. `seq` orders the entries, `thread` is the thread (pipeline stage, command
/// substitution reader side…) that expanded it, and `persistent` marks one opened by a bare
/// `exec >(…)`, whose file stays the shell's output until the shell (or subshell) ends.
struct OutSub {
    seq: u64,
    thread: std::thread::ThreadId,
    persistent: bool,
    path: PathBuf,
    prog: Arc<Program>,
    sh: Shell,
    io: Io,
}
static OUTSUBS: Mutex<Vec<OutSub>> = Mutex::new(Vec::new());
static OUTSUB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// entries in OUTSUBS: lets every command skip the lock when there are none (the usual case)
static OUTSUB_PENDING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn create_procsub_temp(path: &std::path::Path) -> std::io::Result<File> {
    // Once a temp file can exist, Unix signals also need the cleanup thread,
    // even when the shell has not spawned an external command.
    #[cfg(unix)]
    crate::proc::start_sig_thread();
    let mut registry = PROCSUB_TEMPS.lock().unwrap();
    let paths = registry.as_mut().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Interrupted, "shell is shutting down")
    })?;
    let file = open_private_temp_file(path)?;
    paths.push(path.to_owned());
    Ok(file)
}

pub fn remove_procsub_temps() {
    // Serialize creation and removal with timeout and console/signal exits.
    let mut registry = PROCSUB_TEMPS.lock().unwrap();
    if let Some(paths) = registry.take() {
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn register_outsub(p: PathBuf, prog: Arc<Program>, sh: Shell, io: Io) {
    let seq = OUTSUB_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let thread = std::thread::current().id();
    let mut v = OUTSUBS.lock().unwrap();
    v.push(OutSub { seq, thread, persistent: false, path: p, prog, sh, io });
    OUTSUB_PENDING.store(v.len(), std::sync::atomic::Ordering::SeqCst);
}

/// The sequence number the next `>(cmd)` will get: a command notes it before it runs, and
/// afterwards hands it to `run_outsubs_since` / `persist_outsubs_since`.
#[inline]
pub fn outsub_mark() -> u64 {
    OUTSUB_SEQ.load(std::sync::atomic::Ordering::Acquire)
}

fn run_outsub(o: OutSub) {
    let OutSub { path, prog, mut sh, io, .. } = o;
    if let Ok(f) = File::open(&path) {
        let mut io2 = io.clone();
        io2.fds[0] = Some(Arc::new(f));
        let _um = crate::umask::scope(sh.umask);
        let _ = sh.run_program(&prog, &mut io2);
        flush_out();
        sh.finish_procsub_jobs(&mut io2);
    }
    // `io` (and with it any pipe write end the consumer writes to) is dropped here, so a reader
    // downstream (`| wc`, `$(…)`) sees end of file
}

/// Run the `>(cmd)` consumers this thread registered since `mark` (the writer is done with
/// their files). `with_persistent` also runs those kept by a bare `exec`: used when a subshell,
/// a pipeline stage or a command substitution ends, as its `exec` redirections end with it.
/// Before 1.0.3 they all ran only when flash-sh exited, while still holding the Io they were
/// expanded in: `x=$(echo hi > >(cat))` and `echo x | tee >(cat) | cat` waited for ever.
#[inline]
pub fn run_outsubs_since(mark: u64, with_persistent: bool) {
    if OUTSUB_PENDING.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return;
    }
    run_outsubs_since_slow(mark, with_persistent);
}

#[cold]
#[inline(never)]
fn run_outsubs_since_slow(mark: u64, with_persistent: bool) {
    let me = std::thread::current().id();
    let mine: Vec<OutSub> = {
        let mut v = OUTSUBS.lock().unwrap();
        let mut keep = Vec::with_capacity(v.len());
        let mut mine = vec![];
        for o in v.drain(..) {
            if o.thread == me && o.seq >= mark && (with_persistent || !o.persistent) {
                mine.push(o);
            } else {
                keep.push(o);
            }
        }
        *v = keep;
        OUTSUB_PENDING.store(v.len(), std::sync::atomic::Ordering::SeqCst);
        mine
    };
    for o in mine {
        run_outsub(o);
    }
}

/// `exec >(cmd)` (no command): the file stays open as the shell's output, so its consumer waits
/// until the shell or subshell ends.
pub fn persist_outsubs_since(mark: u64) {
    if OUTSUB_PENDING.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let me = std::thread::current().id();
    for o in OUTSUBS.lock().unwrap().iter_mut() {
        if o.thread == me && o.seq >= mark {
            o.persistent = true;
        }
    }
}

/// Run pending `>(cmd)` consumers (with their file as stdin) and delete temp files.
pub fn flush_procsubs() {
    loop {
        let subs: Vec<OutSub> = std::mem::take(&mut *OUTSUBS.lock().unwrap());
        OUTSUB_PENDING.store(0, std::sync::atomic::Ordering::SeqCst);
        if subs.is_empty() {
            break;
        }
        for o in subs {
            run_outsub(o);
        }
    }
    remove_procsub_temps();
}

/// Monotonic flag set once `kill` sends a self-signal so `after_builtin` skips TLS checks in normal scripts.
pub static SELF_SIG_ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

thread_local! {
    /// trap commands for signals the script sent to itself, run after the current builtin
    pub static SIG_TRAP_PENDING: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// a signal the script sent to itself with no trap: the shell (or subshell) ends with 128+sig
    pub static SELF_SIGNAL: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

/// Split a compound array word `[key]=val` or `[key]+=val` into `(key_word, append, val_word)`.
fn split_compound_elem(w: &Word) -> Option<(Word, bool, Word)> {
    let WordPart::Lit(first) = w.parts.first()? else { return None };
    if !first.starts_with('[') {
        return None;
    }
    let mut key_parts: Vec<WordPart> = Vec::new();
    let mut depth = 0usize;
    for (pi, part) in w.parts.iter().enumerate() {
        if let WordPart::Lit(s) = part {
            let bytes = s.as_bytes();
            let start = if pi == 0 { depth = 1; 1 } else { 0 };
            let mut i = start;
            while i < bytes.len() {
                match bytes[i] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            let (append, val_off) = if bytes.get(i + 1) == Some(&b'=') {
                                (false, i + 2)
                            } else if bytes.get(i + 1) == Some(&b'+') && bytes.get(i + 2) == Some(&b'=') {
                                (true, i + 3)
                            } else {
                                return None;
                            };
                            if i > start {
                                key_parts.push(WordPart::Lit(s[start..i].to_owned()));
                            }
                            let mut val_parts = Vec::new();
                            if val_off < s.len() {
                                val_parts.push(WordPart::Lit(s[val_off..].to_owned()));
                            }
                            val_parts.extend_from_slice(&w.parts[pi + 1..]);
                            return Some((Word { parts: key_parts }, append, Word { parts: val_parts }));
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if start < s.len() {
                key_parts.push(WordPart::Lit(s[start..].to_owned()));
            }
        } else {
            key_parts.push(part.clone());
        }
    }
    None
}

fn word_may_mutate(w: &Word) -> bool {
    w.parts.iter().any(|p| match p {
        WordPart::Arith(_) | WordPart::CmdSub(_) => true,
        WordPart::DQ(inner) => inner.iter().any(|x| match x {
            WordPart::Arith(_) | WordPart::CmdSub(_) => true,
            WordPart::Param(pe) => param_may_mutate(pe),
            _ => false,
        }),
        WordPart::Param(pe) => param_may_mutate(pe),
        _ => false,
    })
}

fn param_may_mutate(pe: &ParamExp) -> bool {
    matches!(pe.op, ParamOp::Assign(..) | ParamOp::Substr(..))
        || matches!(&pe.sub, Subscript::Index(w) if word_may_mutate(w))
        || match &pe.op {
            ParamOp::Default(_, w) | ParamOp::Alt(_, w) | ParamOp::Error(_, w)
            | ParamOp::RemPrefix(_, w) | ParamOp::RemSuffix(_, w) => word_may_mutate(w),
            ParamOp::Replace(_, p, r) => word_may_mutate(p) || word_may_mutate(r),
            ParamOp::Case(_, _, Some(w)) => word_may_mutate(w),
            ParamOp::IndirectOp(inner) => matches!(**inner, ParamOp::Assign(..)),
            _ => false,
        }
}

fn redirs_may_mutate(redirs: &[Redir]) -> bool {
    redirs.iter().any(|r| {
        word_may_mutate(&r.target)
            || r.heredoc.as_ref().and_then(|s| s.get()).is_some_and(word_may_mutate)
    })
}


pub fn quote_for_trace(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "_-./=:,+@%^".contains(c)) {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

#[inline]
fn may_be_special_read(name: &str) -> bool {
    let b = name.as_bytes();
    if b.len() == 1 {
        b[0] == b'_'
    } else {
        b.len() >= 6 && matches!(b[0], b'B' | b'D' | b'E' | b'F' | b'L' | b'R' | b'S')
    }
}

#[inline(never)]
fn is_special_arith_var(name: &str) -> bool {
    matches!(
        name,
        "RANDOM" | "SRANDOM" | "EPOCHSECONDS" | "EPOCHREALTIME" | "_" | "SECONDS" | "LINENO"
        | "BASHPID" | "BASH_SUBSHELL" | "FUNCNAME" | "BASH_SOURCE" | "BASH_LINENO"
        | "SHELLOPTS" | "BASHOPTS" | "DIRSTACK" | "BASH_EXECUTION_STRING"
    )
}

impl crate::arith::ArithEnv for Shell {
    fn get_int_fast(&self, name: &str) -> Option<i64> {
        if may_be_special_read(name) && is_special_arith_var(name) {
            return None;
        }
        match self.lookup(name) {
            Some(Var { val: Value::Int(n), unset: false, .. }) => Some(*n),
            Some(Var { val: Value::Str(s), unset: false, .. }) => crate::arith::plain_int(s),
            _ => None,
        }
    }
    fn get_var(&mut self, name: &str, idx: Option<i64>) -> Result<Option<String>, String> {
        Ok(match idx {
            None => return self.scalar_value(name),
            Some(i) => match self.get_elem(name, &i.to_string(), i) {
                Some(v) => Some(v),
                None if self.lookup(name).is_some_and(|v| !v.unset && matches!(v.val, Value::Arr(_) | Value::Assoc(_))) => {
                    Some(String::new())
                }
                None => None,
            },
        })
    }
    fn set_var(&mut self, name: &str, idx: Option<i64>, v: i64) -> Result<(), String> {
        if self.arith_ro > 0 {
            return Err(crate::arith::RO_MSG.to_string());
        }
        match idx {
            None => self.set_var_int(name, v),
            Some(i) => {
                if !self.has_nref && i >= 0 && name != "PIPESTATUS" {
                    if let Some(var) = self.lookup_mut_raw(name) {
                        if !var.readonly && !var.integer && var.case == 0 {
                            if let Value::Arr(m) = &mut var.val {
                                let mut nb = [0u8; 24];
                                let nlen = fmt_i64_bytes(v, &mut nb);
                                let s = std::str::from_utf8(&nb[..nlen]).unwrap();
                                let idx_u = i as usize;
                                if let Some(slot) = m.get_mut(&idx_u) {
                                    slot.clear();
                                    slot.push_str(s);
                                } else {
                                    m.insert(idx_u, s.to_string());
                                }
                                var.unset = false;
                                return Ok(());
                            }
                        }
                    }
                }
                if self.has_nref {
                    let resolved = self.resolve_ref(name).into_owned();
                    if resolved.contains('[') {
                        self.rare
                            .get_or_insert_with(Default::default)
                            .arith_warns
                            .push(err_bad_sub(&resolved, None));
                        return Ok(());
                    }
                }
                self.set_elem(name, &i.to_string(), i, v.to_string())
            }
        }
    }
    fn nounset(&self) -> bool {
        self.opts.nounset
    }
    fn is_assoc(&self, name: &str) -> bool {
        matches!(self.lookup(name).map(|v| &v.val), Some(Value::Assoc(_)))
    }
    fn get_key(&mut self, name: &str, key: &str) -> Result<Option<String>, String> {
        Ok(self.get_elem(name, key, 0))
    }
    fn get_key_int_fast(&self, name: &str, key: &str) -> Option<i64> {
        if let Some(Var { val: Value::Assoc(m), unset: false, .. }) = self.lookup(name) {
            return match m.get(key) {
                Some(s) => crate::arith::plain_int(s),
                None if !self.opts.nounset => Some(0),
                None => None,
            };
        }
        None
    }
    fn get_arr_int_fast(&self, name: &str, idx: i64) -> Option<i64> {
        if let Some(Var { val: Value::Arr(m), unset: false, .. }) = self.lookup(name) {
            let k = if idx >= 0 {
                idx as usize
            } else {
                let r = m.keys().last().map_or(0, |k| *k as i64 + 1) + idx;
                if r < 0 {
                    return None;
                }
                r as usize
            };
            return match m.get(&k) {
                Some(s) => crate::arith::plain_int(s),
                None if !self.opts.nounset => Some(0),
                None => None,
            };
        }
        None
    }
    fn set_key(&mut self, name: &str, key: &str, v: i64) -> Result<(), String> {
        if self.arith_ro > 0 {
            return Err(crate::arith::RO_MSG.to_string());
        }
        if !self.has_nref && !key.is_empty() {
            if let Some(var) = self.lookup_mut_raw(name) {
                if !var.readonly && !var.integer && var.case == 0 {
                    if let Value::Assoc(m) = &mut var.val {
                        let mut nb = [0u8; 24];
                        let nlen = fmt_i64_bytes(v, &mut nb);
                        let s = std::str::from_utf8(&nb[..nlen]).unwrap();
                        if let Some(slot) = m.get_mut(key) {
                            slot.clear();
                            slot.push_str(s);
                        } else {
                            m.insert(key.to_string(), s.to_string());
                        }
                        var.unset = false;
                        return Ok(());
                    }
                }
            }
        }
        self.set_elem(name, key, 0, v.to_string())
    }
    fn read_only(&self) -> bool {
        self.arith_ro > 0
    }
}

/// ((self_user, self_sys), (child_user, child_sys)) CPU seconds for the `times` builtin.
pub(crate) fn cpu_times_pair() -> ((f64, f64), (f64, f64)) {
    #[cfg(unix)]
    {
        let read = |who| {
            let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
            if unsafe { libc::getrusage(who, &mut ru) } == 0 {
                (
                    ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6,
                    ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6,
                )
            } else {
                (0.0, 0.0)
            }
        };
        (read(libc::RUSAGE_SELF), read(libc::RUSAGE_CHILDREN))
    }
    #[cfg(not(unix))]
    {
        (cpu_times(), (0.0, 0.0))
    }
}

fn parent_pid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::getppid() as u32 }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct ProcessBasicInformation {
            reserved1: usize,
            peb_base: usize,
            reserved2: [usize; 2],
            unique_pid: usize,
            inherited_from_pid: usize,
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn NtQueryInformationProcess(
                process_handle: *mut core::ffi::c_void,
                process_information_class: u32,
                process_information: *mut ProcessBasicInformation,
                process_information_length: u32,
                return_length: *mut u32,
            ) -> i32;
        }
        let mut pbi = ProcessBasicInformation {
            reserved1: 0,
            peb_base: 0,
            reserved2: [0; 2],
            unique_pid: 0,
            inherited_from_pid: 0,
        };
        let mut ret_len = 0u32;
        let status = unsafe {
            NtQueryInformationProcess(
                windows_sys::Win32::System::Threading::GetCurrentProcess() as *mut core::ffi::c_void,
                0,
                &mut pbi,
                std::mem::size_of::<ProcessBasicInformation>() as u32,
                &mut ret_len,
            )
        };
        if status == 0 { pbi.inherited_from_pid as u32 } else { 0 }
    }
    #[cfg(not(any(unix, windows)))]
    {
        0
    }
}

fn current_uids() -> (u32, u32) {
    #[cfg(unix)]
    {
        unsafe { (libc::getuid(), libc::geteuid()) }
    }
    #[cfg(not(unix))]
    {
        (1000, 1000)
    }
}

/// (user, system) CPU seconds of this process and its waited-for children (Unix); this process
/// only on Windows (child processes run in their own accounting).
fn cpu_times() -> (f64, f64) {
    #[cfg(unix)]
    {
        let mut u = 0.0;
        let mut k = 0.0;
        for who in [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN] {
            let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
            if unsafe { libc::getrusage(who, &mut ru) } == 0 {
                u += ru.ru_utime.tv_sec as f64 + ru.ru_utime.tv_usec as f64 / 1e6;
                k += ru.ru_stime.tv_sec as f64 + ru.ru_stime.tv_usec as f64 / 1e6;
            }
        }
        (u, k)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut a, mut b, mut k, mut u) = (z, z, z, z);
        let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
        if ok == 0 {
            return (0.0, 0.0);
        }
        let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
        (f(u), f(k))
    }
    #[cfg(not(any(unix, windows)))]
    {
        (0.0, 0.0)
    }
}

/// bash's TIMEFORMAT: %[p][l]R / U / S, %P, %%. Digits p = 0..3 (default 3); l = MMmSS.FFs.
pub fn format_times(fmt: &str, real: f64, user: f64, sys: f64) -> String {
    let cs: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] != '%' {
            out.push(cs[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= cs.len() {
            out.push('%');
            break;
        }
        if cs[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        if cs[i] == 'P' {
            use std::fmt::Write as _;
            let p = if real > 0.0 { (user + sys) / real * 100.0 } else { 0.0 };
            let _ = write!(out, "{:.2}", p);
            i += 1;
            continue;
        }
        let mut prec = 3usize;
        if cs[i].is_ascii_digit() {
            prec = (cs[i] as usize - '0' as usize).min(3);
            i += 1;
        }
        let mut long = false;
        if i < cs.len() && cs[i] == 'l' {
            long = true;
            i += 1;
        }
        let v = match cs.get(i) {
            Some('R') => real,
            Some('U') => user,
            Some('S') => sys,
            _ => {
                out.push('%');
                continue;
            }
        };
        i += 1;
        // truncate (bash does not round)
        let scale = 10f64.powi(prec as i32);
        let v = (v * scale).floor() / scale;
        use std::fmt::Write as _;
        if long {
            let m = (v / 60.0).floor();
            let sec = v - m * 60.0;
            let _ = write!(out, "{}m{:.*}s", m as u64, prec, sec);
        } else {
            let _ = write!(out, "{:.*}", prec, v);
        }
    }
    out
}

/// `/dev/zero`, `/dev/urandom`, `/dev/random` for reading on systems without them (Windows;
/// FLASH_SH_FAKE_DEV=1 turns this on elsewhere, for tests).
pub fn dev_special_enabled() -> bool {
    path::IS_WIN || std::env::var_os("FLASH_SH_FAKE_DEV").is_some()
}

/// Some(true) = random bytes, Some(false) = zeros.
pub fn dev_kind(s: &str) -> Option<bool> {
    match s {
        "/dev/zero" => Some(false),
        "/dev/urandom" | "/dev/random" => Some(true),
        _ => None,
    }
}

/// A pipe whose other end a thread keeps filling (zeros or OS random bytes) until the reader closes it.
pub fn dev_pipe(random: bool) -> Option<Fd> {
    let (r, mut w) = make_pipe().ok()?;
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if random && !fill_random(&mut buf) {
                return;
            }
            if w.write_all(&buf).is_err() {
                return;
            }
        }
    });
    Some(Arc::new(r))
}

/// Fill buf from the operating system's CSPRNG.
pub(crate) fn fill_random(buf: &mut [u8]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) == 0 }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).is_ok()
    }
}

/// Generate `len` cryptographically random ASCII alphanumeric characters (falling back to
/// timestamp/PID mixing only if the OS CSPRNG is unavailable).
pub(crate) fn random_alnum(len: usize) -> String {
    const ALPH: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut raw = vec![0u8; len.max(1)];
    let ok = fill_random(&mut raw);
    let mut out = String::with_capacity(len);
    if ok {
        for &b in &raw[..len] {
            out.push(ALPH[(b as usize) % ALPH.len()] as char);
        }
        return out;
    }
    let mut state: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
        ^ ((std::process::id() as u64) << 32)
        ^ (&len as *const usize as u64);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(ALPH[(state as usize) % ALPH.len()] as char);
    }
    out
}

/// Atomically create a new private file (`O_CREAT | O_EXCL`, mode `0600` on Unix).
pub(crate) fn open_private_temp_file(path: &std::path::Path) -> std::io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}


/// Read exactly one line (up to and including `\n`) from `io`'s stdin one byte at a time so
/// subsequent `read` builtins in a `-s` script observe the immediately following stdin line.
pub(crate) fn read_one_stdin_line(io: &Io) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    let mut stdin_lock;
    let mut file_ref;
    let reader: &mut dyn Read = match &io.fds[0] {
        Some(f) => {
            file_ref = f.as_ref();
            &mut file_ref
        }
        None => {
            stdin_lock = std::io::stdin().lock();
            &mut stdin_lock
        }
    };
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return if buf.is_empty() { None } else { Some(buf) },
            Ok(_) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' {
                    return Some(buf);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted && !proc::interactive_interrupt() => continue,
            Err(_) => return if buf.is_empty() { None } else { Some(buf) },
        }
    }
}

#[cfg(test)]
mod raw_byte_codec_tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn roundtrip_pua_boundary_and_raw_bytes() {
        let cases: &[&[u8]] = &[
            b"",
            b"hello world",
            b"\xe5\x90\x88",                                     // valid UTF-8 "合"
            b"\xba\xcf\xb2\xa2",                                 // GBK "合并"
            b"\xf4\x80\x80\x80",                                 // U+100000 (0xF4 lead, outside tunnel)
            b"\xf4\x8f\xbd\xbe",                                 // U+10FF7E (one below RAW_BYTE_ESC)
            b"\xf4\x8f\xbd\xbf",                                 // U+10FF7F (RAW_BYTE_ESC)
            b"\xf4\x8f\xbe\x80",                                 // U+10FF80 (collides in old codec)
            b"\xf4\x8f\xbf\xbf",                                 // U+10FFFF (max Unicode scalar)
            b"\x80",                                             // lone raw 0x80
            b"\xff",                                             // lone raw 0xFF
            b"\xf4",                                             // lone raw 0xF4
            b"\xf4\x8f\xbe\x80\x80",                             // U+10FF80 + raw 0x80
            b"\x80\xf4\x8f\xbe\x80",                             // raw 0x80 + U+10FF80
            b"\xf4\x8f\xbd\xbf\x80",                             // U+10FF7F + raw 0x80
            b"\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80",                 // U+10FF7F + U+10FF80
            b"\xf4\x8f\xbf\xbf\xff\xf4\x8f\xbd\xbf\x80",         // U+10FFFF + 0xFF + U+10FF7F + 0x80
            b"\xf4\x8f\xbe",                                     // truncated 3-byte prefix of U+10FF80
        ];
        for &raw in cases {
            let enc = encode_raw_bytes(raw);
            let dec = decode_raw_bytes(&enc);
            assert_eq!(dec.as_ref(), raw, "roundtrip failed for {:02x?}", raw);
            // Idempotence across repeated encode/decode cycles
            let enc2 = encode_raw_bytes(&dec);
            assert_eq!(enc2, enc, "re-encode mismatch for {:02x?}", raw);
            assert_eq!(decode_raw_bytes(&enc2).as_ref(), raw);
            // encode_raw_vec and encode_raw_cow match encode_raw_bytes
            assert_eq!(encode_raw_vec(raw.to_vec()), enc);
            assert_eq!(encode_raw_cow(raw).as_ref(), enc.as_str());
        }
        // Exhaustive single raw bytes 0x80..=0xFF
        for b in 0x80u8..=0xFF {
            let enc = encode_raw_bytes(&[b]);
            assert!(has_raw_bytes(&enc));
            assert!(has_raw_tunnel(&enc));
            assert_eq!(decode_raw_bytes(&enc).as_ref(), &[b]);
        }
    }

    #[test]
    fn concatenation_composability() {
        let pieces: &[&[u8]] = &[
            b"",
            b"a",
            b"\x80",
            b"\xff",
            b"\xf4",
            b"\xf4\x8f\xbe",
            b"\xf4\x8f\xbd\xbf", // U+10FF7F
            b"\xf4\x8f\xbe\x80", // U+10FF80
            b"\xf4\x8f\xbf\xbf", // U+10FFFF
            b"\xba\xcf",
            b"\xe5\x90\x88",
        ];
        for &a in pieces {
            let ea = encode_raw_bytes(a);
            for &b in pieces {
                let eb = encode_raw_bytes(b);
                let mut combined_enc = String::with_capacity(ea.len() + eb.len());
                combined_enc.push_str(&ea);
                combined_enc.push_str(&eb);
                let mut expected = Vec::with_capacity(a.len() + b.len());
                expected.extend_from_slice(a);
                expected.extend_from_slice(b);
                assert_eq!(
                    decode_raw_bytes(&combined_enc).as_ref(),
                    expected.as_slice(),
                    "concat mismatch for {:02x?} + {:02x?}",
                    a,
                    b
                );
            }
        }
    }

    #[test]
    fn has_raw_bytes_vs_has_raw_tunnel_and_fast_paths() {
        // Plain UTF-8 / non-tunnel 0xF4 -> both false, zero-copy Cow::Borrowed
        for s in ["", "ascii", "合", "\u{100000}", "\u{10FF7E}"] {
            assert!(!has_raw_bytes(s));
            assert!(!has_raw_tunnel(s));
            assert!(matches!(decode_raw_bytes(s), Cow::Borrowed(_)));
            assert!(matches!(encode_raw_cow(s.as_bytes()), Cow::Borrowed(_)));
        }
        // Escaped literal U+10FF7F / U+10FF80 / U+10FFFF -> tunnel=true, raw_bytes=false
        for raw in [
            &b"\xf4\x8f\xbd\xbf"[..],
            &b"\xf4\x8f\xbe\x80"[..],
            &b"\xf4\x8f\xbf\xbf"[..],
            &b"\xf4\x8f\xbd\xbf\xf4\x8f\xbe\x80"[..],
        ] {
            let enc = encode_raw_bytes(raw);
            assert!(has_raw_tunnel(&enc), "expected tunnel for {:02x?}", raw);
            assert!(!has_raw_bytes(&enc), "expected no raw bytes for valid UTF-8 {:02x?}", raw);
        }
        // Mixtures containing at least one real invalid byte -> both true
        for raw in [
            &b"\x80"[..],
            &b"\xff"[..],
            &b"\xba\xcf\xb2\xa2"[..],
            &b"\xf4\x8f\xbe\x80\x80"[..],
            &b"\x80\xf4\x8f\xbe\x80"[..],
            &b"\xf4\x8f\xbd\xbf\x80"[..],
        ] {
            let enc = encode_raw_bytes(raw);
            assert!(has_raw_tunnel(&enc), "expected tunnel for {:02x?}", raw);
            assert!(has_raw_bytes(&enc), "expected raw bytes for {:02x?}", raw);
        }
        // Dangling/unpaired RAW_BYTE_ESC must never swallow a following normal char
        assert_eq!(decode_raw_bytes("\u{10FF7F}").as_ref(), "\u{10FF7F}".as_bytes());
        assert_eq!(decode_raw_bytes("\u{10FF7F}a").as_ref(), "\u{10FF7F}a".as_bytes());
        assert!(!has_raw_bytes("\u{10FF7F}"));
        assert!(!has_raw_bytes("\u{10FF7F}a"));
        assert!(has_raw_bytes("\u{10FF7F}a\u{10FF80}"));
        assert_eq!(
            decode_raw_bytes("\u{10FF7F}a\u{10FF80}").as_ref(),
            &[0xf4, 0x8f, 0xbd, 0xbf, b'a', 0x80]
        );
    }

    #[test]
    fn logical_char_count_and_slice() {
        let u80 = encode_raw_bytes(b"\xf4\x8f\xbe\x80");
        assert_eq!(logical_char_count(&u80), 1);
        assert_eq!(logical_char_slice(&u80, 0, 1), u80);
        assert_eq!(logical_char_slice(&u80, 1, 1), "");

        let mix = encode_raw_bytes(b"\xf4\x8f\xbe\x80\x80a");
        assert_eq!(logical_char_count(&mix), 3);
        assert_eq!(decode_raw_bytes(&logical_char_slice(&mix, 0, 1)).as_ref(), b"\xf4\x8f\xbe\x80");
        assert_eq!(decode_raw_bytes(&logical_char_slice(&mix, 1, 1)).as_ref(), b"\x80");
        assert_eq!(decode_raw_bytes(&logical_char_slice(&mix, 2, 1)).as_ref(), b"a");
        assert_eq!(decode_raw_bytes(&logical_char_slice(&mix, 0, 2)).as_ref(), b"\xf4\x8f\xbe\x80\x80");
    }
}

mod state;
mod redirect;
mod source;
mod pipeline;
mod loops;
mod commands;
mod process;
pub(crate) use process::*;
mod cache;
use cache::*;
