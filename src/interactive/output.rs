use super::modern::Wake;
use super::terminal::win::{handle, write_wide};
use crate::shell::Fd;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use windows_sys::Win32::System::Console::{GetConsoleScreenBufferInfo, CONSOLE_SCREEN_BUFFER_INFO};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static CAPTURE: Mutex<Option<Arc<Output>>> = Mutex::new(None);

pub(super) struct Output {
    err: Fd,
    out: Option<Fd>,
    wake: Arc<Wake>,
    frame: Mutex<Frame>,
}

pub(super) struct Frame {
    active: bool,
    pub dirty: bool,
    pub origin: Option<usize>,
    // End of an unfinished output line. Resume here after temporarily
    // placing the prompt on the following row.
    resume: Option<(usize, usize)>,
}

impl Frame {
    pub fn drawn(&mut self, start: usize, origin: usize, resized: bool) {
        self.origin = Some(origin);
        self.dirty = false;
        if resized {
            self.resume = None;
        } else if let Some((_, row)) = &mut self.resume {
            *row = row.saturating_sub(start.saturating_sub(origin));
        }
    }
}

pub(super) struct Capture(Arc<Output>);

impl Capture {
    pub fn new(err: Fd, out: Option<Fd>, wake: Arc<Wake>) -> Self {
        let output = Arc::new(Output {
            err,
            out,
            wake,
            frame: Mutex::new(Frame {
                active: true,
                dirty: false,
                origin: None,
                resume: None,
            }),
        });
        *CAPTURE.lock().unwrap() = Some(output.clone());
        ACTIVE.store(true, Ordering::Release);
        Self(output)
    }

    pub fn output(&self) -> Arc<Output> {
        self.0.clone()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
        *CAPTURE.lock().unwrap() = None;
        self.0.lock().active = false;
    }
}

impl Output {
    pub fn lock(&self) -> MutexGuard<'_, Frame> {
        self.frame.lock().unwrap()
    }

    fn cursor(&self) -> Option<(usize, usize)> {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        (unsafe { GetConsoleScreenBufferInfo(handle(&self.err), &mut info) } != 0).then(|| {
            (
                info.dwCursorPosition.X.max(0) as usize,
                info.dwCursorPosition.Y.max(0) as usize,
            )
        })
    }
}

pub(crate) fn route(fd: &Fd, data: &[u8]) -> Option<bool> {
    if !ACTIVE.load(Ordering::Acquire) || data.is_empty() {
        return None;
    }
    let output = CAPTURE.lock().unwrap().clone()?;
    if !Arc::ptr_eq(fd, &output.err) && !output.out.as_ref().is_some_and(|out| Arc::ptr_eq(fd, out))
    {
        return None;
    }
    let text = std::str::from_utf8(data).ok()?;
    let mut frame = output.lock();
    if !frame.active {
        return None;
    }
    let mut seq = String::new();
    if let Some(origin) = frame.origin.take() {
        let (_, row) = output.cursor()?;
        move_cursor(&mut seq, row, origin, 0);
        seq.push_str("\x1b[J");
        if let Some((col, row)) = frame.resume.take() {
            move_cursor(&mut seq, origin, row, col);
        }
    }
    // LF is a new line in shell streams, even while the editor has enabled
    // DISABLE_NEWLINE_AUTO_RETURN. Keep CRLF intact.
    let mut previous = '\0';
    for c in text.chars() {
        if c == '\n' && previous != '\r' {
            seq.push('\r');
        }
        seq.push(c);
        previous = c;
    }
    let ok = write_wide(handle(&output.err), &seq);
    frame.resume = output.cursor().filter(|(col, _)| *col != 0);
    frame.dirty = true;
    output.wake.notify();
    Some(ok)
}

fn move_cursor(seq: &mut String, from: usize, row: usize, col: usize) {
    if row < from {
        let _ = write!(seq, "\x1b[{}A", from - row);
    } else if row > from {
        let _ = write!(seq, "\x1b[{}B", row - from);
    }
    let _ = write!(seq, "\x1b[{}G", col + 1);
}
