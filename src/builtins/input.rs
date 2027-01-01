use super::*;

// ----------------------------------------------------------------- read

/// Where `read` gets its bytes.
///
/// * Regular files (confirmed seekable: `S_ISREG` on Unix, `GetFileType == FILE_TYPE_DISK` on
///   Windows - std's `metadata().is_file()` is also true for anonymous pipes on Windows): a block
///   at a time, and before `read` returns the shared file offset is moved to just after the bytes
///   used - exactly what bash does. The unused rest of the block is kept as a *window* for the next
///   `read` on the same open file, so a `while read` loop costs one seek per line instead of a read
///   plus a seek. The window is only used while nothing else can have touched the file: same
///   thread, and no command other than a handful of builtins that never read or write files has
///   run since (`READ_GEN`), and no file was opened for writing (`WRITE_GEN`).
/// * Pipes and FIFOs: `read` must never take more than the line - the rest belongs to whoever
///   reads next (`read; cat`, a child process, another pipeline stage). Bash reads one byte per
///   system call for that. We *peek* instead (`PeekNamedPipe` on Windows, `tee(2)` into a private
///   pipe on Linux): that copies what is waiting without taking it, we look for the delimiter in
///   the copy, and then read exactly up to it. Whatever was peeked but not used is still in the
///   pipe, so there is nothing to hand back to anybody. The copy is kept as a prediction for the
///   next `read` (same rules as the file window). It is never trusted: every byte is taken with a
///   real read and compared with the prediction; if they differ (someone else read the pipe in
///   between) the line is parsed again from the bytes really taken.
/// * Everything else (console, devices, sockets, `FLASH_SH_READ_BYTES=1`): one byte per call.
///
/// Deferred hand-back (pipes and files this shell created itself and never gave to anything that
/// runs alongside it - see `OWNED`): `read` does not take each line from the OS at all. A pipe's
/// lines stay in the pipe and are taken in one go when the peeked copy is used up; a file's offset
/// stays at the end of the block. The difference (`Window::os_at` vs `Window::start`) is settled -
/// the pipe bytes really taken, the file offset moved back - before anything else can read the
/// file: another command, a child process, a thread, another fd's `read`, or the window
/// being dropped. A file shared with anything that may run at the same time (an inherited fd, one
/// handed to a child process, a background job, or to two pipeline stages) never defers.
///
/// If a file seek ever fails, the unused bytes are parked in a per-file pushback buffer (consumed
/// by the next `read` on the same open file) and the file drops to byte-at-a-time reads.
#[derive(Clone, Copy, PartialEq, Debug)]
enum SrcKind {
    File,
    Pipe,
    Byte,
}

/// Bumped whenever something other than `read` may read (or move the offset of) any open file:
/// a child process, a builtin outside a short list. A window from before
/// the bump is not used.
static READ_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Bumped when a file is opened for writing (a file window could go stale).
static WRITE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Monotonic guard: stays false until `store_window` installs a `READ_WIN` on any thread,
/// letting `settle_read_window` and `before_fd_write` skip TLS/RefCell when `read` is unused.
static READ_WIN_EVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn note_other_reader() {
    settle_read_window();
    READ_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Settle and drop this thread's `read` window (pay a deferred hand-back; see `Window`).
#[inline]
pub fn settle_read_window() {
    if READ_WIN_EVER.load(std::sync::atomic::Ordering::Relaxed) {
        settle_read_window_slow();
    }
}

#[cold]
#[inline(never)]
fn settle_read_window_slow() {
    let w = READ_WIN.try_with(|w| w.borrow_mut().take()).ok().flatten();
    drop(w);
}

/// Pipes and files this shell created (pipeline pipes, here-documents, `< file`), with a flag set
/// once one may be read by something running at the same time as its owner. Only unshared ones
/// defer the hand-back.
static OWNED: std::sync::Mutex<Vec<(std::sync::Weak<std::fs::File>, bool)>> = std::sync::Mutex::new(Vec::new());

pub fn register_owned(f: &crate::shell::Fd) {
    if let Ok(mut o) = OWNED.lock() {
        o.retain(|(w, _)| w.strong_count() > 0);
        o.push((std::sync::Arc::downgrade(f), false));
    }
}

pub fn mark_shared(f: &crate::shell::Fd) {
    if let Ok(mut o) = OWNED.lock() {
        for e in o.iter_mut() {
            if same(&e.0, f) {
                e.1 = true;
            }
        }
    }
    READ_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Everything in `io` is handed to something that may run alongside this shell (a child
/// process, a background job): settle this thread's window first, then never defer on them.
pub fn hand_off(io: &Io) {
    settle_read_window();
    for f in io.fds.iter().flatten() {
        mark_shared(f);
    }
}

/// A pipeline is starting: its stages run at the same time, so a file two of them can reach is
/// shared. Stage 0 gets the parent's fd 0 and every stage gets the parent's fds 1-9.
pub fn hand_off_pipeline(io: &Io) {
    settle_read_window();
    READ_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    for (i, f) in io.fds.iter().enumerate() {
        let Some(f) = f else { continue };
        if i > 0 || io.fds[1..].iter().flatten().any(|g| std::sync::Arc::ptr_eq(f, g)) {
            mark_shared(f);
        }
    }
}

fn exclusive(f: &crate::shell::Fd) -> bool {
    OWNED.lock().map(|o| o.iter().any(|(w, sh)| !*sh && same(w, f))).unwrap_or(false)
}

pub fn note_write_open() {
    WRITE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Settle and discard any cached `read` window for `f` before writing directly to `f`
/// (e.g. `printf Z >&3` on a `3<>data` descriptor or its dup).
#[inline]
pub fn before_fd_write(f: &crate::shell::Fd) {
    if READ_WIN_EVER.load(std::sync::atomic::Ordering::Relaxed) {
        before_fd_write_slow(f);
    }
}

#[cold]
#[inline(never)]
fn before_fd_write_slow(f: &crate::shell::Fd) {
    READ_WIN.with(|w| {
        let hit = w.borrow().as_ref().is_some_and(|win| same(&win.key, f));
        if hit {
            drop(w.borrow_mut().take());
        }
    });
}

/// Builtins that never read input and never start anything that could: they leave `read`'s
/// window alone (everything else invalidates it, see `note_other_reader`).
pub fn keeps_read_window(name: &str) -> bool {
    matches!(
        name,
        "read" | ":" | "true" | "false" | "echo" | "printf" | "test" | "[" | "let" | "local" | "declare" | "typeset"
            | "export" | "readonly" | "unset" | "shift" | "set" | "return" | "break" | "continue" | "cd" | "pwd"
            | "getopts" | "shopt"
    )
}

fn gens() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (READ_GEN.load(Relaxed), WRITE_GEN.load(Relaxed))
}

const WIN_MIN: usize = 512;
const WIN_MAX: usize = 64 * 1024;

/// Bytes after the last line, kept for the next `read` on the same open file (see above).
struct Window {
    key: std::sync::Weak<std::fs::File>,
    gens: (u64, u64),
    kind: SrcKind,
    /// file: the OS offset is at bytes[start]; pipe: bytes[start..] are still in the pipe, in
    /// this order. bytes[..start] is spent: the block is handed on whole instead of copying the
    /// rest into a new buffer after every line (that copy was O(block) per `read`)
    bytes: Vec<u8>,
    start: usize,
    /// file: the OS offset is at bytes[os_at]; pipe: bytes[os_at..] are still in the pipe.
    /// Equal to `start` unless the hand-back is deferred (`excl`); see `settle`
    os_at: usize,
    excl: bool,
    has_nul: bool,
    next_w: usize,
}

impl Window {
    /// Make the OS agree with what `read` used: take the used pipe bytes, move the file offset
    /// back. Never blocks: only bytes seen waiting in the pipe are taken.
    fn settle(&mut self) {
        if self.os_at == self.start {
            return;
        }
        let (os_at, start) = (self.os_at, self.start.min(self.bytes.len()));
        self.os_at = self.start;
        let Some(f) = self.key.upgrade() else { return };
        match self.kind {
            SrcKind::File => {
                let back = os_at as i64 - start as i64;
                let mut fr: &std::fs::File = &f;
                if std::io::Seek::seek(&mut fr, std::io::SeekFrom::Current(-back)).is_err() {
                    if back > 0 {
                        put_pushback(&f, self.bytes[start..os_at].to_vec());
                    }
                    set_kind(&f, SrcKind::Byte);
                }
            }
            SrcKind::Pipe if start > os_at => {
                let want = start - os_at;
                let n = pipe_avail(&f).map_or(want, |a| a.min(want));
                let mut got = vec![];
                read_full(&f, &mut got, n);
                if got.len() < want || got[..] != self.bytes[os_at..os_at + got.len()] {
                    // cannot happen while the file is exclusive; stop deferring on it
                    mark_shared(&f);
                }
            }
            _ => {}
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.settle();
    }
}

/// How many bytes are waiting in pipe `f` (None: unknown).
fn pipe_avail(f: &std::fs::File) -> Option<usize> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let h = f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        let mut avail: u32 = 0;
        let ok = unsafe { PeekNamedPipe(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) };
        if ok == 0 {
            return Some(0);
        }
        Some(avail as usize)
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let mut n: libc::c_int = 0;
        if unsafe { libc::ioctl(f.as_raw_fd(), libc::FIONREAD, &mut n) } != 0 {
            return None;
        }
        Some(n.max(0) as usize)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = f;
        None
    }
}

thread_local! {
    /// last "what kind of fd is this?" answer for `read`, keyed like the output buffer
    static READ_KIND: std::cell::RefCell<Option<(std::sync::Weak<std::fs::File>, SrcKind)>> = const { std::cell::RefCell::new(None) };
    /// bytes taken from the OS but not used (a failed seek-back, or a pipe re-parse after
    /// another reader got in between); handed to the next `read` on that file
    static READ_PUSHBACK: std::cell::RefCell<Vec<(std::sync::Weak<std::fs::File>, Vec<u8>)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// fast check to avoid RefCell borrowing `READ_PUSHBACK` on every line when empty
    static READ_PUSHBACK_NONEMPTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READ_WIN: std::cell::RefCell<Option<Window>> = const { std::cell::RefCell::new(None) };
}

/// True only for an on-disk regular file we can seek in.
pub(crate) fn is_seekable_file(f: &std::fs::File) -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(f.as_raw_fd(), &mut st) } != 0 {
            return false;
        }
        st.st_mode & libc::S_IFMT == libc::S_IFREG
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};
        let h = f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        if unsafe { GetFileType(h) } != FILE_TYPE_DISK {
            return false;
        }
        // a directory handle is also FILE_TYPE_DISK; and make sure the handle really seeks
        f.metadata().map(|m| !m.is_dir()).unwrap_or(false) && std::io::Seek::stream_position(&mut &*f).is_ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = f;
        false
    }
}

fn is_pipe(f: &std::fs::File) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(f.as_raw_fd(), &mut st) } != 0 {
            return false;
        }
        st.st_mode & libc::S_IFMT == libc::S_IFIFO
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
        unsafe { GetFileType(f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE) == FILE_TYPE_PIPE }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = f;
        false
    }
}

fn classify(f: &std::fs::File) -> SrcKind {
    if std::env::var_os("FLASH_SH_READ_BYTES").is_some() {
        SrcKind::Byte
    } else if is_seekable_file(f) {
        SrcKind::File
    } else if is_pipe(f) {
        SrcKind::Pipe
    } else {
        SrcKind::Byte
    }
}

fn same(w: &std::sync::Weak<std::fs::File>, f: &crate::shell::Fd) -> bool {
    // pointer compare only (no weak-count traffic): the Weak keeps the allocation, so the address
    // cannot have been reused by another file
    std::ptr::eq(w.as_ptr(), std::sync::Arc::as_ptr(f))
}

fn set_kind(f: &crate::shell::Fd, v: SrcKind) {
    READ_KIND.with(|k| *k.borrow_mut() = Some((std::sync::Arc::downgrade(f), v)));
}

fn kind_cached(f: &crate::shell::Fd) -> SrcKind {
    let hit = READ_KIND.with(|k| match k.borrow().as_ref() {
        Some((w, v)) if same(w, f) => Some(*v),
        _ => None,
    });
    if let Some(v) = hit {
        return v;
    }
    let v = classify(f);
    set_kind(f, v);
    v
}

fn take_pushback(f: &crate::shell::Fd) -> Vec<u8> {
    if !READ_PUSHBACK_NONEMPTY.with(|c| c.get()) {
        return vec![];
    }
    READ_PUSHBACK.with(|p| {
        let mut p = p.borrow_mut();
        if p.is_empty() {
            READ_PUSHBACK_NONEMPTY.with(|c| c.set(false));
            return vec![]; // the normal case: nothing parked
        }
        p.retain(|(w, _)| w.strong_count() > 0);
        let res = match p.iter().position(|(w, _)| same(w, f)) {
            Some(i) => p.swap_remove(i).1,
            None => vec![],
        };
        if p.is_empty() {
            READ_PUSHBACK_NONEMPTY.with(|c| c.set(false));
        }
        res
    })
}

fn put_pushback(f: &crate::shell::Fd, bytes: Vec<u8>) {
    if bytes.is_empty() {
        return;
    }
    READ_PUSHBACK_NONEMPTY.with(|c| c.set(true));
    READ_PUSHBACK.with(|p| {
        let mut p = p.borrow_mut();
        // keep the order: older parked bytes first
        if let Some(e) = p.iter_mut().find(|(w, _)| same(w, f)) {
            let mut b = bytes;
            b.splice(0..0, std::mem::take(&mut e.1));
            e.1 = b;
        } else {
            p.push((std::sync::Arc::downgrade(f), bytes));
        }
    });
}

fn has_pushback(f: &crate::shell::Fd) -> bool {
    if !READ_PUSHBACK_NONEMPTY.with(|c| c.get()) {
        return false;
    }
    READ_PUSHBACK.with(|p| p.borrow().iter().any(|(w, b)| same(w, f) && !b.is_empty()))
}

/// Fast in-place pop of a single `\n`-terminated line from the thread's active `READ_WIN`
/// without `Arc::downgrade`/`Weak::drop`, `ByteSrc` construction, or `READ_LINE_BUF` TLS traffic.
#[inline]
fn try_read_line_from_win(f: &crate::shell::Fd, dst: &mut [u8], strip_cr: bool) -> Option<usize> {
    if READ_PUSHBACK_NONEMPTY.with(|c| c.get()) {
        return None;
    }
    READ_WIN.with(|w| {
        let mut guard = w.borrow_mut();
        let win = guard.as_mut()?;
        if !win.excl || win.has_nul || !same(&win.key, f) {
            return None;
        }
        let g = gens();
        let gens_ok = if win.kind == SrcKind::File { win.gens == g } else { win.gens.0 == g.0 };
        if !gens_ok {
            return None;
        }
        let start = win.start;
        if start >= win.bytes.len() {
            return None;
        }
        let avail = &win.bytes[start..];
        let rel = memchr::memchr(b'\n', avail)?;
        let next_start = start + rel + 1;
        if win.kind == SrcKind::File {
            if win.os_at < next_start {
                return None;
            }
        } else if win.os_at > start {
            return None;
        }
        let mut end = rel;
        if strip_cr && end > 0 && avail[end - 1] == b'\r' {
            end -= 1;
        }
        if end > dst.len() {
            return None;
        }
        dst[..end].copy_from_slice(&avail[..end]);
        win.start = next_start;
        Some(end)
    })
}

/// Drain all complete `\n`-terminated lines currently sitting in `READ_WIN` for `fd` in a single
/// borrow. Stops before advancing `win.start` if `on_line` returns `false`, so the caller can
/// cleanly fall back to full `read` for that exact line.
pub(crate) fn drain_read_win_chunk<F: FnMut(&[u8]) -> bool>(io: &Io, fd: usize, strip_cr: bool, mut on_line: F) -> bool {
    let Some(f) = io.get_fd(fd) else {
        return false;
    };
    if READ_PUSHBACK_NONEMPTY.with(|c| c.get()) {
        return false;
    }
    READ_WIN.with(|w| {
        let mut guard = w.borrow_mut();
        let Some(win) = guard.as_mut() else {
            return false;
        };
        if !win.excl || win.has_nul || !same(&win.key, f) {
            return false;
        }
        let g = gens();
        let is_file = win.kind == SrcKind::File;
        let gens_ok = if is_file { win.gens == g } else { win.gens.0 == g.0 };
        if !gens_ok {
            return false;
        }
        let os_at = win.os_at;
        let mut any = false;
        while win.start < win.bytes.len() {
            let avail = &win.bytes[win.start..];
            let Some(rel) = memchr::memchr(b'\n', avail) else {
                break;
            };
            let next_start = win.start + rel + 1;
            if is_file {
                if os_at < next_start {
                    break;
                }
            } else if os_at > win.start {
                break;
            }
            let mut end = rel;
            if strip_cr && end > 0 && avail[end - 1] == b'\r' {
                end -= 1;
            }
            if !on_line(&avail[..end]) {
                break;
            }
            win.start = next_start;
            any = true;
        }
        any
    })
}

/// The window for `f`, if it is still valid (see `Window`): (bytes, start, os_at, next_w, excl, has_nul).
/// Any other window is settled and dropped.
fn take_window(f: &crate::shell::Fd, kind: SrcKind) -> Option<(Vec<u8>, usize, usize, usize, bool, bool)> {
    let old = READ_WIN.with(|w| w.borrow_mut().take())?;
    let mut win = old;
    if same(&win.key, f) && win.kind == kind {
        let g = gens();
        let ok = if kind == SrcKind::File { win.gens == g } else { win.gens.0 == g.0 };
        if ok {
            let s = win.start.min(win.bytes.len());
            let os = if kind == SrcKind::File { win.os_at } else { win.os_at.min(s) };
            // handed on whole: nothing left for Drop to settle
            win.os_at = win.start;
            return Some((std::mem::take(&mut win.bytes), s, os, win.next_w, win.excl, win.has_nul));
        }
    }
    drop(win); // settles a deferred hand-back
    None
}

#[allow(clippy::too_many_arguments)]
fn store_window(f: &crate::shell::Fd, kind: SrcKind, bytes: Vec<u8>, start: usize, os_at: usize, excl: bool, has_nul: bool, next_w: usize, gens_at_start: (u64, u64)) {
    let win = Window { key: std::sync::Arc::downgrade(f), gens: gens_at_start, kind, bytes, start, os_at, excl, has_nul, next_w };
    // something else ran while we were reading (another thread): do not keep a prediction
    // (dropping it settles a deferred hand-back)
    if gens() != gens_at_start {
        drop(win);
        return;
    }
    if !READ_WIN_EVER.load(std::sync::atomic::Ordering::Relaxed) {
        READ_WIN_EVER.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let old = READ_WIN.with(|w| w.borrow_mut().replace(win));
    drop(old);
}

enum Peek {
    Data,
    Empty,
    Eof,
    Unsupported,
}

#[cfg(target_os = "linux")]
struct PrivPipe(libc::c_int, libc::c_int);

#[cfg(target_os = "linux")]
impl Drop for PrivPipe {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
            libc::close(self.1);
        }
    }
}

#[cfg(target_os = "linux")]
thread_local! {
    static PRIV_PIPE: std::cell::RefCell<Option<PrivPipe>> = const { std::cell::RefCell::new(None) };
}

/// Copy up to `w` waiting bytes of pipe `f` into `out` without taking them out of the pipe.
fn peek_pipe(f: &std::fs::File, out: &mut Vec<u8>, w: usize) -> Peek {
    out.clear();
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_BROKEN_PIPE};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let h = f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        out.resize(w, 0);
        let mut got: u32 = 0;
        let ok = unsafe { PeekNamedPipe(h, out.as_mut_ptr() as *mut core::ffi::c_void, w as u32, &mut got, std::ptr::null_mut(), std::ptr::null_mut()) };
        if ok == 0 {
            out.clear();
            return if unsafe { GetLastError() } == ERROR_BROKEN_PIPE { Peek::Eof } else { Peek::Unsupported };
        }
        out.truncate(got as usize);
        if got == 0 {
            Peek::Empty
        } else {
            Peek::Data
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        PRIV_PIPE.with(|pp| {
            let mut pp = pp.borrow_mut();
            if pp.is_none() {
                let mut fds = [0 as libc::c_int; 2];
                if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
                    return Peek::Unsupported;
                }
                *pp = Some(PrivPipe(fds[0], fds[1]));
            }
            let p = pp.as_ref().unwrap();
            let n = loop {
                let n = unsafe { libc::tee(f.as_raw_fd(), p.1, w, libc::SPLICE_F_NONBLOCK) };
                if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break n;
            };
            if n < 0 {
                return match std::io::Error::last_os_error().raw_os_error() {
                    Some(libc::EAGAIN) => Peek::Empty,
                    _ => Peek::Unsupported,
                };
            }
            if n == 0 {
                return Peek::Eof;
            }
            // drain the private pipe completely (it must be empty for the next tee)
            let n = n as usize;
            out.resize(n, 0);
            let mut have = 0;
            while have < n {
                let r = unsafe { libc::read(p.0, out[have..].as_mut_ptr() as *mut libc::c_void, n - have) };
                if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if r <= 0 {
                    break;
                }
                have += r as usize;
            }
            if have < n {
                // cannot happen; start over cleanly with a new private pipe and read byte-wise
                *pp = None;
                out.clear();
                return Peek::Unsupported;
            }
            Peek::Data
        })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (f, w);
        Peek::Unsupported
    }
}

/// Read until `out` has `n` bytes or EOF / error.
fn read_full(mut f: &std::fs::File, out: &mut Vec<u8>, n: usize) {
    out.clear();
    out.resize(n, 0);
    let mut have = 0;
    while have < n {
        match f.read(&mut out[have..]) {
            Ok(0) => break,
            Ok(k) => have += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out.truncate(have);
}

struct ByteSrc<'a> {
    fd: Option<&'a crate::shell::Fd>,
    kind: SrcKind,
    buf: Vec<u8>,
    pos: usize,
    /// pipe: `buf[..base]` has been taken from the OS (pushback, a blocking 1-byte read, or
    /// checked); `buf[base..]` is a peeked copy that is still in the pipe.
    /// file: the OS offset corresponds to `buf[base]` (it can be `buf.len()` after a read).
    base: usize,
    /// pipe: every byte taken from the OS by this `read` (to parse again after a mismatch)
    taken: Vec<u8>,
    /// pipe: a prediction did not match what was really read; see `read_builtin`
    desync: bool,
    next_w: usize,
    gens: (u64, u64),
    scratch: Vec<u8>,
    /// the file is exclusive to this shell: defer the hand-back (see `Window`)
    excl: bool,
    /// true if `buf` may contain a NUL byte (checked once per refill, not per line)
    has_nul: bool,
    /// pipe: where this read's bytes start in `buf` (before it: used by earlier reads whose
    /// bytes are taken from the pipe now - deferred hand-back)
    rstart: usize,
}

impl<'a> ByteSrc<'a> {
    pub(super) fn new(io: &'a Io, fd: usize) -> ByteSrc<'a> {
        let a = io.get_fd(fd);
        let kind = a.map_or(SrcKind::Byte, kind_cached);
        let gens = gens();
        // leftovers from an earlier read come first; they are already taken from the OS
        let mut buf = a.map(take_pushback).unwrap_or_default();
        let parked = buf.len();
        let mut next_w = WIN_MIN;
        let mut base = parked;
        // where this read starts in `buf`: a window is handed on whole, its spent head skipped
        let mut start = 0;
        let mut excl = false;
        let mut has_nul = parked > 0 && buf.contains(&0);
        if let Some(f) = a {
            if kind != SrcKind::Byte {
                if parked > 0 {
                    // parked bytes come first; any window is settled and dropped (file: a
                    // window cannot coexist with parked bytes - a failed seek turns the file
                    // into Byte; pipe: the prediction is simply peeked again)
                    settle_read_window();
                } else if let Some((w, ws, os, nw, ex, hn)) = take_window(f, kind) {
                    next_w = nw;
                    buf = w;
                    start = ws;
                    excl = ex;
                    has_nul = hn;
                    // pipe: buf[..os] is taken from the pipe (os < start: the hand-back of
                    // earlier reads is still owed); file: the OS offset is at buf[os]
                    base = os;
                } else {
                    excl = exclusive(f);
                }
            }
        }
        let taken = if kind == SrcKind::Pipe && base > start { buf[start..base].to_vec() } else { vec![] };
        ByteSrc { fd: a, kind, buf, pos: start, base, taken, desync: false, next_w, gens, scratch: vec![], excl, has_nul, rstart: start }
    }

    fn force_bytes(&mut self) {
        if self.kind == SrcKind::Pipe {
            // keep only what is really taken (parked bytes); the peeked copy is dropped
            self.buf.truncate(self.base);
            self.kind = SrcKind::Byte;
        }
    }

    /// Bytes already in hand (so a `-t` wait must not block). A peeked pipe byte counts: it
    /// is in the pipe, so reading it will not block either.
    fn buffered(&self) -> bool {
        self.pos < self.buf.len()
    }

    /// Before waiting for input (`read -t`): with everything in hand used up, take the used pipe
    /// bytes now, so that "is there input?" sees only bytes nobody has used (a deferred hand-back
    /// leaves them in the pipe, and poll / PeekNamedPipe would count them).
    fn settle_before_wait(&mut self) {
        if self.kind == SrcKind::Pipe && !self.desync && self.pos >= self.buf.len() {
            self.take_pipe(self.buf.len());
        }
    }

    /// Pipe: take `buf[base..upto]` from the OS for real and check it against the copy.
    fn take_pipe(&mut self, upto: usize) -> bool {
        let Some(f) = self.fd else { return true };
        if upto <= self.base {
            return true;
        }
        let want = upto - self.base;
        let mut got = std::mem::take(&mut self.scratch);
        read_full(f, &mut got, want);
        let ok = got[..] == self.buf[self.base..upto];
        // bytes before `rstart` belong to earlier reads (deferred hand-back), not to this one
        let skip = self.rstart.saturating_sub(self.base).min(got.len());
        self.taken.extend_from_slice(&got[skip..]);
        if !ok && skip > 0 {
            // an earlier read's bytes did not match: something read this pipe after all
            mark_shared(f);
        }
        self.scratch = got;
        if ok {
            self.base = upto;
        } else {
            self.desync = true;
        }
        ok
    }

    pub(super) fn next(&mut self) -> Option<u8> {
        if self.pos < self.buf.len() {
            self.pos += 1;
            return Some(self.buf[self.pos - 1]);
        }
        if self.desync {
            return None;
        }
        let f: &std::fs::File = self.fd?;
        match self.kind {
            SrcKind::Byte => {
                self.buf.clear();
                self.pos = 0;
                self.base = 0;
                let mut b = [0u8; 1];
                let mut f = f;
                loop {
                    match f.read(&mut b) {
                        Ok(0) => return None,
                        Ok(_) => return Some(b[0]),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted
                            && !crate::proc::interactive_interrupt() => continue,
                        Err(_) => return None,
                    }
                }
            }
            SrcKind::Pipe => {
                // everything peeked so far is part of this read: take it, then look again
                if !self.take_pipe(self.buf.len()) {
                    return None;
                }
                let w = self.next_w;
                let mut buf = std::mem::take(&mut self.buf);
                let r = peek_pipe(f, &mut buf, w);
                self.buf = buf;
                self.pos = 0;
                self.base = 0;
                self.rstart = 0;
                match r {
                    Peek::Data => {
                        self.has_nul = self.buf.contains(&0);
                        self.next_w = (w * 4).min(WIN_MAX);
                        self.pos = 1;
                        Some(self.buf[0])
                    }
                    Peek::Eof => None,
                    Peek::Empty | Peek::Unsupported => {
                        if matches!(r, Peek::Unsupported) {
                            if let Some(fd) = self.fd {
                                set_kind(fd, SrcKind::Byte);
                            }
                            self.kind = SrcKind::Byte;
                        }
                        // nothing waiting: block for one byte like bash, then peek again
                        let mut b = [0u8; 1];
                        let mut f = f;
                        loop {
                            match f.read(&mut b) {
                                Ok(0) => return None,
                                Ok(_) => break,
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => return None,
                            }
                        }
                        if self.kind == SrcKind::Pipe {
                            self.taken.push(b[0]);
                            self.buf.push(b[0]);
                            self.has_nul = b[0] == 0;
                            self.base = 1;
                            self.pos = 1;
                        }
                        Some(b[0])
                    }
                }
            }
            SrcKind::File => {
                let mut f = f;
                // the OS offset must be at the end of what we have before reading on
                let ahead = self.buf.len() as i64 - self.base as i64;
                if ahead != 0 && std::io::Seek::seek(&mut f, std::io::SeekFrom::Current(ahead)).is_err() {
                    return None;
                }
                let w = self.next_w;
                self.next_w = (w * 4).min(WIN_MAX);
                self.buf.clear();
                self.buf.resize(w, 0);
                self.pos = 0;
                self.base = 0;
                self.rstart = 0;
                loop {
                    match f.read(&mut self.buf) {
                        Ok(0) => {
                            self.buf.clear();
                            return None;
                        }
                        Ok(n) => {
                            self.buf.truncate(n);
                            self.has_nul = self.buf.contains(&0);
                            self.base = n;
                            self.pos = 1;
                            return Some(self.buf[0]);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            self.buf.clear();
                            return None;
                        }
                    }
                }
            }
        }
    }

    /// Bulk slice scan for `read -r` without `-n`/`-N`/`-t`: copies whole slices up to `delim`
    /// while preserving all `ByteSrc` window/pipe invariants identically to byte-by-byte `next()`.
    fn read_raw_until(&mut self, delim: u8, out: &mut Vec<u8>, skip_nul: bool) -> (bool, bool) {
        #[cold]
        #[inline(never)]
        fn push_no_nul(out: &mut Vec<u8>, s: &[u8]) {
            for &b in s {
                if b != 0 {
                    out.push(b);
                }
            }
        }
        loop {
            if self.pos < self.buf.len() {
                let avail = &self.buf[self.pos..];
                if let Some(rel) = memchr::memchr(delim, avail) {
                    if skip_nul && self.has_nul {
                        push_no_nul(out, &avail[..rel]);
                    } else {
                        out.extend_from_slice(&avail[..rel]);
                    }
                    self.pos += rel + 1;
                    return (true, false);
                }
                if skip_nul && self.has_nul {
                    push_no_nul(out, avail);
                } else {
                    out.extend_from_slice(avail);
                }
                self.pos = self.buf.len();
            }
            match self.next() {
                Some(b) if b == delim => return (true, false),
                Some(0) if skip_nul => continue,
                Some(b) => out.push(b),
                None => return (false, true),
            }
        }
    }

    /// Bulk slice scan for non-raw `read` without `-n`/`-N`/`-t`: copies slices until `delim` or `\\`.
    fn read_escaped_until(&mut self, delim: u8, out: &mut Vec<u8>, escaped: &mut Vec<usize>) -> (bool, bool) {
        let skip_nul = delim != 0;
        loop {
            if self.pos < self.buf.len() {
                let avail = &self.buf[self.pos..];
                if let Some(rel) = avail.iter().position(|&b| b == delim || b == b'\\' || (skip_nul && b == 0)) {
                    let hit = avail[rel];
                    out.extend_from_slice(&avail[..rel]);
                    self.pos += rel + 1;
                    if hit == delim {
                        return (true, false);
                    }
                    if skip_nul && hit == 0 {
                        continue;
                    }
                    // hit == b'\\'
                    match self.next() {
                        Some(b'\n') => continue,
                        Some(0) if skip_nul => continue,
                        Some(n) => {
                            escaped.push(out.len());
                            out.push(n);
                            continue;
                        }
                        None => return (false, true),
                    }
                }
                out.extend_from_slice(avail);
                self.pos = self.buf.len();
            }
            match self.next() {
                Some(b) if b == b'\\' => match self.next() {
                    Some(b'\n') => continue,
                    Some(0) if skip_nul => continue,
                    Some(n) => {
                        escaped.push(out.len());
                        out.push(n);
                    }
                    None => return (false, true),
                },
                Some(b) if b == delim => return (true, false),
                Some(0) if skip_nul => continue,
                Some(b) => out.push(b),
                None => return (false, true),
            }
        }
    }

    /// Done with this `read`: leave the OS exactly after the last byte used and keep the rest
    /// as a window (or park it). Returns false when a pipe prediction turned out wrong; the
    /// bytes really taken are then parked and the caller parses them again.
    pub(super) fn finish(&mut self) -> bool {
        let Some(fd) = self.fd else { return true };
        let pos = self.pos.min(self.buf.len());
        match self.kind {
            SrcKind::Byte => {
                // parked bytes not used (only possible with pushback) go back
                if pos < self.buf.len() {
                    put_pushback(fd, self.buf.split_off(pos));
                }
            }
            SrcKind::Pipe => {
                if !self.desync && self.excl && pos >= self.base {
                    // exclusive: the used bytes stay in the pipe until the window is settled
                    let os = self.base;
                    store_window(fd, SrcKind::Pipe, std::mem::take(&mut self.buf), pos, os, true, self.has_nul, self.next_w, self.gens);
                    self.pos = 0;
                    return true;
                }
                if !self.desync {
                    self.take_pipe(pos);
                }
                if self.desync {
                    put_pushback(fd, std::mem::take(&mut self.taken));
                    READ_WIN.with(|w| *w.borrow_mut() = None);
                    return false;
                }
                // taken but unused (parked bytes / the blocking byte) go back first; the peeked
                // rest is still in the pipe and becomes the next prediction
                if pos < self.base {
                    put_pushback(fd, self.buf[pos..self.base].to_vec());
                }
                let at = self.base.max(pos);
                store_window(fd, SrcKind::Pipe, std::mem::take(&mut self.buf), at, at, self.excl, self.has_nul, self.next_w, self.gens);
            }
            SrcKind::File => {
                let mut f: &std::fs::File = fd;
                let back = self.base as i64 - pos as i64; // OS offset is this far past the last used byte
                if self.excl && back >= 0 {
                    // exclusive: the offset stays at the end of the block until the window is settled
                    let os = self.base;
                    store_window(fd, SrcKind::File, std::mem::take(&mut self.buf), pos, os, true, self.has_nul, self.next_w, self.gens);
                    self.pos = 0;
                    return true;
                }
                if back != 0 && std::io::Seek::seek(&mut f, std::io::SeekFrom::Current(-back)).is_err() {
                    if back > 0 {
                        put_pushback(fd, self.buf[pos..self.base].to_vec());
                    }
                    set_kind(fd, SrcKind::Byte);
                    READ_WIN.with(|w| *w.borrow_mut() = None);
                } else {
                    store_window(fd, SrcKind::File, std::mem::take(&mut self.buf), pos, pos, false, self.has_nul, self.next_w, self.gens);
                }
            }
        }
        self.buf.clear();
        self.pos = 0;
        true
    }
}

/// Wait until `fd` has input (or EOF). `None` waits forever; returns false on timeout.
fn wait_readable(io: &Io, fd: usize, timeout: Option<std::time::Duration>) -> bool {
    let Some(f) = io.get_fd(fd) else { return true };
    let Some(t) = timeout else { return true };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let deadline = std::time::Instant::now() + t;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let r = unsafe { libc::poll(&mut p, 1, left.as_millis().min(i32::MAX as u128) as i32) };
            if r < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return r != 0;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::GetFileType;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let h = f.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        if unsafe { GetFileType(h) } != 3 {
            return true; // files and NUL are always readable
        }
        let deadline = std::time::Instant::now() + t;
        loop {
            let mut avail: u32 = 0;
            let ok = unsafe { PeekNamedPipe(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) };
            if ok == 0 || avail > 0 {
                return true; // data, or the writer is gone (EOF)
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

thread_local! {
    /// Reusable line buffer for `read_builtin` (eliminates per-line Vec/String allocations in `while read` loops).
    static READ_LINE_BUF: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(Vec::with_capacity(256));
}

pub(super) fn read_builtin(sh: &mut Shell, args: &[String], io: &Io) -> R<i32> {
    if args.len() <= 16 {
        let mut buf = [""; 16];
        for (i, a) in args.iter().enumerate() {
            buf[i] = a.as_str();
        }
        read_fast_impl(sh, &buf[..args.len()], None, None, io)
    } else {
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        read_fast_impl(sh, &refs, None, None, io)
    }
}

pub fn read_from_slice(sh: &mut Shell, args: &[String], input: &[u8], io: &Io) -> R<i32> {
    let st = if args.len() <= 16 {
        let mut buf = [""; 16];
        for (i, a) in args.iter().enumerate() {
            buf[i] = a.as_str();
        }
        read_fast_impl(sh, &buf[..args.len()], None, Some(input), io)?
    } else {
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        read_fast_impl(sh, &refs, None, Some(input), io)?
    };
    if let Some(c) = sh.pending_exit.take() {
        crate::shell::flush_out();
        return Err(Flow::Exit(c));
    }
    Ok(st)
}

pub fn read_fast(sh: &mut Shell, args: &[&str], ifs_override: Option<&str>, io: &Io) -> R<i32> {
    read_fast_impl(sh, args, ifs_override, None, io)
}

fn read_fast_impl(sh: &mut Shell, args: &[&str], ifs_override: Option<&str>, inline_input: Option<&[u8]>, io: &Io) -> R<i32> {
    let mut timeout: Option<std::time::Duration> = None;
    let mut raw = false;
    let mut silent = false;
    #[allow(unused_variables, unused_assignments)]
    let mut editing = 0;
    #[allow(unused_variables, unused_assignments)]
    let mut initial = "";
    let mut prompt: Option<&str> = None;
    let mut arr: Option<&str> = None;
    let mut delim: Option<u8> = Some(b'\n');
    let mut nchars: Option<usize> = None;
    let mut exact = false;
    let mut fd = 0usize;
    let mut has_u = false;
    let mut first_name: Option<&str> = None;
    let mut extra_buf = [""; 16];
    let mut extra_len = 0usize;
    let mut extra_spill: Vec<&str> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;
    while i < args.len() {
        let a = args[i];
        if !opts_done && a.starts_with('-') && a.len() > 1 && first_name.is_none() {
            if a == "--" {
                opts_done = true;
                i += 1;
                continue;
            }
            if a == "-r" {
                raw = true;
                i += 1;
                continue;
            }
            let bytes = a.as_bytes();
            let mut k = 1usize;
            while k < bytes.len() {
                let b = bytes[k];
                let take = |i: &mut usize, k: usize| -> Option<&str> {
                    if k + 1 < bytes.len() {
                        Some(&a[k + 1..])
                    } else {
                        *i += 1;
                        args.get(*i).copied()
                    }
                };
                match b {
                    b'r' => raw = true,
                    b's' => silent = true,
                    b'e' | b'E' => { editing = b; }
                    b'i' => {
                        let Some(text) = take(&mut i, k) else {
                            sh.errf(io, format_args!("read: -i: option requires an argument"));
                            return Ok(2);
                        };
                        initial = text;
                        break;
                    }
                    b'p' => {
                        match take(&mut i, k) {
                            Some(v) => prompt = Some(v),
                            None => {
                                sh.errf(io, format_args!("read: -p: option requires an argument"));
                                return Ok(2);
                            }
                        }
                        break;
                    }
                    b'a' => {
                        match take(&mut i, k) {
                            Some(v) => arr = Some(v),
                            None => {
                                sh.errf(io, format_args!("read: -a: option requires an argument"));
                                return Ok(2);
                            }
                        }
                        break;
                    }
                    b'd' => {
                        let Some(d) = take(&mut i, k) else {
                            sh.errf(io, format_args!("read: -d: option requires an argument"));
                            return Ok(2);
                        };
                        let raw_d = crate::shell::decode_raw_bytes(d);
                        delim = if raw_d.is_empty() { Some(0) } else { Some(raw_d[0]) };
                        break;
                    }
                    b'n' | b'N' => {
                        exact = b == b'N';
                        let Some(v) = take(&mut i, k) else {
                            sh.errf(io, format_args!("read: -{}: option requires an argument", b as char));
                            return Ok(2);
                        };
                        match v.parse::<usize>() {
                            Ok(n) => nchars = Some(n),
                            Err(_) => {
                                sh.err_kv2(io, "read", &(v), "invalid number");
                                return Ok(1);
                            }
                        }
                        break;
                    }
                    b't' => {
                        let Some(v) = take(&mut i, k) else {
                            sh.errf(io, format_args!("read: -t: option requires an argument"));
                            return Ok(2);
                        };
                        match v.parse::<f64>().ok().and_then(crate::proc::safe_duration) {
                            Some(d) => timeout = Some(d),
                            None => {
                                sh.err_kv2(io, "read", &(v), "invalid timeout specification");
                                return Ok(1);
                            }
                        }
                        break;
                    }
                    b'u' => {
                        has_u = true;
                        let Some(raw_fd) = take(&mut i, k) else {
                            sh.errf(io, format_args!("read: -u: option requires an argument"));
                            return Ok(2);
                        };
                        match raw_fd.parse::<usize>() {
                            Ok(n) => fd = n,
                            Err(_) => {
                                sh.err_kv2(io, "read", &(raw_fd), "invalid file descriptor specification");
                                return Ok(1);
                            }
                        }
                        break;
                    }
                    _ => {
                        let ch = a[k..].chars().next().unwrap_or('?');
                        sh.errf(io, format_args!("read: -{}: invalid option", ch));
                        return Ok(2);
                    }
                }
                k += 1;
            }
        } else if first_name.is_none() {
            first_name = Some(a);
        } else if extra_len < extra_buf.len() {
            extra_buf[extra_len] = a;
            extra_len += 1;
        } else {
            extra_spill.push(a);
        }
        i += 1;
    }
    let strip_cr = sh.opts.strip_data_cr() || (path::IS_WIN && inline_input.is_none()
        && io.get_fd(fd).is_some_and(|f| std::io::IsTerminal::is_terminal(f.as_ref())));
    if inline_input.is_none() && crate::proc::in_interactive_session()
        && crate::jobs::current().is_some_and(|ctl| ctl.wait_for_foreground_input)
        && io.get_fd(fd).is_some_and(|f| std::io::IsTerminal::is_terminal(f.as_ref()))
    {
        while !crate::jobs::is_foreground() {
            crate::jobs::pause_checkpoint();
            if let Some(sig) = crate::jobs::cancelled() { return Ok(128 + sig); }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let total_extra = extra_len + extra_spill.len();
    let _quiet = if silent && inline_input.is_none() {
        crate::interactive::suppress_echo(io, fd)
    } else {
        None
    };
    let extra_at = |idx: usize| -> &str {
        if idx < extra_len { extra_buf[idx] } else { extra_spill[idx - extra_len] }
    };
    // bash checks the names before reading: `-a` takes a plain name, the others may also be
    // `name[SUB]` (SUB is evaluated when the value is assigned)
    if let Some(a) = arr {
        if !crate::parser::is_name(a) {
            sh.errf(io, format_args!("read: `{}': not a valid identifier", a));
            return Ok(1);
        }
    }
    for idx in 0..=total_extra {
        let n = if idx == 0 {
            match first_name {
                Some(v) => v,
                None => continue,
            }
        } else {
            extra_at(idx - 1)
        };
        let ok = crate::parser::is_name(n) || crate::expand::split_subscripted(n).is_some_and(|(_, sub)| !sub.is_empty());
        if !ok {
            sh.errf(io, format_args!("read: `{}': not a valid identifier", n));
            return Ok(1);
        }
    }
    #[cfg(windows)]
    let edited = if editing != 0 && inline_input.is_none() && !silent && nchars.is_none()
        && timeout.is_none() && delim == Some(b'\n') && io.get_fd(fd).is_some_and(|f| std::io::IsTerminal::is_terminal(f.as_ref()))
    {
        match crate::interactive::edited_read(sh, io, fd, prompt.unwrap_or(""), initial, editing == b'E') {
            Some(Ok(line)) => Some(crate::shell::decode_raw_bytes(&line).into_owned()),
            Some(Err(status)) => return Ok(status),
            None => None,
        }
    } else { None };
    #[cfg(windows)]
    let inline_input = inline_input.or(edited.as_deref());
    #[derive(Clone, Copy)]
    enum FastReadIfs {
        Reply,
        Empty,
        SingleNonWs(u8),
        WsOnly(bool, bool, bool),
        Other,
    }
    let classify_fast_ifs = |ifs: &str, is_reply: bool| -> FastReadIfs {
        if is_reply {
            FastReadIfs::Reply
        } else if ifs.is_empty() {
            FastReadIfs::Empty
        } else if ifs.len() == 1 {
            let b = ifs.as_bytes()[0];
            if matches!(b, b' ' | b'\t' | b'\n') {
                FastReadIfs::WsOnly(b == b' ', b == b'\t', b == b'\n')
            } else if b < 0x80 {
                FastReadIfs::SingleNonWs(b)
            } else {
                FastReadIfs::Other
            }
        } else if ifs.bytes().all(|b| b == b' ' || b == b'\t' || b == b'\n') {
            FastReadIfs::WsOnly(ifs.contains(' '), ifs.contains('\t'), ifs.contains('\n'))
        } else {
            FastReadIfs::Other
        }
    };
    if inline_input.is_none()
        && raw
        && !exact
        && nchars.is_none()
        && timeout.is_none()
        && prompt.is_none()
        && delim == Some(b'\n')
        && arr.is_none()
    {
        if let Some(f) = io.get_fd(fd) {
            let eff_ifs = ifs_override.unwrap_or_else(|| sh.ifs_str());
            let mode = classify_fast_ifs(eff_ifs, first_name.is_none());
            if !matches!(mode, FastReadIfs::Other) {
                let mut stack_line = [0u8; 512];
                if let Some(line_len) = try_read_line_from_win(f, &mut stack_line, strip_cr) {
                    let line_cow = crate::shell::encode_raw_cow(&stack_line[..line_len]);
                    let line_s: &str = &line_cow;
                    let bytes = line_s.as_bytes();
                    match mode {
                        FastReadIfs::Reply => {
                            if let Err(e) = sh.set_var_str("REPLY", line_s) {
                                return report_read_assign_err(sh, io, &e, false);
                            }
                            return Ok(0);
                        }
                        FastReadIfs::Empty => {
                            let total = 1 + total_extra;
                            for idx in 0..total {
                                let name = if idx == 0 { first_name.unwrap() } else { extra_at(idx - 1) };
                                let field = if idx == 0 { line_s } else { "" };
                                let r = if name.contains('[') {
                                    read_assign_elem(sh, name, field.to_string(), io)
                                } else {
                                    sh.set_var_str(name, field)
                                };
                                if let Err(e) = r {
                                    return report_read_assign_err(sh, io, &e, idx + 1 < total);
                                }
                            }
                            return Ok(0);
                        }
                        FastReadIfs::SingleNonWs(sep) => {
                            let total = 1 + total_extra;
                            let mut pos = 0usize;
                            for idx in 0..total {
                                let name = if idx == 0 { first_name.unwrap() } else { extra_at(idx - 1) };
                                let field = if pos >= bytes.len() {
                                    ""
                                } else if idx + 1 == total {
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
                                let r = if name.contains('[') {
                                    read_assign_elem(sh, name, field.to_string(), io)
                                } else {
                                    sh.set_var_str(name, field)
                                };
                                if let Err(e) = r {
                                    return report_read_assign_err(sh, io, &e, idx + 1 < total);
                                }
                            }
                            return Ok(0);
                        }
                        FastReadIfs::WsOnly(sp, tb, nl) => {
                            let is_ws = |b: u8| (b == b' ' && sp) || (b == b'\t' && tb) || (b == b'\n' && nl);
                            let total = 1 + total_extra;
                            let mut pos = 0usize;
                            while pos < bytes.len() && is_ws(bytes[pos]) {
                                pos += 1;
                            }
                            for idx in 0..total {
                                let name = if idx == 0 { first_name.unwrap() } else { extra_at(idx - 1) };
                                let field = if pos >= bytes.len() {
                                    ""
                                } else if idx + 1 == total {
                                    let mut end = bytes.len();
                                    while end > pos && is_ws(bytes[end - 1]) {
                                        end -= 1;
                                    }
                                    &line_s[pos..end]
                                } else {
                                    let st = pos;
                                    while pos < bytes.len() && !is_ws(bytes[pos]) {
                                        pos += 1;
                                    }
                                    let f = &line_s[st..pos];
                                    while pos < bytes.len() && is_ws(bytes[pos]) {
                                        pos += 1;
                                    }
                                    f
                                };
                                let r = if name.contains('[') {
                                    read_assign_elem(sh, name, field.to_string(), io)
                                } else {
                                    sh.set_var_str(name, field)
                                };
                                if let Err(e) = r {
                                    return report_read_assign_err(sh, io, &e, idx + 1 < total);
                                }
                            }
                            return Ok(0);
                        }
                        FastReadIfs::Other => unreachable!(),
                    }
                }
            }
        }
    }
    let mut timed_out = false;
    let mut buf = READ_LINE_BUF.with(|b| std::mem::take(&mut *b.borrow_mut()));
    let mut got_delim = false;
    let mut eof = false;
    let mut escaped_positions: Vec<usize> = Vec::new();
    if let Some(in_bytes) = inline_input {
        buf.clear();
        let skip_nul = delim != Some(0);
        if !exact && nchars.is_none() {
            if let Some(d) = delim {
                if raw {
                    if let Some(pos) = memchr::memchr(d, in_bytes) {
                        let slice = &in_bytes[..pos];
                        if skip_nul && memchr::memchr(0, slice).is_some() {
                            for &b in slice {
                                if b != 0 {
                                    buf.push(b);
                                }
                            }
                        } else {
                            buf.extend_from_slice(slice);
                        }
                        got_delim = true;
                    } else {
                        if skip_nul && memchr::memchr(0, in_bytes).is_some() {
                            for &b in in_bytes {
                                if b != 0 {
                                    buf.push(b);
                                }
                            }
                        } else {
                            buf.extend_from_slice(in_bytes);
                        }
                        eof = true;
                    }
                } else {
                    let mut p = 0usize;
                    while p < in_bytes.len() {
                        let b = in_bytes[p];
                        p += 1;
                        if skip_nul && b == 0 {
                            continue;
                        }
                        if b == b'\\' {
                            if p >= in_bytes.len() {
                                eof = true;
                                break;
                            }
                            let nx = in_bytes[p];
                            p += 1;
                            if nx == b'\n' || (skip_nul && nx == 0) {
                                continue;
                            }
                            escaped_positions.push(buf.len());
                            buf.push(nx);
                        } else if b == d {
                            got_delim = true;
                            break;
                        } else {
                            buf.push(b);
                        }
                    }
                    if !got_delim {
                        eof = true;
                    }
                }
            }
        } else {
            let mut chars = 0usize;
            let mut start = 0usize;
            let mut p = 0usize;
            while nchars != Some(chars) {
                if p >= in_bytes.len() {
                    eof = true;
                    break;
                }
                let b = in_bytes[p];
                p += 1;
                if skip_nul && b == 0 {
                    continue;
                }
                let b = if !raw && b == b'\\' {
                    if p >= in_bytes.len() {
                        eof = true;
                        break;
                    }
                    let nx = in_bytes[p];
                    p += 1;
                    if nx == b'\n' || (skip_nul && nx == 0) {
                        continue;
                    }
                    escaped_positions.push(buf.len());
                    nx
                } else if !exact && Some(b) == delim {
                    got_delim = true;
                    break;
                } else {
                    b
                };
                buf.push(b);
                if nchars.is_some() {
                    if !b.is_ascii() && std::str::from_utf8(&buf[start..]).is_err_and(|e| e.error_len().is_none()) {
                        continue;
                    }
                    chars += 1;
                    start = buf.len();
                }
            }
        }
    } else {
    if io.get_fd(fd).is_none() {
        READ_LINE_BUF.with(|b| *b.borrow_mut() = buf);
        sh.errf(
            io,
            format_args!(
                "read: {}: {}: Bad file descriptor",
                fd,
                if has_u { "invalid file descriptor" } else { "read error" }
            ),
        );
        return Ok(1);
    }
    if let Some(p) = prompt {
        // bash shows the prompt (on stderr) only when the input is a terminal
        use std::io::IsTerminal;
        if io.get_fd(fd).is_some_and(|f| f.is_terminal()) {
            io.err(p);
        }
    }
    if timeout == Some(std::time::Duration::ZERO) {
        READ_LINE_BUF.with(|b| *b.borrow_mut() = buf);
        // -t 0: only report whether input is waiting; nothing is read. A deferred hand-back is
        // settled first: bytes already used would otherwise count as waiting
        settle_read_window();
        if io.get_fd(fd).is_some_and(has_pushback) {
            return Ok(0);
        }
        return Ok(if wait_readable(io, fd, timeout) { 0 } else { 1 });
    }
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    let mut attempt = 0;
    'parse: loop {
    timed_out = false;
    buf.clear();
    got_delim = false;
    eof = false;
    escaped_positions.clear();
    let mut src = ByteSrc::new(io, fd);
    if attempt >= 2 {
        // another reader keeps taking bytes from this pipe under us: plain byte reads
        src.force_bytes();
    }
    if !exact && nchars.is_none() && deadline.is_none() {
        if let Some(d) = delim {
            let (gd, ef) = if raw {
                src.read_raw_until(d, &mut buf, d != 0)
            } else {
                src.read_escaped_until(d, &mut buf, &mut escaped_positions)
            };
            got_delim = gd;
            eof = ef;
        }
    } else {
        // Only inspect the current UTF-8 sequence. A partial sequence is not a
        // character yet; retrying a speculative pipe read resets both counters.
        let mut chars = 0;
        let mut start = 0;
        let skip_nul = delim != Some(0);
        while nchars != Some(chars) {
            if let Some(d) = deadline.filter(|_| !src.buffered()) {
                src.settle_before_wait();
                if !wait_readable(io, fd, Some(d.saturating_duration_since(std::time::Instant::now()))) {
                    timed_out = true;
                    break;
                }
            }
            let b = match src.next() {
                Some(b) => b,
                None => {
                    eof = true;
                    break;
                }
            };
            if skip_nul && b == 0 {
                continue;
            }
            let b = if !raw && b == b'\\' {
                match src.next() {
                    Some(b'\n') => continue,
                    Some(0) if skip_nul => continue,
                    Some(n) => {
                        escaped_positions.push(buf.len());
                        n
                    }
                    None => {
                        eof = true;
                        break;
                    }
                }
            } else if !exact && Some(b) == delim {
                got_delim = true;
                break;
            } else {
                b
            };
            buf.push(b);
            if nchars.is_some() {
                if !b.is_ascii() && std::str::from_utf8(&buf[start..]).is_err_and(|e| e.error_len().is_none()) {
                    continue;
                }
                chars += 1;
                start = buf.len();
            }
        }
    }
    if src.finish() {
        break 'parse;
    }
    // a pipe prediction was wrong: the bytes really taken are parked, parse them again
    attempt += 1;
    }
    }

    let status = if timed_out {
        142
    } else if eof && !got_delim {
        1
    } else {
        0
    };

    // Zero-allocation fast path for the 99% case: single target variable (or REPLY), no -a, no escapes,
    // and IFS contains only whitespace (non-whitespace IFS needs single-trailing-delim stripping).
    let eff_ifs = ifs_override.unwrap_or_else(|| sh.ifs_str());
    let fast_ifs_ok = first_name.is_none()
        || exact
        || eff_ifs.chars().all(|c| matches!(c, ' ' | '\t' | '\n'));
    if arr.is_none() && total_extra == 0 && escaped_positions.is_empty() && fast_ifs_ok {
        let mut slice_end = buf.len();
        if got_delim && delim == Some(b'\n') && strip_cr && slice_end > 0 && buf[slice_end - 1] == b'\r' {
            slice_end -= 1;
        }
        let r = {
            let line_cow = crate::shell::encode_raw_cow(&buf[..slice_end]);
            let line_s: &str = &line_cow;
            let target = first_name.unwrap_or("REPLY");
            let val_s = if first_name.is_none() || exact {
                line_s
            } else {
                let ifs = ifs_override.unwrap_or_else(|| sh.ifs_str());
                if ifs.is_empty() {
                    line_s
                } else {
                    let sp = ifs.contains(' ');
                    let tb = ifs.contains('\t');
                    let nl = ifs.contains('\n');
                    if sp || tb || nl {
                        line_s.trim_matches(|c: char| (c == ' ' && sp) || (c == '\t' && tb) || (c == '\n' && nl))
                    } else {
                        line_s
                    }
                }
            };
            if target.contains('[') {
                read_assign_elem(sh, target, val_s.to_string(), io)
            } else {
                sh.set_var_str(target, val_s)
            }
        };
        if buf.capacity() <= 64 * 1024 {
            READ_LINE_BUF.with(|b| *b.borrow_mut() = buf);
        }
        if let Err(e) = r {
            return report_read_assign_err(sh, io, &e, false);
        }
        return Ok(status);
    }

    // Fast multi-variable path when no -a array, no backslash escapes, and not -N exact mode:
    // avoids String/Vec<bool>/Vec<char>/Vec<String> allocations and reuses READ_LINE_BUF.
    if arr.is_none() && escaped_positions.is_empty() && !exact && first_name.is_some() {
        enum FastIfs {
            SingleNonWs(u8),
            WsOnly(bool, bool, bool),
            Other,
        }
        let fast_ifs = {
            let ifs = ifs_override.unwrap_or_else(|| sh.ifs_str());
            if ifs.len() == 1 {
                let b = ifs.as_bytes()[0];
                if b < 0x80 && !matches!(b, b' ' | b'\t' | b'\n') {
                    FastIfs::SingleNonWs(b)
                } else if matches!(b, b' ' | b'\t' | b'\n') {
                    FastIfs::WsOnly(b == b' ', b == b'\t', b == b'\n')
                } else {
                    FastIfs::Other
                }
            } else if !ifs.is_empty() && ifs.bytes().all(|b| b == b' ' || b == b'\t' || b == b'\n') {
                FastIfs::WsOnly(ifs.contains(' '), ifs.contains('\t'), ifs.contains('\n'))
            } else {
                FastIfs::Other
            }
        };
        if !matches!(fast_ifs, FastIfs::Other) {
            if got_delim && delim == Some(b'\n') && buf.last() == Some(&b'\r') && strip_cr {
                buf.pop();
            }
            let total = 1 + total_extra;
            let mut err_ret: Option<R<i32>> = None;
            {
                let line_cow = crate::shell::encode_raw_cow(&buf);
                let line_s: &str = &line_cow;
                let bytes = line_s.as_bytes();
                let mut pos = 0usize;
                match fast_ifs {
                    FastIfs::SingleNonWs(sep) => {
                        for idx in 0..total {
                            let name = if idx == 0 { first_name.unwrap() } else { extra_at(idx - 1) };
                            let field = if pos >= bytes.len() {
                                ""
                            } else if idx + 1 == total {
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
                            let r = if name.contains('[') {
                                read_assign_elem(sh, name, field.to_string(), io)
                            } else {
                                sh.set_var_str(name, field)
                            };
                            if let Err(e) = r {
                                err_ret = Some(report_read_assign_err(sh, io, &e, idx + 1 < total));
                                break;
                            }
                        }
                    }
                    FastIfs::WsOnly(sp, tb, nl) => {
                        let is_ws = |b: u8| (b == b' ' && sp) || (b == b'\t' && tb) || (b == b'\n' && nl);
                        while pos < bytes.len() && is_ws(bytes[pos]) {
                            pos += 1;
                        }
                        for idx in 0..total {
                            let name = if idx == 0 { first_name.unwrap() } else { extra_at(idx - 1) };
                            let field = if pos >= bytes.len() {
                                ""
                            } else if idx + 1 == total {
                                let mut end = bytes.len();
                                while end > pos && is_ws(bytes[end - 1]) {
                                    end -= 1;
                                }
                                &line_s[pos..end]
                            } else {
                                let st = pos;
                                while pos < bytes.len() && !is_ws(bytes[pos]) {
                                    pos += 1;
                                }
                                let f = &line_s[st..pos];
                                while pos < bytes.len() && is_ws(bytes[pos]) {
                                    pos += 1;
                                }
                                f
                            };
                            let r = if name.contains('[') {
                                read_assign_elem(sh, name, field.to_string(), io)
                            } else {
                                sh.set_var_str(name, field)
                            };
                            if let Err(e) = r {
                                err_ret = Some(report_read_assign_err(sh, io, &e, idx + 1 < total));
                                break;
                            }
                        }
                    }
                    FastIfs::Other => unreachable!(),
                }
            }
            if buf.capacity() <= 64 * 1024 {
                READ_LINE_BUF.with(|b| *b.borrow_mut() = buf);
            }
            return err_ret.unwrap_or(Ok(status));
        }
    }

    // General path: multiple variables, -a array, or backslash-escaped positions.
    if got_delim && delim == Some(b'\n') && buf.last() == Some(&b'\r') && strip_cr {
        buf.pop();
    }
    let (line, esc) = if memchr::memchr(0xF4, &buf).is_none() {
        match String::from_utf8(buf) {
            Ok(s) => {
                let esc = if escaped_positions.is_empty() {
                    Vec::new()
                } else {
                    s.char_indices().map(|(b, _)| escaped_positions.binary_search(&b).is_ok()).collect()
                };
                (s, esc)
            }
            Err(e) => {
                let raw = e.into_bytes();
                if escaped_positions.is_empty() {
                    (crate::shell::encode_raw_bytes(&raw), Vec::new())
                } else {
                    let mut out = String::with_capacity(raw.len());
                    let mut esc = Vec::with_capacity(raw.len());
                    let mut off = 0usize;
                    while off < raw.len() {
                        match std::str::from_utf8(&raw[off..]) {
                            Ok(s) => {
                                for (rel, ch) in s.char_indices() {
                                    out.push(ch);
                                    esc.push(escaped_positions.binary_search(&(off + rel)).is_ok());
                                }
                                break;
                            }
                            Err(err) => {
                                let valid = err.valid_up_to();
                                if valid > 0 {
                                    let s = std::str::from_utf8(&raw[off..off + valid]).unwrap();
                                    for (rel, ch) in s.char_indices() {
                                        out.push(ch);
                                        esc.push(escaped_positions.binary_search(&(off + rel)).is_ok());
                                    }
                                    off += valid;
                                }
                                let bad_len = err.error_len().unwrap_or(raw.len() - off);
                                for k in 0..bad_len {
                                    let b = raw[off + k];
                                    if b >= 0x80 {
                                        out.push(char::from_u32(crate::shell::RAW_BYTE_BASE + b as u32).unwrap_or('\u{FFFD}'));
                                    } else {
                                        out.push(b as char);
                                    }
                                    esc.push(escaped_positions.binary_search(&(off + k)).is_ok());
                                }
                                off += bad_len;
                            }
                        }
                    }
                    (out, esc)
                }
            }
        }
    } else if escaped_positions.is_empty() {
        (crate::shell::encode_raw_bytes(&buf), Vec::new())
    } else {
        let raw = buf;
        let mut out = String::with_capacity(raw.len() + 8);
        let mut esc = Vec::with_capacity(raw.len() + 8);
        let mut off = 0usize;
        while off < raw.len() {
            match std::str::from_utf8(&raw[off..]) {
                Ok(s) => {
                    for (rel, ch) in s.char_indices() {
                        let is_esc = escaped_positions.binary_search(&(off + rel)).is_ok();
                        if (0x10FF7F..=0x10FFFF).contains(&(ch as u32)) {
                            out.push(crate::shell::RAW_BYTE_ESC);
                            esc.push(is_esc);
                        }
                        out.push(ch);
                        esc.push(is_esc);
                    }
                    break;
                }
                Err(err) => {
                    let valid = err.valid_up_to();
                    if valid > 0 {
                        let s = std::str::from_utf8(&raw[off..off + valid]).unwrap();
                        for (rel, ch) in s.char_indices() {
                            let is_esc = escaped_positions.binary_search(&(off + rel)).is_ok();
                            if (0x10FF7F..=0x10FFFF).contains(&(ch as u32)) {
                                out.push(crate::shell::RAW_BYTE_ESC);
                                esc.push(is_esc);
                            }
                            out.push(ch);
                            esc.push(is_esc);
                        }
                        off += valid;
                    }
                    let bad_len = err.error_len().unwrap_or(raw.len() - off);
                    for k in 0..bad_len {
                        let b = raw[off + k];
                        if b >= 0x80 {
                            out.push(char::from_u32(crate::shell::RAW_BYTE_BASE + b as u32).unwrap_or('\u{FFFD}'));
                        } else {
                            out.push(b as char);
                        }
                        esc.push(escaped_positions.binary_search(&(off + k)).is_ok());
                    }
                    off += bad_len;
                }
            }
        }
        (out, esc)
    };
    let ifs = match ifs_override {
        Some(s) => s.to_string(),
        None => sh.ifs(),
    };
    if exact && arr.is_none() && first_name.is_some() {
        let first = first_name.unwrap();
        if let Err(e) = read_assign(sh, first, line, io) {
            return report_read_assign_err(sh, io, &e, total_extra > 0);
        }
        for idx in 0..total_extra {
            let n = extra_at(idx);
            if let Err(e) = read_assign(sh, n, String::new(), io) {
                return report_read_assign_err(sh, io, &e, idx + 1 < total_extra);
            }
        }
        return Ok(status);
    }
    if let Some(a) = arr {
        if !crate::parser::is_name(a) {
            sh.errf(io, format_args!("read: `{}': not a valid identifier", a));
            return Ok(1);
        }
        if let Some(v) = sh.lookup(a) {
            if v.readonly {
                sh.errf(io, format_args!("{}: readonly variable", a));
                return Ok(1);
            }
            if matches!(v.val, Value::Assoc(_)) {
                sh.errf(io, format_args!("read: {}: cannot convert associative to indexed array", a));
                return Ok(1);
            }
        }
        let is_int = sh.lookup(a).is_some_and(|v| v.integer);
        let mut fields: Vec<String> = split_ifs_esc(&line, &esc, &ifs, usize::MAX);
        if is_int {
            for f in &mut fields {
                match crate::arith::eval(f, sh) {
                    Ok(n) => *f = n.to_string(),
                    Err(e) => {
                        return report_read_assign_err(sh, io, &e, false);
                    }
                }
            }
        }
        if let Err(e) = sh.set_array(a, fields) {
            return report_read_assign_err(sh, io, &e, false);
        }
        return Ok(status);
    }
    if first_name.is_none() {
        let _ = sh.set_var("REPLY", line);
        return Ok(status);
    }
    let mut names = Vec::with_capacity(1 + total_extra);
    names.push(first_name.unwrap());
    names.extend_from_slice(&extra_buf[..extra_len]);
    names.extend_from_slice(&extra_spill);
    let fields = split_ifs_esc(&line, &esc, &ifs, names.len());
    let total = names.len();
    for (k, n) in names.iter().enumerate() {
        let v = fields.get(k).cloned().unwrap_or_default();
        if let Err(e) = read_assign(sh, n, v, io) {
            return report_read_assign_err(sh, io, &e, k + 1 < total);
        }
    }
    Ok(status)
}

/// Report a `read` variable assignment error matching GNU bash:
/// readonly errors print without the `read: ` prefix and return 2 on a non-last variable (1 on last/single).
/// Arithmetic errors on integer variables (`declare -i`/`declare -ai`) abort the command/line (`Flow::IntArith`).
fn report_read_assign_err(sh: &Shell, io: &Io, e: &str, non_last: bool) -> R<i32> {
    let is_ro = e.ends_with(": readonly variable");
    if !e.is_empty() {
        if is_ro {
            sh.errmsg(io, e);
        } else {
            sh.err_kv(io, "read", e);
        }
    }
    if crate::arith::is_expr_err(e) {
        return Err(Flow::IntArith(1));
    }
    Ok(if is_ro && non_last { 2 } else { 1 })
}

/// Assign one `read` variable: a name, or `name[SUB]` through `read_assign_elem`.
fn read_assign(sh: &mut Shell, n: &str, v: String, io: &Io) -> Result<(), String> {
    if n.contains('[') {
        read_assign_elem(sh, n, v, io)
    } else {
        sh.set_var(n, v)
    }
}

/// `read 'a[SUB]'`: SUB is evaluated like an assignment's. A fatal arithmetic error is left in
/// `pending_exit` for the dispatcher (bash ends the script); no default index is used.
fn read_assign_elem(sh: &mut Shell, n: &str, v: String, io: &Io) -> Result<(), String> {
    match sh.elem_target(n, io) {
        Ok(Ok(crate::expand::ElemTarget::Var(name))) => sh.set_var(&name, v),
        Ok(Ok(crate::expand::ElemTarget::Elem(name, k, i))) => sh.set_elem(&name, &k, i, v).map_err(|e| {
            if crate::arith::is_expr_err(&e) {
                return e;
            }
            // shown without the "read: " prefix, like bash
            sh.errmsg(io, &e);
            String::new()
        }),
        Ok(Ok(crate::expand::ElemTarget::All)) => {
            sh.errf(io, format_args!("{}: bad array subscript", n));
            Err(String::new())
        }
        Ok(Err(crate::expand::TargetErr::Invalid)) => Err(format!("`{}': not a valid identifier", n)),
        Ok(Err(crate::expand::TargetErr::BadSub)) => Err(String::new()),
        Err(f) => {
            sh.pending_exit = Some(match f {
                Flow::Exit(c) => c,
                _ => 1,
            });
            Err(String::new())
        }
    }
}

/// Like split_ifs; `esc[i]` marks characters that were backslash-escaped (never separators).
fn split_ifs_esc(line: &str, esc: &[bool], ifs: &str, max: usize) -> Vec<String> {
    let cs: Vec<char> = line.chars().collect();
    let e = |i: usize| esc.get(i).copied().unwrap_or(false);
    let is_ws_at = |i: usize| !e(i) && (cs[i] == ' ' || cs[i] == '\t' || cs[i] == '\n') && ifs.contains(cs[i]);
    let is_sep_at = |i: usize| !e(i) && ifs.contains(cs[i]);
    let mut i = 0;
    while i < cs.len() && is_ws_at(i) {
        i += 1;
    }
    let mut out = vec![];
    while i < cs.len() {
        if out.len() + 1 == max {
            // If only a single field followed by optional IFS whitespace + at most one
            // non-whitespace IFS delimiter + optional IFS whitespace remains, strip that
            // trailing delimiter (POSIX/bash); otherwise keep the rest of the line with
            // trailing unescaped IFS whitespace trimmed.
            let st = i;
            let mut j = i;
            while j < cs.len() && !is_sep_at(j) {
                j += 1;
            }
            let mut k = j;
            while k < cs.len() && is_ws_at(k) {
                k += 1;
            }
            if k < cs.len() && is_sep_at(k) && !is_ws_at(k) {
                k += 1;
                while k < cs.len() && is_ws_at(k) {
                    k += 1;
                }
            }
            if k == cs.len() {
                out.push(cs[st..j].iter().collect());
            } else {
                let mut end = cs.len();
                while end > i && is_ws_at(end - 1) {
                    end -= 1;
                }
                out.push(cs[i..end].iter().collect());
            }
            return out;
        }
        let st = i;
        while i < cs.len() && !is_sep_at(i) {
            i += 1;
        }
        out.push(cs[st..i].iter().collect());
        // consume separator: ws* [nonws] ws*
        while i < cs.len() && is_ws_at(i) {
            i += 1;
        }
        if i < cs.len() && is_sep_at(i) && !is_ws_at(i) {
            i += 1;
            while i < cs.len() && is_ws_at(i) {
                i += 1;
            }
        }
    }
    out
}

#[inline(never)]
pub(super) fn unset_builtin(sh: &mut Shell, args: &[String], io: &Io) -> R<i32> {
    let (mut seen_f, mut seen_v, mut seen_n) = (false, false, false);
    let mut ai = 0;
    while ai < args.len() {
        let a = args[ai].as_str();
        if a == "--" {
            ai += 1;
            break;
        }
        if !a.starts_with('-') || a.len() == 1 {
            break;
        }
        for c in a[1..].chars() {
            match c {
                'f' => seen_f = true,
                'v' => seen_v = true,
                'n' => seen_n = true,
                _ => return Ok(usage_opt(sh, io, "unset", c)),
            }
        }
        ai += 1;
    }
    if seen_f && seen_v {
        sh.errmsg(io, "unset: cannot simultaneously unset a function and a variable");
        return Ok(1);
    }
    let (funcs, vars_only, nrefs) = (seen_f, seen_v, seen_n);
    let mut st = 0;
    for a in &args[ai..] {
        if funcs {
            if sh.funcs.get(a).is_some_and(|e| e.readonly) {
                sh.err_kv2(io, "unset", &(a), "cannot unset: readonly function");
                st = 1;
            } else {
                sh.funcs.remove(a);
            }
            continue;
        } else if nrefs {
            if let Some(v) = sh.lookup_raw(a) {
                if v.readonly {
                    sh.err_kv2(io, "unset", &(a), "cannot unset: readonly variable");
                    st = 1;
                } else if v.nref {
                    if let Err(e) = sh.unset_raw(a) {
                        sh.err_kv(io, "unset", &(e));
                        st = 1;
                    }
                }
            }
            continue;
        }
        if !vars_only && sh.funcs.contains_key(a) && sh.lookup_raw(a).is_none() {
            if sh.funcs.get(a).is_some_and(|e| e.readonly) {
                sh.err_kv2(io, "unset", &(a), "cannot unset: readonly function");
                st = 1;
            } else {
                sh.funcs.remove(a);
            }
            continue;
        }
        let target = sh.resolve_ref(a);
        let a = target.as_ref();
        if let Some((n, sub)) = crate::expand::split_subscripted(a) {
            if sh.lookup(n).is_none() {
                continue;
            }
            let t = match sh.elem_target(a, io)? {
                Ok(t) => t,
                Err(crate::expand::TargetErr::BadSub) => { st = 1; continue; }
                Err(crate::expand::TargetErr::Invalid) => continue,
            };
            let v = match sh.binding_mut(n, false) {
                Some(v) => v,
                None => continue,
            };
            if v.readonly {
                sh.err_kv2(io, "unset", &(n), "cannot unset: readonly variable");
                st = 1;
                continue;
            }
            match (t, &mut v.val) {
                (crate::expand::ElemTarget::All, Value::Arr(m)) => m.clear(),
                (crate::expand::ElemTarget::All, Value::Str(_) | Value::Int(_)) => {
                    sh.err_kv2(io, "unset", &(n), "not an array variable");
                    st = 1;
                }
                (crate::expand::ElemTarget::All, Value::Assoc(m)) => { m.remove(sub); }
                (crate::expand::ElemTarget::Elem(_, key, _), Value::Assoc(m)) => { m.remove(&key); }
                (crate::expand::ElemTarget::Elem(_, _, idx), Value::Arr(m)) => {
                    let i = if idx < 0 { m.keys().last().map_or(0, |k| *k as i64 + 1) + idx } else { idx };
                    if i < 0 {
                        sh.errf(io, format_args!("unset: [{}]: bad array subscript", idx));
                        st = 1;
                        continue;
                    }
                    m.remove(&(i as usize));
                }
                (crate::expand::ElemTarget::Elem(_, _, idx), Value::Str(_) | Value::Int(_)) => {
                    if idx == 0 {
                        if let Err(e) = sh.unset_var(n) {
                            sh.err_kv(io, "unset", &(e));
                            st = 1;
                        }
                    } else {
                        sh.err_kv2(io, "unset", &(n), "not an array variable");
                        st = 1;
                    }
                }
                (crate::expand::ElemTarget::Var(_), _) => {}
            }
        } else if let Err(e) = sh.unset_raw(a) {
            sh.err_kv(io, "unset", &(e));
            st = 1;
        }
    }
    Ok(st)
}

#[inline(never)]
pub(super) fn mapfile(sh: &mut Shell, args: &[String], io: &mut Io) -> R<i32> {
    let (mut trim, mut delim) = (false, b'\n');
    let (mut count, mut skip, mut origin, mut fd) = (0, 0, None, 0);
    let (mut callback, mut quantum) = (None, 5000);
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(&arg) = args.peek() {
        if !arg.starts_with('-') || arg == "-" { break; }
        args.next();
        if arg == "--" { break; }
        let mut opts = arg[1..].chars();
        while let Some(c) = opts.next() {
            if c == 't' { trim = true; continue; }
            if !"dnsuOCc".contains(c) {
                return Ok(usage_opt(sh, io, "mapfile", c));
            }
            let v = if !opts.as_str().is_empty() { opts.as_str() }
                else if let Some(v) = args.next() { v }
                else { return Ok(usage(sh, io, &format!("mapfile: -{}: option requires an argument", c))); };
            match c {
                'd' => delim = crate::shell::decode_raw_bytes(v).first().copied().unwrap_or(0),
                'C' => callback = Some(v),
                _ => match v.trim_matches(|ch: char| ch.is_ascii_whitespace()).parse::<u32>().ok().map(|n| n as usize) {
                    Some(n) if c == 'n' => count = n,
                    Some(n) if c == 's' => skip = n,
                    Some(n) if c == 'O' => origin = Some(n),
                    Some(n) if c == 'c' && n != 0 => quantum = n,
                    Some(n) if c == 'u' && io.get_fd(n).is_some() => fd = n,
                    _ => {
                        sh.errf(io, format_args!("mapfile: {}: invalid argument for -{}", v, c));
                        return Ok(1);
                    }
                },
            }
            break;
        }
    }
    let name = args.next().unwrap_or("MAPFILE");
    if !crate::parser::is_name(name) {
        sh.errf(io, format_args!("mapfile: '{}': not a valid identifier", name));
        return Ok(1);
    }
    if let Some(v) = sh.lookup(name) {
        if v.readonly || matches!(v.val, Value::Assoc(_)) {
            let why = if v.readonly { "readonly variable" } else { "not an indexed array" };
            sh.errf(io, format_args!("mapfile: {}: {}", name, why));
            return Ok(1);
        }
    }
    let normalize = delim == b'\n' && sh.opts.strip_data_cr() &&
        ((crate::runtime::pipe_text::Mode::for_shell(sh, &[]) == crate::runtime::pipe_text::Mode::Text
            && io.get_fd(fd).is_some_and(|f| crate::shell::is_pipe(f)))
        || (trim && sh.get_str("FLASH_SH_MAPFILE_CRLF").as_deref() == Some("1")));
    let value = |rec: &[u8]| {
        let crlf = normalize && rec.ends_with(b"\r\n");
        let rec = if crlf { &rec[..rec.len() - 2] }
            else if trim { rec.strip_suffix(&[delim]).unwrap_or(rec) } else { rec };
        if crlf && !trim && !rec.contains(&0) {
            let mut text = crate::shell::encode_raw_bytes(rec);
            text.push('\n');
            return text;
        }
        // Bash stores C strings: a NUL truncates the value, not the input record.
        crate::shell::encode_raw_bytes(rec.split(|&b| b == 0).next().unwrap_or_default())
    };
    let mut items = Vec::new();
    if count == 0 && callback.is_none() {
        // No other consumer can run before EOF. Split borrowed slices rather
        // than growing a temporary byte vector for every record.
        if let Some(f) = io.get_fd(fd) {
            let mut data = take_pushback(f);
            let _ = (&**f).read_to_end(&mut data);
            if !data.is_empty() {
                // Fast SIMD path: valid UTF-8 with no NUL bytes and no 0xF4 (the common text-file case).
                // Avoids byte-by-byte split_inclusive + per-line NUL scan + per-line UTF-8 validation.
                if !normalize && delim < 0x80 && memchr::memchr(0, &data).is_none() && memchr::memchr(0xF4, &data).is_none() {
                    if let Ok(text) = std::str::from_utf8(&data) {
                        let bytes = text.as_bytes();
                        items.reserve(bytes.len() / 64 + 16);
                        let mut pos = 0usize;
                        let mut skipped = 0usize;
                        for end in memchr::memchr_iter(delim, bytes) {
                            if skipped < skip {
                                skipped += 1;
                                pos = end + 1;
                                continue;
                            }
                            let slice_end = if trim { end } else { end + 1 };
                            items.push(text[pos..slice_end].to_owned());
                            pos = end + 1;
                        }
                        if pos < bytes.len() && skipped >= skip {
                            items.push(text[pos..].to_owned());
                        }
                    } else {
                        for rec in data.split_inclusive(|&b| b == delim).skip(skip) {
                            items.push(value(rec));
                        }
                    }
                } else {
                    for rec in data.split_inclusive(|&b| b == delim).skip(skip) {
                        items.push(value(rec));
                    }
                }
            }
        }
    } else if callback.is_none() && io.get_fd(fd).is_some_and(|f| kind_cached(f) == SrcKind::File) {
        let mut src = ByteSrc::new(io, fd);
        let mut n = 0;
        let mut buf = Vec::new();
        while n < count {
            buf.clear();
            let (ended, _) = src.read_raw_until(delim, &mut buf, false);
            if ended { buf.push(delim); }
            if buf.is_empty() { break; }
            if skip > 0 { skip -= 1; continue; }
            items.push(value(&buf));
            n += 1;
        }
        src.finish();
    } else {
        // A callback may read from this very descriptor. Commit one record
        // before evaluating it, and publish previous elements immediately.
        if callback.is_some() && origin.is_none() { sh.set_array(name, vec![]).ok(); }
        let mut n = 0;
        let mut buf = Vec::new();
        while count == 0 || n < count {
            if !read_record(io, fd, delim, &mut buf) { break; }
            if skip > 0 { skip -= 1; continue; }
            let line = value(&buf);
            let i = (origin.unwrap_or(0) as u32).wrapping_add(n as u32) as usize;
            n += 1;
            if let Some(cb) = callback {
                if n % quantum == 0 {
                    let cmd = format!("{} {} {}", cb, i, crate::shell::quote_for_trace(&line));
                    let saved = (sh.line, sh.status);
                    let result = sh.run_source(&cmd, io);
                    (sh.line, sh.status) = saved;
                    result?;
                }
                if let Err(e) = sh.set_elem(name, "", i as i64, line) {
                    if crate::arith::is_expr_err(&e) {
                        sh.err_kv(io, "mapfile", &e);
                        return Err(Flow::IntArith(1));
                    }
                    sh.errmsg(io, &e);
                    return Ok(1);
                }
            } else {
                items.push(line);
            }
        }
        if callback.is_some() { return Ok(0); }
    }
    let is_int = sh.lookup(name).is_some_and(|v| v.integer);
    if let Some(start) = origin {
        for (k, v) in items.into_iter().enumerate() {
            let idx = (start as u32).wrapping_add(k as u32) as i64;
            if let Err(e) = sh.set_elem(name, "", idx, v) {
                if crate::arith::is_expr_err(&e) {
                    sh.err_kv(io, "mapfile", &e);
                    return Err(Flow::IntArith(1));
                }
                sh.errmsg(io, &e);
                return Ok(1);
            }
        }
    } else if is_int {
        sh.set_array(name, vec![]).ok();
        for (k, v) in items.into_iter().enumerate() {
            if let Err(e) = sh.set_elem(name, "", k as i64, v) {
                if crate::arith::is_expr_err(&e) {
                    sh.err_kv(io, "mapfile", &e);
                    return Err(Flow::IntArith(1));
                }
                sh.errmsg(io, &e);
                return Ok(1);
            }
        }
    } else {
        sh.set_array(name, items).ok();
    }
    Ok(0)
}

/// Read exactly one record (including its delimiter) without stealing the
/// next command's bytes. Reuse the raw read scanner and the caller's buffer.
fn read_record(io: &Io, fd: usize, delim: u8, buf: &mut Vec<u8>) -> bool {
    let mut attempt = 0;
    loop {
        buf.clear();
        let mut src = ByteSrc::new(io, fd);
        if attempt >= 2 { src.force_bytes(); }
        let (ended, _) = src.read_raw_until(delim, buf, false);
        if src.finish() {
            if ended { buf.push(delim); }
            return !buf.is_empty();
        }
        attempt += 1;
    }
}
