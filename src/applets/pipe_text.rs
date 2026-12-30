//! Translate CRLF only at Windows text consumers. Never filter a producer.
use std::io::{self, Read};
thread_local! {
    static STRICT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub fn scoped<T>(strict: bool, run: impl FnOnce() -> T) -> T {
    let old = STRICT.replace(strict);
    let result = run();
    STRICT.set(old);
    result
}
pub fn active(file: &std::fs::File) -> bool {
    cfg!(windows) && !STRICT.get() && crate::shell::is_pipe(file)
}
pub struct Lines {
    file: std::fs::File,
    convert: bool,
    pending: bool,
}
impl Lines {
    pub fn new(file: std::fs::File, lf: bool) -> Self {
        Self {
            convert: lf && active(&file),
            file,
            pending: false,
        }
    }
}
impl Read for Lines {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.convert || buf.is_empty() {
            return self.file.read(buf);
        }
        loop {
            let start = usize::from(self.pending);
            if self.pending {
                buf[0] = b'\r';
            }
            let n = self.file.read(&mut buf[start..])?;
            self.pending = false;
            if n == 0 {
                return Ok(start);
            }
            let end = start + n;
            let Some(mut out) = memchr::memchr(b'\r', &buf[..end]) else {
                return Ok(end);
            };
            for i in out..end {
                if buf[i] == b'\r' {
                    if i + 1 == end {
                        self.pending = true;
                        break;
                    }
                    if buf[i + 1] == b'\n' {
                        continue;
                    }
                }
                buf[out] = buf[i];
                out += 1;
            }
            if out > 0 {
                return Ok(out);
            }
        }
    }
}
