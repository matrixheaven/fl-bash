use super::prompt::Prompt;
use crate::shell::{Fd, Io, Shell};

// Query the actual command descriptor, not the editor's cached handles.
// A console may have a scrollback buffer taller than its visible window.
#[cfg(windows)]
pub(crate) fn window_size(fd: &Fd) -> Option<(i64, i64)> {
    use windows_sys::Win32::System::Console::{GetConsoleScreenBufferInfo, CONSOLE_SCREEN_BUFFER_INFO};
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    if unsafe { GetConsoleScreenBufferInfo(win::handle(fd), &mut info) } == 0 { return None; }
    let w = info.srWindow;
    let rows = i64::from(w.Bottom) - i64::from(w.Top) + 1;
    let cols = i64::from(w.Right) - i64::from(w.Left) + 1;
    (rows > 0 && cols > 0).then_some((rows, cols))
}

#[cfg(unix)]
pub(crate) fn window_size(fd: &Fd) -> Option<(i64, i64)> {
    use std::os::fd::AsRawFd;
    let mut size = std::mem::MaybeUninit::<libc::winsize>::uninit();
    // The descriptor stays borrowed and TIOCGWINSZ initializes size on success.
    if unsafe { libc::ioctl(fd.as_raw_fd(), libc::TIOCGWINSZ, size.as_mut_ptr()) } != 0 { return None; }
    let w = unsafe { size.assume_init() };
    (w.ws_row > 0 && w.ws_col > 0).then_some((w.ws_row.into(), w.ws_col.into()))
}

pub(super) enum Input {
    Line(String),
    PreviewOnly,
    Interrupt,
    Signal,
    Eof,
}

pub(super) struct Terminal {
    #[cfg(windows)]
    console: Option<win::Console>,
    #[cfg(windows)]
    modern: super::modern::Session,
    #[cfg(windows)]
    kills: super::editor::KillRing,
    #[cfg(windows)]
    integration: Option<super::modern::Host>,
    #[cfg(unix)]
    termios: Option<(Fd, libc::termios)>,
}

impl Terminal {
    pub fn new(_io: &Io) -> Self {
        Self {
            #[cfg(windows)]
            console: win::Console::new(_io),
            #[cfg(windows)]
            modern: super::modern::Session::default(),
            #[cfg(windows)]
            kills: Default::default(),
            #[cfg(windows)]
            integration: None,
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

    pub fn command_start(&self, _io: &Io) {
        #[cfg(windows)]
        if let (Some(console), Some(host)) = (&self.console, self.integration) {
            if console.matches(_io) { console.mark(host.command_start()); }
        }
    }

    pub fn command_end(&mut self, _io: &Io, _sh: &Shell, _status: Option<i32>) {
        #[cfg(windows)]
        {
            if _status.is_some() { self.modern.after_command(&_sh.cwd); }
            if let (Some(console), Some(host)) = (&self.console, self.integration.take()) {
                if console.matches(_io) { console.mark(&host.command_end(_status)); }
            }
        }
    }

    pub fn read(&mut self, prompt: &Prompt, _continued: bool, _edit: bool, _sh: &mut Shell, io: &Io, initial: Option<&str>) -> Input {
        #[cfg(windows)]
        {
            self.integration = None;
            if let Some(console) = &self.console {
                if _edit && console.matches(io) {
                    let settings = super::modern::Settings::read(_sh);
                    if let Some(input) = super::editor::read(console, prompt, _sh, io, initial.unwrap_or_default(), true,
                        settings, Some(&mut self.modern), _continued, &mut self.kills)
                    {
                        self.integration = settings.integration;
                        return input;
                    }
                }
            }
        }
        // Cooked input cannot preload an editable buffer. Never auto-run it.
        if let Some(text) = initial {
            io.errf(format_args!("{text}\n"));
            return Input::PreviewOnly;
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
pub(crate) fn edited_read(sh: &mut Shell, io: &Io, fd: usize, prompt: &str, initial: &str, programmable: bool) -> Option<Result<String, i32>> {
    let mut input_io = io.clone();
    input_io.set_fd(0, io.get_fd(fd).cloned());
    let console = win::Console::new(&input_io)?;
    let prompt = Prompt { plain: prompt.to_owned(), styled: prompt.to_owned() };
    // Edited read gets a private ring. Silent read never enters the editor.
    Some(match super::editor::read(&console, &prompt, sh, &input_io, initial, programmable,
        Default::default(), None, false, &mut Default::default())? {
        Input::Line(s) => Ok(s),
        Input::Interrupt => {
            if crate::proc::in_interactive_session() { crate::proc::record_console_interrupt(); }
            Err(130)
        }
        Input::Signal => Err(128 + crate::proc::peek_unignored_signal().unwrap_or(2)),
        Input::Eof | Input::PreviewOnly => Err(1),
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
    use crate::interactive::keymap::META;
    use std::os::windows::io::AsRawHandle;
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Console::*;
    use windows_sys::Win32::System::Threading::{WaitForMultipleObjects};

    pub(in crate::interactive) fn handle(fd: &Fd) -> HANDLE {
        fd.as_raw_handle()
    }

    pub(super) fn mode(h: HANDLE) -> Option<u32> {
        let mut mode = 0;
        (unsafe { GetConsoleMode(h, &mut mode) } != 0).then_some(mode)
    }

    // The editor restores the original console mode before commands run.
    // A pipe or file has no console mode, so let the caller use ordinary stdout.
    pub(crate) fn write_vt(fd: &Fd, sequence: &str) -> Option<bool> {
        let h = handle(fd);
        let current = mode(h)?;
        let vt = current | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
        if current == vt {
            return Some(write_wide(h, sequence));
        }
        if unsafe { SetConsoleMode(h, vt) } == 0 {
            return Some(false);
        }
        let ok = write_wide(h, sequence);
        Some(unsafe { SetConsoleMode(h, current) } != 0 && ok)
    }

    pub(crate) struct Console {
        input: Fd,
        input_mode: u32,
        output: Option<(Fd, u32)>,
        error: Option<(Fd, u32)>,
        cursor: Option<CONSOLE_CURSOR_INFO>,
    }

    const WRITE_UNITS: usize = 256;

    pub struct HiddenCursor<'a>(&'a Console);

    impl Drop for HiddenCursor<'_> {
        fn drop(&mut self) {
            self.0.write("\x1b[?25h");
        }
    }

    impl Console {
        pub fn fits_one_write(text: &str) -> bool {
            // UTF-8 byte count is an upper bound on UTF-16 units.
            text.len() <= WRITE_UNITS
        }

        pub fn hide_cursor(&self) -> Option<HiddenCursor<'_>> {
            let fd = &self.error.as_ref()?.0;
            let mut info = CONSOLE_CURSOR_INFO::default();
            if unsafe { GetConsoleCursorInfo(handle(fd), &mut info) } == 0 || info.bVisible == 0 {
                return None;
            }
            self.write("\x1b[?25l");
            Some(HiddenCursor(self))
        }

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

        pub fn edit(&self, paste: bool) -> Option<Editing<'_>> {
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
            let mut guard = Editing { console: self, paste: false };
            unsafe {
                if SetConsoleMode(handle(&self.input), input | ENABLE_WINDOW_INPUT
                    | if paste { ENABLE_VIRTUAL_TERMINAL_INPUT } else { 0 }) == 0
                    || SetConsoleMode(handle(out), output) == 0
                {
                    return None;
                }
            }
            if paste {
                guard.paste = true;
                self.write("\x1b[?2004h");
            }
            Some(guard)
        }

        pub fn mark(&self, sequence: &str) {
            let Some((out, _)) = &self.error else { return; };
            write_vt(out, sequence);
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

        pub fn input(&self, wake: Option<HANDLE>, timeout: u32) -> Event {
            use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
            use windows_sys::Win32::System::Threading::WaitForSingleObject;
            if crate::proc::interactive_interrupt() {
                return Event::Interrupt;
            }
            let h = handle(&self.input);
            let signal = crate::proc::sig_event_handle();
            let mut handles = [h; 3];
            let mut n = 0;
            if !signal.is_null() {
                handles[n] = signal;
                n += 1;
            }
            handles[n] = h;
            let input_index = n;
            n += 1;
            if let Some(wake) = wake {
                handles[n] = wake;
                n += 1;
            }
            let ready = if n == 1 {
                unsafe { WaitForSingleObject(h, timeout) }
            } else {
                unsafe { WaitForMultipleObjects(n as u32, handles.as_ptr(), 0, timeout) }
            };
            if ready == WAIT_TIMEOUT { return Event::Timeout; }
            if !signal.is_null() && ready == WAIT_OBJECT_0 {
                return if crate::proc::interactive_interrupt() {
                    Event::Interrupt
                } else if crate::proc::peek_unignored_signal().is_some() {
                    Event::Signal
                } else {
                    Event::Other
                };
            }
            if ready == WAIT_OBJECT_0 + input_index as u32 + 1 && wake.is_some() {
                return Event::Wake;
            }
            if ready != WAIT_OBJECT_0 + input_index as u32 {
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
                        let mods = key.dwControlKeyState;
                        // AltGr produces printable text, not a Meta shortcut.
                        let vk = key.wVirtualKeyCode;
                        let alt = key.bKeyDown != 0 && mods & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED) != 0
                            && mods & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) == 0;
                        // Some hosts report only the virtual key for Alt+letter.
                        let letter = if unit == 0 && (0x41..=0x5a).contains(&vk) { vk } else { unit };
                        let repeat = key.wRepeatCount.max(1);
                        if vk == 0x09 && mods & SHIFT_PRESSED != 0 {
                            Event::Key(super::super::keymap::BACK_TAB, 9, repeat)
                        } else if alt && letter < 128 && (letter as u8).is_ascii_alphabetic() {
                            Event::Key(META, letter, repeat)
                        } else {
                            Event::Key(vk, unit, repeat)
                        }
                    } else {
                        Event::Other
                    }
                }
                WINDOW_BUFFER_SIZE_EVENT => Event::Resize,
                _ => Event::Other,
            }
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

        pub fn output_fds(&self) -> Option<(Fd, Option<Fd>)> {
            let err = self.error.as_ref()?.0.clone();
            let out = self.output.as_ref().map(|(fd, _)| fd.clone());
            Some((err, out))
        }

        pub fn geometry(&self) -> Option<Geometry> {
            let info = self.info()?;
            let size = info.dwSize;
            let pos = info.dwCursorPosition;
            if size.X < 2 || size.Y < 1 || !(0..size.X).contains(&pos.X) || !(0..size.Y).contains(&pos.Y) {
                return None;
            }
            Some(Geometry {
                width: size.X as usize, height: size.Y as usize,
                row: pos.Y as usize, col: pos.X as usize,
            })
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

    pub(in crate::interactive) fn write_wide(h: HANDLE, text: &str) -> bool {
        let mut units = [0; WRITE_UNITS];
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

    #[derive(Clone, Copy)]
    pub struct Geometry {
        pub width: usize,
        pub height: usize,
        pub row: usize,
        pub col: usize,
    }

    pub enum Event {
        Key(u16, u16, u16),
        Resize,
        Wake,
        Timeout,
        Interrupt,
        Signal,
        Other,
        Eof,
    }

    pub struct Editing<'a> {
        console: &'a Console,
        paste: bool,
    }

    impl Drop for Editing<'_> {
        fn drop(&mut self) {
            if self.paste { self.console.write("\x1b[?2004l"); }
            self.console.restore();
        }
    }
}
