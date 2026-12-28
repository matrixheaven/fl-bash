use super::prompt::Prompt;
use crate::shell::{Fd, Io, Shell};

pub(super) enum Input {
    Line(String),
    Interrupt,
    Signal,
    Eof,
}

pub(super) struct Terminal {
    #[cfg(windows)]
    console: Option<win::Console>,
    #[cfg(unix)]
    termios: Option<(Fd, libc::termios)>,
}

impl Terminal {
    pub fn new(_io: &Io) -> Self {
        Self {
            #[cfg(windows)]
            console: win::Console::new(_io),
            #[cfg(unix)]
            termios: _io
                .get_fd(0)
                .and_then(|fd| get_termios(fd).map(|mode| (fd.clone(), mode))),
        }
    }

    pub fn restore(&self) {
        #[cfg(windows)]
        if let Some(console) = &self.console {
            console.restore();
        }
        #[cfg(unix)]
        if let Some((fd, mode)) = &self.termios {
            use std::os::fd::AsRawFd;
            unsafe { libc::tcsetattr(fd.as_raw_fd(), libc::TCSANOW, mode) };
        }
    }

    pub fn read(&mut self, prompt: &Prompt, _edit: bool, _sh: &Shell, io: &Io) -> Input {
        #[cfg(windows)]
        if let Some(console) = &self.console {
            if _edit && console.matches(io) {
                if let Some(input) = super::editor::read(console, prompt, _sh, io, "", true) {
                    return input;
                }
            }
        }
        if !prompt.plain.is_empty() {
            io.err(&prompt.plain);
        }
        #[cfg(windows)]
        if let Some(console) = &self.console {
            if console.matches_input(io) {
                return console.cooked();
            }
        }
        let line = crate::shell::read_one_stdin_line(io);
        if crate::proc::interactive_interrupt() {
            return Input::Interrupt;
        }
        if crate::proc::has_pending_signal() {
            return Input::Signal;
        }
        line.map(|s| Input::Line(crate::shell::encode_raw_vec(s)))
            .unwrap_or(Input::Eof)
    }
}

#[cfg(windows)]
pub(crate) fn edited_read(sh: &Shell, io: &Io, fd: usize, prompt: &str, initial: &str, programmable: bool) -> Option<Result<String, i32>> {
    let mut input_io = io.clone();
    input_io.set_fd(0, io.get_fd(fd).cloned());
    let console = win::Console::new(&input_io)?;
    let prompt = Prompt { plain: prompt.to_owned(), styled: prompt.to_owned() };
    Some(match super::editor::read(&console, &prompt, sh, &input_io, initial, programmable)? {
        Input::Line(s) => Ok(s),
        Input::Interrupt => {
            if crate::proc::in_interactive_session() { crate::proc::record_console_interrupt(); }
            Err(130)
        }
        Input::Signal => Err(128 + crate::proc::peek_unignored_signal().unwrap_or(2)),
        Input::Eof => Err(1),
    })
}

#[cfg(windows)]
pub(crate) fn take_console_suspend(io: &Io) -> bool {
    use windows_sys::Win32::System::Console::*;
    let Some(fd) = io.get_fd(0) else { return false };
    if !std::io::IsTerminal::is_terminal(fd.as_ref()) { return false; }
    let handle = win::handle(fd);
    // The sleeping worker owns input while fg waits. Preserve queued text,
    // including characters delivered on Alt release, for the next prompt.
    for _ in 0..32 {
        let mut event = INPUT_RECORD::default();
        let mut count = 0;
        if unsafe { PeekConsoleInputW(handle, &mut event, 1, &mut count) } == 0 || count == 0 {
            break;
        }
        let mut suspend = false;
        if u32::from(event.EventType) == KEY_EVENT {
            let key = unsafe { event.Event.KeyEvent };
            let ch = unsafe { key.uChar.UnicodeChar };
            if key.bKeyDown != 0 {
                if ch == 26 {
                    suspend = true;
                } else if ch != 0 || !matches!(key.wVirtualKeyCode, 0x10..=0x12 | 0xa0..=0xa5) {
                    break;
                }
            } else if key.wVirtualKeyCode == 0x12 && ch != 0 {
                break;
            }
        }
        if unsafe { ReadConsoleInputW(handle, &mut event, 1, &mut count) } == 0 || count == 0 {
            break;
        }
        if suspend { return true; }
    }
    false
}

#[cfg(windows)]
pub(crate) fn write_console(fd: &Fd, data: &[u8]) -> Option<bool> {
    let text = std::str::from_utf8(data).ok()?;
    let h = win::handle(fd);
    win::mode(h)?;
    Some(win::write_wide(h, text))
}

#[cfg(unix)]
fn get_termios(fd: &Fd) -> Option<libc::termios> {
    use std::os::fd::AsRawFd;
    let mut mode = unsafe { std::mem::zeroed() };
    (unsafe { libc::tcgetattr(fd.as_raw_fd(), &mut mode) } == 0).then_some(mode)
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.restore();
    }
}

pub(crate) struct NoEcho {
    fd: Fd,
    #[cfg(windows)]
    mode: u32,
    #[cfg(unix)]
    mode: libc::termios,
}

pub(crate) fn suppress_echo(io: &Io, fd: usize) -> Option<NoEcho> {
    let fd = io.get_fd(fd)?.clone();
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{SetConsoleMode, ENABLE_ECHO_INPUT};
        let handle = win::handle(&fd);
        let mode = win::mode(handle)?;
        (unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) } != 0)
            .then_some(NoEcho { fd, mode })
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let raw = fd.as_raw_fd();
        let mode = get_termios(&fd)?;
        let mut quiet = mode;
        quiet.c_lflag &= !libc::ECHO;
        (unsafe { libc::tcsetattr(raw, libc::TCSANOW, &quiet) } == 0).then_some(NoEcho { fd, mode })
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleMode(win::handle(&self.fd), self.mode);
        }
        #[cfg(unix)]
        unsafe {
            use std::os::fd::AsRawFd;
            libc::tcsetattr(self.fd.as_raw_fd(), libc::TCSANOW, &self.mode);
        }
    }
}

#[cfg(windows)]
pub(super) mod win {
    use super::{Fd, Input, Io};
    use std::os::windows::io::AsRawHandle;
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Console::*;
    use windows_sys::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};

    pub(super) fn handle(fd: &Fd) -> HANDLE {
        fd.as_raw_handle()
    }

    pub(super) fn mode(h: HANDLE) -> Option<u32> {
        let mut mode = 0;
        (unsafe { GetConsoleMode(h, &mut mode) } != 0).then_some(mode)
    }

    pub(crate) struct Console {
        input: Fd,
        input_mode: u32,
        output: Option<(Fd, u32)>,
        error: Option<(Fd, u32)>,
        cursor: Option<CONSOLE_CURSOR_INFO>,
    }

    impl Console {
        pub fn new(io: &Io) -> Option<Self> {
            let input = io.get_fd(0)?.clone();
            let input_mode = mode(handle(&input))?;
            let save = |idx| {
                let fd = io.get_fd(idx)?.clone();
                let m = mode(handle(&fd))?;
                Some((fd, m))
            };
            let error = save(2);
            let cursor = error.as_ref().and_then(|(fd, _)| {
                let mut info = CONSOLE_CURSOR_INFO::default();
                (unsafe { GetConsoleCursorInfo(handle(fd), &mut info) } != 0).then_some(info)
            });
            Some(Self {
                input,
                input_mode,
                output: save(1),
                error,
                cursor,
            })
        }

        pub fn matches_input(&self, io: &Io) -> bool {
            io.get_fd(0).is_some_and(|f| Arc::ptr_eq(f, &self.input))
        }

        pub fn matches(&self, io: &Io) -> bool {
            self.matches_input(io)
                && self
                    .error
                    .as_ref()
                    .is_some_and(|(fd, _)| io.get_fd(2).is_some_and(|f| Arc::ptr_eq(f, fd)))
        }

        pub fn edit(&self) -> Option<Editing<'_>> {
            let (out, out_mode) = self.error.as_ref()?;
            let input = self.input_mode
                & !(ENABLE_LINE_INPUT
                    | ENABLE_ECHO_INPUT
                    | ENABLE_PROCESSED_INPUT
                    | ENABLE_VIRTUAL_TERMINAL_INPUT);
            let output = *out_mode
                | ENABLE_PROCESSED_OUTPUT
                | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                | ENABLE_WRAP_AT_EOL_OUTPUT
                | DISABLE_NEWLINE_AUTO_RETURN;
            let guard = Editing(self);
            unsafe {
                if SetConsoleMode(handle(&self.input), input | ENABLE_WINDOW_INPUT) == 0
                    || SetConsoleMode(handle(out), output) == 0
                {
                    return None;
                }
            }
            Some(guard)
        }

        pub fn restore(&self) {
            unsafe {
                SetConsoleMode(handle(&self.input), self.input_mode);
                if let Some((fd, mode)) = &self.output {
                    SetConsoleMode(handle(fd), *mode);
                }
                if let Some((fd, mode)) = &self.error {
                    SetConsoleMode(handle(fd), *mode);
                    if let Some(cursor) = &self.cursor {
                        SetConsoleCursorInfo(handle(fd), cursor);
                    }
                }
            }
        }

        pub fn cooked(&self) -> Input {
            let mut units = Vec::new();
            loop {
                let mut buf = [0u16; 256];
                let mut n = 0;
                let ok = unsafe {
                    ReadConsoleW(
                        handle(&self.input),
                        buf.as_mut_ptr().cast(),
                        buf.len() as u32,
                        &mut n,
                        std::ptr::null(),
                    )
                };
                if crate::proc::interactive_interrupt() {
                    return Input::Interrupt;
                }
                if crate::proc::has_pending_signal() {
                    return Input::Signal;
                }
                if ok == 0 || n == 0 {
                    return if units.is_empty() {
                        Input::Eof
                    } else {
                        Input::Line(String::from_utf16_lossy(&units))
                    };
                }
                units.extend_from_slice(&buf[..n as usize]);
                if units.first() == Some(&26) || units.as_slice() == [4, 13, 10] {
                    return Input::Eof;
                }
                if units.ends_with(&[10]) {
                    let line = String::from_utf16_lossy(&units).replace("\r\n", "\n");
                    return Input::Line(line);
                }
            }
        }

        pub fn input(&self) -> Event {
            use windows_sys::Win32::System::Threading::WaitForSingleObject;
            if crate::proc::interactive_interrupt() {
                return Event::Interrupt;
            }
            let h = handle(&self.input);
            let event = crate::proc::sig_event_handle();
            let ready = if event.is_null() {
                unsafe { WaitForSingleObject(h, INFINITE) }
            } else {
                unsafe { WaitForMultipleObjects(2, [event, h].as_ptr(), 0, INFINITE) }
            };
            if !event.is_null() && ready == WAIT_OBJECT_0 {
                return if crate::proc::interactive_interrupt() {
                    Event::Interrupt
                } else if crate::proc::peek_unignored_signal().is_some() {
                    Event::Signal
                } else {
                    Event::Other
                };
            }
            if ready != WAIT_OBJECT_0 + u32::from(!event.is_null()) {
                return Event::Eof;
            }
            let mut record = INPUT_RECORD::default();
            let mut n = 0;
            if unsafe { ReadConsoleInputW(h, &mut record, 1, &mut n) } == 0 || n == 0 {
                return Event::Eof;
            }
            match u32::from(record.EventType) {
                KEY_EVENT => {
                    let key = unsafe { record.Event.KeyEvent };
                    let unit = unsafe { key.uChar.UnicodeChar };
                    // ConHost can submit a Unicode character on the release
                    // of Alt, including surrogate halves sent by ConPTY.
                    if key.bKeyDown != 0 || (key.wVirtualKeyCode == 0x12 && unit != 0) {
                        Event::Key(key.wVirtualKeyCode, unit, key.wRepeatCount.max(1))
                    } else {
                        Event::Other
                    }
                }
                WINDOW_BUFFER_SIZE_EVENT => Event::Resize,
                _ => Event::Other,
            }
        }

        pub fn width(&self) -> usize {
            self.info()
                .map_or(80, |info| info.dwSize.X.clamp(2, 32767) as usize)
        }

        pub fn column(&self) -> usize {
            self.cursor_position().0
        }

        pub fn cursor_position(&self) -> (usize, usize) {
            self.info().map_or((0, 0), |info| (
                info.dwCursorPosition.X.max(0) as usize,
                info.dwCursorPosition.Y.max(0) as usize,
            ))
        }

        pub fn row_geometry(&self) -> (usize, usize, usize) {
            self.info().map_or((80, 0, 25), |info| (
                info.dwSize.X.clamp(2, 32767) as usize,
                info.dwCursorPosition.Y.max(0) as usize,
                info.dwSize.Y.max(1) as usize,
            ))
        }

        fn info(&self) -> Option<CONSOLE_SCREEN_BUFFER_INFO> {
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            let fd = &self.error.as_ref()?.0;
            (unsafe { GetConsoleScreenBufferInfo(handle(fd), &mut info) } != 0).then_some(info)
        }

        pub fn write(&self, text: &str) {
            let Some((fd, _)) = &self.error else { return };
            write_wide(handle(fd), text);
        }
    }

    pub(super) fn write_wide(h: HANDLE, text: &str) -> bool {
        let mut units = [0; 256];
        let mut len = 0;
        let flush = |units: &[u16]| {
            let mut n = 0;
            (unsafe {
                WriteConsoleW(
                    h,
                    units.as_ptr().cast(),
                    units.len() as u32,
                    &mut n,
                    std::ptr::null(),
                )
            } != 0)
                && n as usize == units.len()
        };
        for c in text.chars() {
            if len + c.len_utf16() > units.len() {
                if !flush(&units[..len]) {
                    return false;
                }
                len = 0;
            }
            len += c.encode_utf16(&mut units[len..]).len();
        }
        len == 0 || flush(&units[..len])
    }

    pub enum Event {
        Key(u16, u16, u16),
        Resize,
        Interrupt,
        Signal,
        Other,
        Eof,
    }

    pub struct Editing<'a>(&'a Console);

    impl Drop for Editing<'_> {
        fn drop(&mut self) {
            self.0.restore();
        }
    }
}
