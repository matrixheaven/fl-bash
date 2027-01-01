use super::*;

// ------------------------------------------------------------------ echo

pub(super) fn write_stdout(sh: &Shell, name: &str, io: &Io, out: &[u8]) -> i32 {
    if out.is_empty() || io.write(1, out) { return 0; }
    if io.fds[1].is_none() {
        sh.errf(io, format_args!("{}: write error: Bad file descriptor", name));
    }
    1
}

pub(super) fn echo(sh: &Shell, args: &[String], io: &Io) -> i32 {
    echo_impl(Some(sh), args, sh.opts.xpg_echo, io)
}


pub fn echo_bytes(args: &[String], init_esc: bool) -> Vec<u8> {
    let mut newline = true;
    let mut esc = init_esc;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.len() >= 2 && a.starts_with('-') && a[1..].chars().all(|c| matches!(c, 'n' | 'e' | 'E')) {
            for c in a[1..].chars() {
                match c {
                    'n' => newline = false,
                    'e' => esc = true,
                    _ => esc = false,
                }
            }
            i += 1;
        } else {
            break;
        }
    }
    let cap: usize = args[i..].iter().map(|a| a.len() + 1).sum();
    let mut out: Vec<u8> = Vec::with_capacity(cap);
    let mut stop = false;
    for (k, a) in args[i..].iter().enumerate() {
        if k > 0 {
            out.push(b' ');
        }
        if esc {
            let (bs, st) = interpret_escapes_bytes(a, 1, true);
            out.extend_from_slice(&bs);
            if st {
                stop = true;
                break;
            }
        } else {
            out.extend_from_slice(&crate::shell::decode_raw_bytes(a));
        }
    }
    if newline && !stop {
        out.push(b'\n');
    }
    out
}

fn echo_impl(sh: Option<&Shell>, args: &[String], init_esc: bool, io: &Io) -> i32 {
    let out = echo_bytes(args, init_esc);
    if let Some(s) = sh {
        write_stdout(s, "echo", io, &out)
    } else if out.is_empty() || io.write(1, &out) {
        0
    } else {
        1
    }
}

#[inline]
fn push_unicode_char(out: &mut Vec<u8>, c: char) {
    let mut tmp = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut tmp).as_bytes());
}

/// Decode one encoded shell character at `cs[*i]` into raw bytes, advancing `*i` past
/// a `RAW_BYTE_ESC + c` pair (emitting literal UTF-8 of `c`), an unescaped raw-byte sentinel
/// (`U+10FF80..=U+10FFFF` -> `0x80..=0xFF`), or any normal Unicode scalar.
#[inline]
fn push_encoded_char_at(cs: &[char], i: &mut usize, out: &mut Vec<u8>) {
    let c = cs[*i];
    if c == crate::shell::RAW_BYTE_ESC {
        if *i + 1 < cs.len() && (0x10FF7F..=0x10FFFF).contains(&(cs[*i + 1] as u32)) {
            push_unicode_char(out, cs[*i + 1]);
            *i += 2;
        } else {
            push_unicode_char(out, c);
            *i += 1;
        }
        return;
    }
    let u = c as u32;
    if (0x10FF80..=0x10FFFF).contains(&u) {
        out.push((u - crate::shell::RAW_BYTE_BASE) as u8);
    } else {
        push_unicode_char(out, c);
    }
    *i += 1;
}

/// Byte-accurate backslash escapes for `echo -e`, `printf %b`, and `${v@E}`.
/// `\xHH` and octal `\NNN` / `\0NNN` emit raw bytes; `\uXXXX` / `\UXXXXXXXX` emit UTF-8.
/// `oct_mode`: 0 = `$'...'`/`@E` (`\ddd`), 1 = `echo -e` (`\0ddd`), 2 = `printf %b` (`\0ddd` or `\ddd`).
pub fn interpret_escapes_bytes(s: &str, oct_mode: u8, allow_stop_c: bool) -> (Vec<u8>, bool) {
    interpret_escapes_bytes_locale(s, oct_mode, allow_stop_c, false)
}

pub fn interpret_escapes_bytes_locale(s: &str, oct_mode: u8, allow_stop_c: bool, c_locale: bool) -> (Vec<u8>, bool) {
    let cs: Vec<char> = s.chars().collect();
    let mut out: Vec<u8> = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c != '\\' || i + 1 >= cs.len() {
            push_encoded_char_at(&cs, &mut i, &mut out);
            continue;
        }
        let e = cs[i + 1];
        i += 2;
        match e {
            'n' => out.push(b'\n'),
            't' => out.push(b'\t'),
            'r' => out.push(b'\r'),
            'a' => out.push(0x07),
            'b' => out.push(0x08),
            'f' => out.push(0x0c),
            'v' => out.push(0x0b),
            'e' | 'E' => out.push(0x1b),
            '\\' => out.push(b'\\'),
            'c' if allow_stop_c => return (out, true),
            '0' if oct_mode >= 1 => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 3 && i < cs.len() && cs[i].is_digit(8) {
                    v = v * 8 + cs[i].to_digit(8).unwrap();
                    i += 1;
                    k += 1;
                }
                out.push((v & 0xff) as u8);
            }
            '0'..='7' if oct_mode != 1 => {
                let mut v = e.to_digit(8).unwrap();
                let mut k = 1;
                while k < 3 && i < cs.len() && cs[i].is_digit(8) {
                    v = v * 8 + cs[i].to_digit(8).unwrap();
                    i += 1;
                    k += 1;
                }
                out.push((v & 0xff) as u8);
            }
            'x' => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 2 && i < cs.len() && cs[i].is_ascii_hexdigit() {
                    v = v * 16 + cs[i].to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                if k == 0 {
                    out.extend_from_slice(b"\\x");
                } else {
                    out.push((v & 0xff) as u8);
                }
            }
            'u' | 'U' => {
                let max = if e == 'u' { 4 } else { 8 };
                let mut v = 0u32;
                let mut k = 0;
                while k < max && i < cs.len() && cs[i].is_ascii_hexdigit() {
                    v = v * 16 + cs[i].to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                if k == 0 {
                    out.push(b'\\');
                    push_unicode_char(&mut out, e);
                } else if c_locale && v >= 0x80 {
                    use std::fmt::Write as _;
                    let mut tmp = String::new();
                    if e == 'u' {
                        let _ = write!(tmp, "\\u{:04X}", v);
                    } else {
                        let _ = write!(tmp, "\\U{:08X}", v);
                    }
                    out.extend_from_slice(tmp.as_bytes());
                } else {
                    push_unicode_char(&mut out, char::from_u32(v).unwrap_or('?'));
                }
            }
            _ => {
                out.push(b'\\');
                i -= 1;
                push_encoded_char_at(&cs, &mut i, &mut out);
            }
        }
    }
    (out, false)
}

/// Backslash escapes for `${v@E}` using Bash ANSI-C `$'...'` rules (including `\"`, `\'`,
/// `\?`, `\cX`, and NUL truncation).
pub fn interpret_ansic_escapes(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out: Vec<u8> = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < cs.len() {
        if cs[i] != '\\' || i + 1 >= cs.len() {
            push_encoded_char_at(&cs, &mut i, &mut out);
            continue;
        }
        let e = cs[i + 1];
        i += 2;
        let byte_opt: Option<u8> = match e {
            'a' => Some(0x07),
            'b' => Some(0x08),
            'e' | 'E' => Some(0x1b),
            'f' => Some(0x0c),
            'n' => Some(b'\n'),
            'r' => Some(b'\r'),
            't' => Some(b'\t'),
            'v' => Some(0x0b),
            '\\' => Some(b'\\'),
            '\'' => Some(b'\''),
            '"' => Some(b'"'),
            '?' => Some(b'?'),
            'c' => {
                if i < cs.len() {
                    let ch = cs[i];
                    i += 1;
                    let b = if ch == '?' {
                        0x7f
                    } else if ch.is_ascii() {
                        (ch.to_ascii_uppercase() as u8) & 0x1f
                    } else {
                        (ch as u32 & 0x1f) as u8
                    };
                    Some(b)
                } else {
                    out.extend_from_slice(b"\\c");
                    None
                }
            }
            '0'..='7' => {
                let mut v = e.to_digit(8).unwrap();
                let mut k = 1;
                while k < 3 && i < cs.len() && cs[i].is_digit(8) {
                    v = v * 8 + cs[i].to_digit(8).unwrap();
                    i += 1;
                    k += 1;
                }
                Some((v & 0xff) as u8)
            }
            'x' => {
                let mut v = 0u32;
                let mut k = 0;
                while k < 2 && i < cs.len() && cs[i].is_ascii_hexdigit() {
                    v = v * 16 + cs[i].to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                if k == 0 {
                    out.extend_from_slice(b"\\x");
                    None
                } else {
                    Some((v & 0xff) as u8)
                }
            }
            'u' | 'U' => {
                let max = if e == 'u' { 4 } else { 8 };
                let mut v = 0u32;
                let mut k = 0;
                while k < max && i < cs.len() && cs[i].is_ascii_hexdigit() {
                    v = v * 16 + cs[i].to_digit(16).unwrap();
                    i += 1;
                    k += 1;
                }
                if k == 0 {
                    out.push(b'\\');
                    push_unicode_char(&mut out, e);
                } else if v == 0 {
                    break;
                } else {
                    push_unicode_char(&mut out, char::from_u32(v).unwrap_or('?'));
                }
                None
            }
            _ => {
                out.push(b'\\');
                i -= 1;
                push_encoded_char_at(&cs, &mut i, &mut out);
                None
            }
        };
        if let Some(b) = byte_opt {
            if b == 0 {
                break;
            }
            out.push(b);
        }
    }
    crate::shell::encode_raw_bytes(&out)
}

/// Parse and apply a POSIX symbolic mode string (`[ugoa]*([+-=][rwxXstugo]*)+`, comma-separated).
/// `empty_who_mask`: mask applied when `who` is omitted (e.g. `sh.umask` for `mkdir`, `0` for `umask`).
pub fn apply_symbolic_mode(cur: u32, spec: &str, empty_who_mask: u32, is_dir: bool) -> Result<u32, String> {
    if spec.is_empty() {
        return Err(format!("invalid mode: '{}'", spec));
    }
    let mut mode = cur;
    for clause in spec.split(',') {
        if clause.is_empty() {
            return Err(format!("invalid mode: '{}'", spec));
        }
        let bytes = clause.as_bytes();
        let mut i = 0;
        let mut who: u32 = 0;
        let mut who_explicit = false;
        while i < bytes.len() {
            match bytes[i] {
                b'u' => { who |= 0o700; who_explicit = true; i += 1; }
                b'g' => { who |= 0o070; who_explicit = true; i += 1; }
                b'o' => { who |= 0o007; who_explicit = true; i += 1; }
                b'a' => { who |= 0o777; who_explicit = true; i += 1; }
                _ => break,
            }
        }
        if !who_explicit {
            who = 0o777 & !empty_who_mask;
        }
        if i >= bytes.len() || !matches!(bytes[i], b'+' | b'-' | b'=') {
            return Err(format!("invalid mode: '{}'", spec));
        }
        while i < bytes.len() {
            let op = bytes[i];
            if !matches!(op, b'+' | b'-' | b'=') {
                return Err(format!("invalid mode: '{}'", spec));
            }
            i += 1;
            let mut perm: u32 = 0;
            let mut special: u32 = 0;
            while i < bytes.len() && !matches!(bytes[i], b'+' | b'-' | b'=') {
                match bytes[i] {
                    b'r' => perm |= 0o444,
                    b'w' => perm |= 0o222,
                    b'x' => perm |= 0o111,
                    b'X' => {
                        if is_dir || (mode & 0o111) != 0 {
                            perm |= 0o111;
                        }
                    }
                    b's' => {
                        if (who & 0o700) != 0 { special |= 0o4000; }
                        if (who & 0o070) != 0 { special |= 0o2000; }
                    }
                    b't' => {
                        if !who_explicit || (who & 0o007) != 0 {
                            special |= 0o1000;
                        }
                    }
                    b'u' => {
                        let bits = (mode >> 6) & 7;
                        perm |= (bits << 6) | (bits << 3) | bits;
                    }
                    b'g' => {
                        let bits = (mode >> 3) & 7;
                        perm |= (bits << 6) | (bits << 3) | bits;
                    }
                    b'o' => {
                        let bits = mode & 7;
                        perm |= (bits << 6) | (bits << 3) | bits;
                    }
                    _ => return Err(format!("invalid mode: '{}'", spec)),
                }
                i += 1;
            }
            let masked = (perm & who) | special;
            match op {
                b'+' => mode |= masked,
                b'-' => mode &= !masked,
                b'=' => {
                    let clear_special = if !who_explicit {
                        0o7000
                    } else {
                        let mut cs = 0;
                        if (who & 0o700) != 0 { cs |= 0o4000; }
                        if (who & 0o070) != 0 { cs |= 0o2000; }
                        if (who & 0o007) != 0 { cs |= 0o1000; }
                        cs
                    };
                    mode = (mode & !(who | clear_special)) | masked;
                }
                _ => unreachable!(),
            }
        }
    }
    Ok(mode)
}

#[inline(never)]
pub(super) fn umask_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut symbolic = false;
    let mut reusable = false;
    let mut operands: Vec<&str> = Vec::new();
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'S' => symbolic = true,
                    'p' => reusable = true,
                    _ => {
                        sh.errf(io, format_args!("umask: -{}: invalid option", c));
                        return 2;
                    }
                }
            }
        } else {
            operands.push(a.as_str());
        }
    }
    let fmt_sym = |m: u32| -> String {
        let fmt_perm = |bits: u32| -> String {
            let mut s = String::new();
            if bits & 4 != 0 { s.push('r'); }
            if bits & 2 != 0 { s.push('w'); }
            if bits & 1 != 0 { s.push('x'); }
            s
        };
        let inv = (!m) & 0o777;
        format!("u={},g={},o={}", fmt_perm((inv >> 6) & 7), fmt_perm((inv >> 3) & 7), fmt_perm(inv & 7))
    };
    if operands.is_empty() {
        let m = sh.umask & 0o777;
        if symbolic {
            let sym = fmt_sym(m);
            if reusable {
                io.outf(format_args!("umask -S {}\n", sym));
            } else {
                io.outf(format_args!("{}\n", sym));
            }
        } else if reusable {
            io.outf(format_args!("umask {:04o}\n", m));
        } else {
            io.outf(format_args!("{:04o}\n", m));
        }
        return 0;
    }
    let spec = operands[0];
    let new_mask = if !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_digit()) {
        if !spec.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            sh.err_kv2(io, "umask", &(spec), "octal number out of range");
            return 1;
        }
        match u32::from_str_radix(spec, 8) {
            Ok(v) if v <= 0o7777 => v & 0o777,
            _ => {
                sh.err_kv2(io, "umask", &(spec), "octal number out of range");
                return 1;
            }
        }
    } else {
        let cur_perm = (!sh.umask) & 0o777;
        match apply_symbolic_mode(cur_perm, spec, 0, false) {
            Ok(p) => (!p) & 0o777,
            Err(_) => {
                sh.err_kv2(io, "umask", &(spec), "invalid symbolic mode or octal mask");
                return 1;
            }
        }
    };
    sh.umask = new_mask;
    // subshells are threads: theirs stays on the thread (see umask.rs)
    if !cfg!(test) && sh.subshell == 0 {
        crate::umask::set_process_umask(new_mask);
    } else {
        crate::umask::set_thread(new_mask);
    }
    if symbolic {
        io.outf(format_args!("{}\n", fmt_sym(new_mask)));
    }
    0
}

#[inline(never)]
pub(super) fn ulimit_builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut hard = false;
    let mut soft = false;
    let mut show_all = false;
    let mut res_flag: Option<char> = None;
    let mut val_arg: Option<&str> = None;
    let mut done = false;
    for a in args {
        if !done && a == "--" {
            done = true;
            continue;
        }
        if !done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'H' => hard = true,
                    'S' => soft = true,
                    'a' => show_all = true,
                    'b' | 'c' | 'd' | 'e' | 'f' | 'i' | 'k' | 'l' | 'm' | 'n' | 'p' | 'P'
                    | 'q' | 'r' | 'R' | 's' | 't' | 'T' | 'u' | 'v' | 'w' | 'x' => {
                        res_flag = Some(c);
                    }
                    _ => {
                        sh.errf(io, format_args!("ulimit: -{}: invalid option", c));
                        return 2;
                    }
                }
            }
        } else {
            done = true;
            if val_arg.is_none() {
                val_arg = Some(a.as_str());
            }
        }
    }
    let flag = res_flag.unwrap_or('f');
    if let Some(v) = val_arg {
        if !matches!(v, "unlimited" | "soft" | "hard") && (v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit())) {
            sh.err_kv2(io, "ulimit", &(v), "invalid number");
            return 1;
        }
    }
    #[cfg(unix)]
    {
        fn unix_res(flag: char) -> Option<(libc::c_int, u64)> {
            // (RLIMIT_*, block_scale)
            match flag {
                'c' => Some((libc::RLIMIT_CORE as libc::c_int, 512)),
                'd' => Some((libc::RLIMIT_DATA as libc::c_int, 1024)),
                'f' => Some((libc::RLIMIT_FSIZE as libc::c_int, 512)),
                'n' => Some((libc::RLIMIT_NOFILE as libc::c_int, 1)),
                's' => Some((libc::RLIMIT_STACK as libc::c_int, 1024)),
                't' => Some((libc::RLIMIT_CPU as libc::c_int, 1)),
                'v' => Some((libc::RLIMIT_AS as libc::c_int, 1024)),
                #[cfg(target_os = "linux")]
                'l' => Some((libc::RLIMIT_MEMLOCK as libc::c_int, 1024)),
                #[cfg(target_os = "linux")]
                'u' => Some((libc::RLIMIT_NPROC as libc::c_int, 1)),
                _ => None,
            }
        }
        fn fmt_rlim(val: libc::rlim_t, scale: u64) -> String {
            if val == libc::RLIM_INFINITY {
                "unlimited".into()
            } else {
                ((val as u64) / scale).to_string()
            }
        }
        if let Some(v) = val_arg {
            let Some((res, scale)) = unix_res(flag) else {
                sh.errf(io, format_args!("ulimit: -{}: cannot modify limit: unsupported resource", flag));
                return 1;
            };
            let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if unsafe { libc::getrlimit(res as _, &mut rl) } != 0 {
                sh.errmsg(io, "ulimit: cannot get limit");
                return 1;
            }
            let target: libc::rlim_t = match v {
                "unlimited" => libc::RLIM_INFINITY,
                "soft" => rl.rlim_cur,
                "hard" => rl.rlim_max,
                _ => match v.parse::<u64>().ok().and_then(|n| n.checked_mul(scale)) {
                    Some(n) => n as libc::rlim_t,
                    None => {
                        sh.err_kv2(io, "ulimit", &(v), "limit out of range");
                        return 1;
                    }
                },
            };
            if !hard && !soft {
                rl.rlim_cur = target;
                rl.rlim_max = target;
            } else {
                if soft { rl.rlim_cur = target; }
                if hard { rl.rlim_max = target; }
            }
            if unsafe { libc::setrlimit(res as _, &rl) } != 0 {
                sh.errf(io, format_args!("ulimit: -{}: cannot modify limit: Operation not permitted", flag));
                return 1;
            }
            return 0;
        }
        let use_hard = hard && !soft;
        if show_all {
            for (label, f) in [
                ("core file size          (blocks, -c)", 'c'),
                ("data seg size           (kbytes, -d)", 'd'),
                ("file size               (blocks, -f)", 'f'),
                ("open files                      (-n)", 'n'),
                ("stack size              (kbytes, -s)", 's'),
                ("cpu time               (seconds, -t)", 't'),
                ("virtual memory          (kbytes, -v)", 'v'),
            ] {
                if let Some((res, scale)) = unix_res(f) {
                    let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                    if unsafe { libc::getrlimit(res as _, &mut rl) } == 0 {
                        let v = if use_hard { rl.rlim_max } else { rl.rlim_cur };
                        io.outf(format_args!("{} {}\n", label, fmt_rlim(v, scale)));
                    }
                }
            }
            return 0;
        }
        if let Some((res, scale)) = unix_res(flag) {
            let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if unsafe { libc::getrlimit(res as _, &mut rl) } == 0 {
                let v = if use_hard { rl.rlim_max } else { rl.rlim_cur };
                io.outf(format_args!("{}\n", fmt_rlim(v, scale)));
                return 0;
            }
        }
        io.out("unlimited\n");
        return 0;
    }
    #[cfg(not(unix))]
    {
        let _ = (hard, soft, flag);
        if val_arg.is_some() {
            sh.errmsg(io, "ulimit: modifying resource limits is not supported on this platform");
            return 1;
        }
        if show_all {
            io.out("file size               (blocks, -f) unlimited\nopen files                      (-n) unlimited\nstack size              (kbytes, -s) unlimited\n");
        } else {
            io.out("unlimited\n");
        }
        0
    }
}

// ---------------------------------------------------------------- printf

/// In-memory `printf` capture for pure command substitutions `$(printf fmt args...)` (no `-v`, no `%n`).
/// Returns `None` if `-v`, `%n`, or an invalid option is present (caller falls back to full subshell).
pub fn printf_capture(sh: &mut Shell, args: &[String], io: &Io) -> Option<(Vec<u8>, i32)> {
    let mut args = args;
    while let Some(a) = args.first().map(|s| s.as_str()) {
        if a == "--" {
            args = &args[1..];
            break;
        }
        if !a.starts_with('-') || a.len() == 1 {
            break;
        }
        return None;
    }
    if args.is_empty() {
        return None;
    }
    // `%n` mutates a shell variable; never run that on the parent shell.
    let fb = args[0].as_bytes();
    let mut p = 0;
    while p < fb.len() {
        if fb[p] == b'\\' {
            p += 2;
            continue;
        }
        if fb[p] == b'%' {
            p += 1;
            if p < fb.len() && fb[p] == b'%' {
                p += 1;
                continue;
            }
            while p < fb.len() && matches!(fb[p], b'-' | b'+' | b' ' | b'#' | b'0' | b'\'' | b'1'..=b'9' | b'.' | b'*' | b'h' | b'l' | b'L' | b'j' | b'z' | b't') {
                p += 1;
            }
            if p < fb.len() && fb[p] == b'(' {
                if let Some(rel) = fb[p..].iter().position(|&c| c == b')') {
                    p += rel + 1;
                }
            }
            if p < fb.len() && fb[p] == b'n' {
                return None;
            }
        }
        p += 1;
    }
    let (out, st, errs) = format_printf_bytes(sh, &args[0], &args[1..]);
    for e in errs {
        sh.err_kv(io, "printf", &(e));
    }
    Some((out, st))
}

struct FastPrintfBuf<'a> {
    stack: &'a mut [u8; 256],
    len: usize,
    spill: Option<Vec<u8>>,
}

impl<'a> FastPrintfBuf<'a> {
    #[inline]
    pub(super) fn new(stack: &'a mut [u8; 256]) -> Self {
        Self { stack, len: 0, spill: None }
    }

    #[cold]
    #[inline(never)]
    fn spill_grow(&mut self, extra: usize) -> &mut Vec<u8> {
        let len = self.len;
        let stack = &self.stack[..len];
        self.spill.get_or_insert_with(|| {
            let mut v = Vec::with_capacity((len + extra).max(512));
            v.extend_from_slice(stack);
            v
        })
    }

    #[inline]
    pub(super) fn push(&mut self, b: u8) {
        if let Some(ref mut v) = self.spill {
            v.push(b);
        } else if self.len < self.stack.len() {
            self.stack[self.len] = b;
            self.len += 1;
        } else {
            self.spill_grow(1).push(b);
        }
    }

    #[inline]
    pub(super) fn extend_from_slice(&mut self, s: &[u8]) {
        if let Some(ref mut v) = self.spill {
            v.extend_from_slice(s);
        } else if self.len + s.len() <= self.stack.len() {
            self.stack[self.len..self.len + s.len()].copy_from_slice(s);
            self.len += s.len();
        } else {
            self.spill_grow(s.len()).extend_from_slice(s);
        }
    }

    #[inline]
    fn push_repeat(&mut self, n: usize, b: u8) {
        if n == 0 {
            return;
        }
        if let Some(ref mut v) = self.spill {
            v.resize(v.len() + n, b);
        } else if self.len + n <= self.stack.len() {
            self.stack[self.len..self.len + n].fill(b);
            self.len += n;
        } else {
            let v = self.spill_grow(n);
            v.resize(v.len() + n, b);
        }
    }

    #[inline]
    pub(super) fn as_slice(&self) -> &[u8] {
        match &self.spill {
            Some(v) => v.as_slice(),
            None => &self.stack[..self.len],
        }
    }

    fn into_vec(self) -> Vec<u8> {
        match self.spill {
            Some(v) => v,
            None => self.stack[..self.len].to_vec(),
        }
    }
}

/// Zero-allocation, zero-TLS fast path for `printf -v VAR FMT args...` on plain ASCII formats and scalar vars.
/// Returns `true` if handled completely (status 0), `false` to fall back to general `printf_builtin`.
pub fn printf_v_fast(sh: &mut Shell, var: &str, fmt: &str, args: &[&str]) -> bool {
    if var.is_empty() || var.contains('[') || !crate::parser::is_name(var) {
        return false;
    }
    if var.len() >= 4
        && matches!(var.as_bytes()[0], b'B' | b'F' | b'O' | b'P' | b'R' | b'S')
        && matches!(
            var,
            "PATH" | "PIPESTATUS" | "RANDOM" | "OPTIND" | "SECONDS" | "SHELLOPTS" | "BASHOPTS" | "FUNCNEST"
        )
    {
        return false;
    }
    let mut stack = [0u8; 256];
    let mut out = FastPrintfBuf::new(&mut stack);
    if !try_format_printf_fast_into(fmt, args, &mut out) {
        return false;
    }
    let bytes = out.as_slice();
    if memchr::memchr(0, bytes).is_some() {
        return false;
    }
    let Ok(s_utf8) = std::str::from_utf8(bytes) else {
        return false;
    };
    if !sh.has_nref {
        let allexport = sh.opts.allexport;
        if let Some(v) = sh.lookup_mut_raw(var) {
            if !v.readonly && !v.integer && v.case == 0 {
                match &mut v.val {
                    Value::Str(dst) => {
                        dst.clear();
                        dst.push_str(s_utf8);
                        v.unset = false;
                        v.exported |= allexport;
                        return true;
                    }
                    Value::Int(_) => {
                        v.val = Value::Str(s_utf8.to_owned());
                        v.unset = false;
                        v.exported |= allexport;
                        return true;
                    }
                    _ => return false,
                }
            }
            return false;
        }
        return sh.set_var(var, s_utf8.to_owned()).is_ok();
    }
    false
}

pub(super) fn printf_builtin(sh: &mut Shell, args: &[String], io: &Io) -> R<i32> {
    let mut args = args;
    let mut var: Option<&str> = None;
    while let Some(a) = args.first().map(|s| s.as_str()) {
        if a == "--" {
            args = &args[1..];
            break;
        }
        if !a.starts_with('-') || a.len() == 1 {
            break;
        }
        if a == "-v" {
            if args.len() < 2 {
                sh.errmsg(io, "printf: -v: option requires an argument");
                sh.errmsg(io, "printf: usage: printf [-v var] format [arguments]");
                return Ok(2);
            }
            var = Some(args[1].as_str());
            args = &args[2..];
        } else if let Some(rest) = a.strip_prefix("-v") {
            var = Some(rest);
            args = &args[1..];
        } else {
            let bad = a.chars().nth(1).unwrap_or('?');
            sh.errf(io, format_args!("printf: -{}: invalid option", bad));
            sh.errmsg(io, "printf: usage: printf [-v var] format [arguments]");
            return Ok(2);
        }
    }
    if args.is_empty() {
        sh.errmsg(io, "printf: usage: printf [-v var] format [arguments]");
        return Ok(2);
    }
    if let Some(vname) = var {
        if args.len() <= 17 {
            let mut refs = [""; 16];
            for (i, a) in args[1..].iter().enumerate() {
                refs[i] = a.as_str();
            }
            if printf_v_fast(sh, vname, &args[0], &refs[..args.len() - 1]) {
                return Ok(0);
            }
        }
    }
    let (out, st, errs) = format_printf_bytes(sh, &args[0], &args[1..]);
    for e in errs {
        sh.err_kv(io, "printf", &(e));
    }
    match var {
        Some(v) => {
            // Bash stores C strings in variables: truncate formatted output at first NUL.
            let truncated = out.split(|&b| b == 0).next().unwrap_or_default();
            let out_str = crate::shell::encode_raw_bytes(truncated);
            // `printf -v 'a[SUB]'`: SUB is evaluated like an assignment's; an error fails the
            // command instead of writing to element 0 or using the raw text as a key
            let r = match sh.elem_target(v, io)? {
                Ok(crate::expand::ElemTarget::Var(n)) => sh.set_var(&n, out_str),
                Ok(crate::expand::ElemTarget::Elem(n, k, i)) => sh.set_elem(&n, &k, i, out_str),
                Ok(crate::expand::ElemTarget::All) => Err(format!("{}: bad array subscript", v)),
                Err(crate::expand::TargetErr::BadSub) => return Ok(1),
                Err(crate::expand::TargetErr::Invalid) => {
                    sh.errf(io, format_args!("printf: `{}': not a valid identifier", v));
                    return Ok(2);
                }
            };
            if let Err(e) = r {
                sh.errmsg(io, &e);
                if crate::arith::is_expr_err(&e) {
                    return Err(Flow::IntArith(1));
                }
                return Ok(1);
            }
        }
        None => return Ok(st | write_stdout(sh, "printf", io, &out)),
    }
    Ok(st)
}

#[cold]
#[inline(never)]
fn printf_is_comma_dec(sh: &Shell) -> bool {
    for k in ["LC_ALL", "LC_NUMERIC", "LANG"] {
        if let Some(v) = sh.lookup(k) {
            if !v.unset {
                if let Value::Str(s) = &v.val {
                    if !s.is_empty() {
                        return crate::runtime::locale::is_comma_decimal_locale(Some(s.as_str()));
                    }
                }
            }
        }
    }
    false
}

#[cold]
#[inline(never)]
fn printf_is_c_locale(sh: &Shell) -> bool {
    for k in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Some(v) = sh.lookup(k) {
            if !v.unset {
                if let Value::Str(s) = &v.val {
                    if !s.is_empty() {
                        return crate::runtime::locale::is_c_locale_val(Some(s.as_str()));
                    }
                } else if let Some(s) = v.scalar() {
                    if !s.is_empty() {
                        return crate::runtime::locale::is_c_locale_val(Some(s.as_str()));
                    }
                }
            }
        }
    }
    false
}

fn char_const_val(a: &str, sh: &Shell, c_locale: &mut Option<bool>) -> Option<u64> {
    let rest = a.strip_prefix('\'').or_else(|| a.strip_prefix('"'))?;
    let is_c = *c_locale.get_or_insert_with(|| printf_is_c_locale(sh));
    if is_c {
        let raw = crate::shell::decode_raw_bytes(rest);
        Some(raw.first().copied().unwrap_or(0) as u64)
    } else {
        let mut it = rest.chars();
        let val = match it.next() {
            None => 0u64,
            Some(c) if c == crate::shell::RAW_BYTE_ESC => match it.next() {
                Some(nx) if (0x10FF7F..=0x10FFFF).contains(&(nx as u32)) => nx as u32 as u64,
                _ => c as u32 as u64,
            },
            Some(c) if (0x10FF80..=0x10FFFF).contains(&(c as u32)) => {
                (c as u32 - crate::shell::RAW_BYTE_BASE) as u64
            }
            Some(c) => c as u32 as u64,
        };
        Some(val)
    }
}

/// Core integer prefix scanner matching C `strtoimax(..., 0)` / `strtoumax(..., 0)`.
/// Returns `(neg, magnitude, overflow, base, leftover, had_digits)`.
fn scan_c_int(t: &str) -> (bool, u128, bool, u32, &str, bool) {
    let (neg, body) = if let Some(b) = t.strip_prefix('-') {
        (true, b)
    } else if let Some(b) = t.strip_prefix('+') {
        (false, b)
    } else {
        (false, t)
    };
    let (base, digits_src) = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        if h.as_bytes().first().is_some_and(|b| b.is_ascii_hexdigit()) {
            (16u32, h)
        } else {
            // "0x..." with non-hex after 'x': strtol parses "0" with leftover "x..."
            (10u32, body)
        }
    } else if body.starts_with('0') {
        (8u32, body)
    } else {
        (10u32, body)
    };
    let mut mag: u128 = 0;
    let mut overflow = false;
    let mut consumed = 0usize;
    for (idx, ch) in digits_src.char_indices() {
        let Some(d) = ch.to_digit(base) else { break };
        consumed = idx + ch.len_utf8();
        match mag.checked_mul(base as u128).and_then(|v| v.checked_add(d as u128)) {
            Some(v) => mag = v,
            None => {
                mag = u128::MAX;
                overflow = true;
            }
        }
    }
    let leftover = &digits_src[consumed..];
    (neg, mag, overflow, base, leftover, consumed > 0)
}

fn parse_int_arg(a: &str, sh: &Shell, c_locale: &mut Option<bool>, errs: &mut Vec<String>) -> (i64, bool) {
    if let Some(v) = char_const_val(a, sh, c_locale) {
        return (v as i64, true);
    }
    let t = a.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() {
        errs.push(format!("{}: invalid number", a));
        return (0, false);
    }
    let (neg, mag, overflow, base, leftover, had_digits) = scan_c_int(t);
    if !had_digits {
        errs.push(format!("{}: invalid number", a));
        return (0, false);
    }
    let (val, out_of_range) = if !neg {
        if overflow || mag > i64::MAX as u128 {
            (i64::MAX, true)
        } else {
            (mag as i64, false)
        }
    } else {
        let min_mag = (i64::MAX as u128) + 1;
        if overflow || mag > min_mag {
            (i64::MIN, true)
        } else if mag == min_mag {
            (i64::MIN, false)
        } else {
            (-(mag as i64), false)
        }
    };
    if !leftover.is_empty() {
        let msg = match base {
            8 => format!("{}: invalid octal number", a),
            16 => format!("{}: invalid hex number", a),
            _ => format!("{}: invalid number", a),
        };
        errs.push(msg);
        return (val, false);
    }
    if out_of_range {
        errs.push(format!("warning: {}: Numerical result out of range", a));
    }
    (val, !out_of_range)
}

fn parse_uint_arg(a: &str, sh: &Shell, c_locale: &mut Option<bool>, errs: &mut Vec<String>) -> (u64, bool) {
    if let Some(v) = char_const_val(a, sh, c_locale) {
        return (v, true);
    }
    let t = a.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() {
        errs.push(format!("{}: invalid number", a));
        return (0, false);
    }
    let (neg, mag, overflow, base, leftover, had_digits) = scan_c_int(t);
    if !had_digits {
        errs.push(format!("{}: invalid number", a));
        return (0, false);
    }
    let (val, out_of_range) = if overflow || mag > u64::MAX as u128 {
        (u64::MAX, true)
    } else if neg {
        ((mag as u64).wrapping_neg(), false)
    } else {
        (mag as u64, false)
    };
    if !leftover.is_empty() {
        let msg = match base {
            8 => format!("{}: invalid octal number", a),
            16 => format!("{}: invalid hex number", a),
            _ => format!("{}: invalid number", a),
        };
        errs.push(msg);
        return (val, false);
    }
    if out_of_range {
        errs.push(format!("warning: {}: Numerical result out of range", a));
    }
    (val, !out_of_range)
}


fn parse_hex_float_prefix_dec(s: &str, dec_byte: u8) -> Option<(f64, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut neg = false;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        neg = b[i] == b'-';
        i += 1;
    }
    if i + 2 > b.len() || b[i] != b'0' || !matches!(b[i + 1], b'x' | b'X') {
        return None;
    }
    i += 2;
    let mut sig: u64 = 0;
    let mut bits_used: u32 = 0;
    let mut extra_exp: i64 = 0;
    let mut any_digit = false;
    let mut sticky = false;
    let mut push_nibble = |d: u8, is_frac: bool| {
        if sig == 0 && d == 0 {
            if is_frac {
                extra_exp -= 4;
            }
            return;
        }
        if bits_used <= 56 {
            sig = (sig << 4) | (d as u64);
            bits_used += 4;
            if is_frac {
                extra_exp -= 4;
            }
        } else {
            if d != 0 {
                sticky = true;
            }
            if !is_frac {
                extra_exp += 4;
            }
        }
    };
    while i < b.len() && b[i].is_ascii_hexdigit() {
        any_digit = true;
        let d = (b[i] as char).to_digit(16).unwrap() as u8;
        push_nibble(d, false);
        i += 1;
    }
    if i < b.len() && b[i] == dec_byte {
        i += 1;
        while i < b.len() && b[i].is_ascii_hexdigit() {
            any_digit = true;
            let d = (b[i] as char).to_digit(16).unwrap() as u8;
            push_nibble(d, true);
            i += 1;
        }
    }
    if !any_digit {
        return None;
    }
    let mut p_exp: i64 = 0;
    if i < b.len() && matches!(b[i], b'p' | b'P') {
        let save = i;
        i += 1;
        let mut eneg = false;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            eneg = b[i] == b'-';
            i += 1;
        }
        let estart = i;
        while i < b.len() && b[i].is_ascii_digit() {
            p_exp = p_exp.saturating_mul(10).saturating_add((b[i] - b'0') as i64);
            i += 1;
        }
        if i == estart {
            i = save;
            p_exp = 0;
        } else if eneg {
            p_exp = -p_exp;
        }
    }
    let mut val = if sig == 0 {
        0.0f64
    } else {
        let mut v = sig as f64;
        if sticky {
            v += 0.5;
        }
        let mut exp = p_exp.saturating_add(extra_exp);
        if exp > 2048 {
            f64::INFINITY
        } else if exp < -2048 {
            0.0
        } else {
            while exp > 1000 {
                v *= 2.0f64.powi(1000);
                exp -= 1000;
            }
            while exp < -1000 {
                v *= 2.0f64.powi(-1000);
                exp += 1000;
            }
            v * 2.0f64.powi(exp as i32)
        }
    };
    if neg {
        val = -val;
    }
    Some((val, i))
}

/// Scan longest valid C `strtod` floating-point prefix. Returns `(value, bytes_consumed)`.
fn scan_c_float_prefix_dec(s: &str, dec_byte: u8) -> Option<(f64, usize)> {
    if let Some(res) = parse_hex_float_prefix_dec(s, dec_byte) {
        return Some(res);
    }
    let b = s.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let rem = &s[i..];
    let lower_head: String = rem.chars().take(8).map(|c| c.to_ascii_lowercase()).collect();
    if lower_head.starts_with("infinity") {
        let end = i + 8;
        return s[..end].parse::<f64>().ok().map(|v| (v, end));
    }
    if lower_head.starts_with("inf") {
        let end = i + 3;
        return s[..end].parse::<f64>().ok().map(|v| (v, end));
    }
    if lower_head.starts_with("nan") {
        let mut end = i + 3;
        if end < b.len() && b[end] == b'(' {
            let mut k = end + 1;
            while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_') {
                k += 1;
            }
            if k < b.len() && b[k] == b')' {
                end = k + 1;
            }
        }
        let v = if s.starts_with('-') { -f64::NAN } else { f64::NAN };
        return Some((v, end));
    }
    let dstart = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i > dstart;
    let mut frac_digits = false;
    if i < b.len() && b[i] == dec_byte {
        i += 1;
        let fstart = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i > fstart;
    }
    if !int_digits && !frac_digits {
        return None;
    }
    if i < b.len() && matches!(b[i], b'e' | b'E') {
        let save = i;
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let estart = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == estart {
            i = save;
        }
    }
    let val = if dec_byte == b'.' {
        s[..i].parse::<f64>().ok()?
    } else {
        let norm = s[..i].replace(dec_byte as char, ".");
        norm.parse::<f64>().ok()?
    };
    Some((val, i))
}

fn try_format_exact_dec_f(a: &str, prec: usize, alt: bool, comma_dec: bool) -> Option<(bool, String)> {
    let t = a.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = t.strip_prefix('+') {
        (false, r)
    } else {
        (false, t)
    };
    if rest.is_empty() {
        return None;
    }
    let dec_ch = if comma_dec { ',' } else { '.' };
    let (int_s, frac_s) = match rest.split_once(dec_ch) {
        Some((i, f)) => (i, f),
        None => (rest, ""),
    };
    if int_s.is_empty() && frac_s.is_empty() {
        return None;
    }
    if !int_s.bytes().all(|b| b.is_ascii_digit()) || !frac_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let int_trimmed = int_s.trim_start_matches('0');
    let int_val: u64 = if int_trimmed.is_empty() {
        0
    } else {
        int_trimmed.parse::<u64>().ok()?
    };
    let frac_trimmed = frac_s.trim_end_matches('0');
    // Only engage above f64 exact-integer precision (2^53) where x86_64 80-bit long double
    // stays exact up to u64::MAX (~19-20 decimal digits).
    if int_val < (1u64 << 53) || (int_val == (1u64 << 53) && frac_trimmed.is_empty()) {
        return None;
    }
    if !frac_trimmed.is_empty() && int_trimmed.len() + frac_trimmed.len() > 19 {
        return None;
    }
    let fb = frac_s.as_bytes();
    let mut carry = false;
    let mut kept: Vec<u8> = Vec::with_capacity(prec);
    if prec < fb.len() {
        kept.extend_from_slice(&fb[..prec]);
        let next_d = fb[prec] - b'0';
        let rest_nz = fb[prec + 1..].iter().any(|&b| b != b'0');
        let last_odd = if prec > 0 {
            ((kept[prec - 1] - b'0') & 1) == 1
        } else {
            (int_val & 1) == 1
        };
        if next_d > 5 || (next_d == 5 && (rest_nz || last_odd)) {
            carry = true;
            for d in kept.iter_mut().rev() {
                if *d < b'9' {
                    *d += 1;
                    carry = false;
                    break;
                } else {
                    *d = b'0';
                }
            }
        }
    } else {
        kept.extend_from_slice(fb);
        kept.resize(prec, b'0');
    }
    let iv = if carry { int_val.checked_add(1)? } else { int_val };
    let mut s = iv.to_string();
    if prec > 0 {
        s.push('.');
        s.push_str(std::str::from_utf8(&kept).ok()?);
    } else if alt {
        s.push('.');
    }
    Some((neg, s))
}

fn parse_float_arg(a: &str, sh: &Shell, c_locale: &mut Option<bool>, comma_dec: bool, errs: &mut Vec<String>) -> (f64, bool) {
    if let Some(v) = char_const_val(a, sh, c_locale) {
        return (v as f64, true);
    }
    let t = a.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() {
        errs.push(format!("{}: invalid number", a));
        return (0.0, false);
    }
    match scan_c_float_prefix_dec(t, if comma_dec { b',' } else { b'.' }) {
        Some((v, n)) if n == t.len() => (v, true),
        Some((v, _)) => {
            errs.push(format!("{}: invalid number", a));
            (v, false)
        }
        None => {
            errs.push(format!("{}: invalid number", a));
            (0.0, false)
        }
    }
}

pub use fsh_runtime::numbers::{c_exp, c_general, c_hex_float};


pub fn shell_quote(s: &str) -> String {
    shell_quote_locale(s, false)
}

pub fn shell_quote_locale(s: &str, c_locale: bool) -> String {
    if s.is_empty() {
        return "''".into();
    }
    if c_locale {
        let raw = crate::shell::decode_raw_bytes(s);
        if raw.iter().any(|&b| b < 0x20 || b >= 0x7f) {
            use std::fmt::Write as _;
            let mut o = String::from("$'");
            for &b in raw.iter() {
                match b {
                    b'\n' => o.push_str("\\n"),
                    b'\t' => o.push_str("\\t"),
                    b'\r' => o.push_str("\\r"),
                    0x1b => o.push_str("\\E"),
                    0x07 => o.push_str("\\a"),
                    0x08 => o.push_str("\\b"),
                    0x0c => o.push_str("\\f"),
                    0x0b => o.push_str("\\v"),
                    b'\\' => o.push_str("\\\\"),
                    b'\'' => o.push_str("\\'"),
                    b if b < 0x20 || b >= 0x7f => {
                        let _ = write!(o, "\\{:03o}", b);
                    }
                    b => o.push(b as char),
                }
            }
            o.push('\'');
            return o;
        }
    }
    if s.chars().any(|c| c.is_control()) {
        return crate::expand::quote_q(s);
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:,+@%^".contains(c) || (!c.is_ascii() && !c.is_control());
    if s.chars().all(plain) {
        return s.to_string();
    }
    let mut o = String::new();
    for c in s.chars() {
        if plain(c) {
            o.push(c);
        } else {
            o.push('\\');
            o.push(c);
        }
    }
    o
}

/// Single-pass ASCII fast path for `printf`: handles plain literals, `\n`/`\t`/`\r`/`\\`, `%%`,
/// `%[-][width][.prec]s`, `%[-][width]c`, `%[-+ 0][width][.prec][diu]`, and `%[-#0][width][.prec][xXo]`
/// with plain decimal arguments. Returns `false` to fall back to the full general `format_printf_bytes`.
fn try_format_printf_fast_into(fmt: &str, args: &[&str], out: &mut FastPrintfBuf<'_>) -> bool {
    if !fmt.is_ascii() {
        return false;
    }
    let fb = fmt.as_bytes();
    let mut ai = 0usize;
    loop {
        let start_ai = ai;
        let mut has_spec = false;
        let mut i = 0usize;
        while i < fb.len() {
            let b = fb[i];
            if b == b'\\' {
                i += 1;
                if i >= fb.len() {
                    return false;
                }
                let esc = match fb[i] {
                    b'n' => b'\n',
                    b't' => b'\t',
                    b'r' => b'\r',
                    b'\\' => b'\\',
                    _ => return false,
                };
                out.push(esc);
                i += 1;
                continue;
            }
            if b != b'%' {
                let st = i;
                i += 1;
                while i < fb.len() && fb[i] != b'%' && fb[i] != b'\\' {
                    i += 1;
                }
                out.extend_from_slice(&fb[st..i]);
                continue;
            }
            i += 1;
            if i >= fb.len() {
                return false;
            }
            if fb[i] == b'%' {
                out.push(b'%');
                i += 1;
                continue;
            }
            let (mut left, mut plus, mut space, mut zero, mut alt) = (false, false, false, false, false);
            while i < fb.len() && matches!(fb[i], b'-' | b'+' | b' ' | b'0' | b'#') {
                match fb[i] {
                    b'-' => left = true,
                    b'+' => plus = true,
                    b' ' => space = true,
                    b'0' => zero = true,
                    _ => alt = true,
                }
                i += 1;
            }
            let ws = i;
            let mut width = 0usize;
            while i < fb.len() && fb[i].is_ascii_digit() {
                width = width * 10 + (fb[i] - b'0') as usize;
                i += 1;
            }
            if i - ws > 4 {
                return false;
            }
            let mut prec: Option<usize> = None;
            if i < fb.len() && fb[i] == b'.' {
                i += 1;
                let ps = i;
                let mut pv = 0usize;
                while i < fb.len() && fb[i].is_ascii_digit() {
                    pv = pv * 10 + (fb[i] - b'0') as usize;
                    i += 1;
                }
                if i - ps > 4 {
                    return false;
                }
                if i < fb.len() && fb[i] == b'*' {
                    return false;
                }
                prec = Some(pv);
            }
            if i >= fb.len() {
                return false;
            }
            let conv = fb[i];
            i += 1;
            has_spec = true;
            let arg = args.get(ai).copied();
            ai += 1;
            match conv {
                b's' => {
                    if zero || plus || space || alt {
                        return false;
                    }
                    let s = arg.unwrap_or("");
                    if !s.is_ascii() {
                        return false;
                    }
                    let sb = match prec {
                        Some(p) => &s.as_bytes()[..s.len().min(p)],
                        None => s.as_bytes(),
                    };
                    let pad = width.saturating_sub(sb.len());
                    if !left {
                        out.push_repeat(pad, b' ');
                    }
                    out.extend_from_slice(sb);
                    if left {
                        out.push_repeat(pad, b' ');
                    }
                }
                b'c' => {
                    if zero || plus || space || alt || prec.is_some() {
                        return false;
                    }
                    let s = arg.unwrap_or("");
                    if s.is_empty() || !s.is_ascii() {
                        return false;
                    }
                    let pad = width.saturating_sub(1);
                    if !left {
                        out.push_repeat(pad, b' ');
                    }
                    out.push(s.as_bytes()[0]);
                    if left {
                        out.push_repeat(pad, b' ');
                    }
                }
                b'd' | b'i' | b'u' => {
                    if alt {
                        return false;
                    }
                    let s = arg.unwrap_or("0");
                    if s.is_empty() {
                        return false;
                    }
                    let sb = s.as_bytes();
                    let (neg, mut digs) = if sb[0] == b'-' {
                        if conv == b'u' {
                            return false;
                        }
                        (true, &sb[1..])
                    } else {
                        (false, sb)
                    };
                    // Reject -0, leading zeros (octal), whitespace, +, hex, or >18 digits -> general path.
                    if digs.is_empty()
                        || digs.len() > 18
                        || (neg && digs == b"0")
                        || (digs.len() > 1 && digs[0] == b'0')
                        || !digs.iter().all(|b| b.is_ascii_digit())
                    {
                        return false;
                    }
                    if prec == Some(0) && digs == b"0" {
                        digs = b"";
                    }
                    let prec_zeros = prec.map_or(0, |p| p.saturating_sub(digs.len()));
                    let sign: Option<u8> = if neg {
                        Some(b'-')
                    } else if conv != b'u' && plus {
                        Some(b'+')
                    } else if conv != b'u' && space {
                        Some(b' ')
                    } else {
                        None
                    };
                    let body_len = usize::from(sign.is_some()) + prec_zeros + digs.len();
                    let pad = width.saturating_sub(body_len);
                    let zero_pad = zero && !left && prec.is_none();
                    if !left && !zero_pad {
                        out.push_repeat(pad, b' ');
                    }
                    if let Some(sg) = sign {
                        out.push(sg);
                    }
                    if zero_pad {
                        out.push_repeat(pad, b'0');
                    }
                    out.push_repeat(prec_zeros, b'0');
                    out.extend_from_slice(digs);
                    if left {
                        out.push_repeat(pad, b' ');
                    }
                }
                b'x' | b'X' | b'o' => {
                    if plus || space {
                        return false;
                    }
                    let s = arg.unwrap_or("0");
                    let sb = s.as_bytes();
                    if sb.is_empty()
                        || sb.len() > 18
                        || (sb.len() > 1 && sb[0] == b'0')
                        || !sb.iter().all(|b| b.is_ascii_digit())
                    {
                        return false;
                    }
                    let mut v: u64 = 0;
                    for &d in sb {
                        v = v * 10 + (d - b'0') as u64;
                    }
                    let mut tmp = [0u8; 24];
                    let mut pos = tmp.len();
                    if !(v == 0 && prec == Some(0)) {
                        if conv == b'o' {
                            let mut x = v;
                            loop {
                                pos -= 1;
                                tmp[pos] = b'0' + (x & 7) as u8;
                                x >>= 3;
                                if x == 0 {
                                    break;
                                }
                            }
                        } else {
                            let hex = if conv == b'X' { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
                            let mut x = v;
                            loop {
                                pos -= 1;
                                tmp[pos] = hex[(x & 15) as usize];
                                x >>= 4;
                                if x == 0 {
                                    break;
                                }
                            }
                        }
                    }
                    let digs = &tmp[pos..];
                    let mut prec_zeros = prec.map_or(0, |p| p.saturating_sub(digs.len()));
                    if alt && conv == b'o' && prec_zeros == 0 && digs.first() != Some(&b'0') {
                        prec_zeros = 1;
                    }
                    let alt_prefix: &[u8] = if alt && v != 0 {
                        match conv {
                            b'x' => b"0x",
                            b'X' => b"0X",
                            _ => b"",
                        }
                    } else {
                        b""
                    };
                    let body_len = alt_prefix.len() + prec_zeros + digs.len();
                    let pad = width.saturating_sub(body_len);
                    let zero_pad = zero && !left && prec.is_none();
                    if !left && !zero_pad {
                        out.push_repeat(pad, b' ');
                    }
                    if !alt_prefix.is_empty() {
                        out.extend_from_slice(alt_prefix);
                    }
                    if zero_pad {
                        out.push_repeat(pad, b'0');
                    }
                    out.push_repeat(prec_zeros, b'0');
                    out.extend_from_slice(digs);
                    if left {
                        out.push_repeat(pad, b' ');
                    }
                }
                _ => return false,
            }
        }
        if !has_spec || ai >= args.len() || ai == start_ai {
            break;
        }
    }
    true
}

fn try_format_printf_fast(fmt: &str, args: &[String]) -> Option<Vec<u8>> {
    let mut stack = [0u8; 256];
    let mut out = FastPrintfBuf::new(&mut stack);
    let ok = if args.len() <= 16 {
        let mut refs = [""; 16];
        for (i, a) in args.iter().enumerate() {
            refs[i] = a.as_str();
        }
        try_format_printf_fast_into(fmt, &refs[..args.len()], &mut out)
    } else {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        try_format_printf_fast_into(fmt, &refs, &mut out)
    };
    if ok { Some(out.into_vec()) } else { None }
}

/// Byte-accurate printf formatter. Returns (raw output bytes, status, error messages).
fn format_printf_bytes(sh: &mut Shell, fmt: &str, args: &[String]) -> (Vec<u8>, i32, Vec<String>) {
    if let Some(fast) = try_format_printf_fast(fmt, args) {
        return (fast, 0, Vec::new());
    }
    let f: Vec<char> = fmt.chars().collect();
    let mut c_locale: Option<bool> = None;
    let mut comma_dec: Option<bool> = None;
    let mut out: Vec<u8> = Vec::new();
    let mut ai = 0usize;
    let mut st = 0;
    let mut errs = vec![];
    loop {
        let start_ai = ai;
        let start_len = out.len();
        let mut i = 0;
        let mut used_arg = false;
        while i < f.len() {
            let c = f[i];
            if c == '\\' {
                // escapes in format string (\c is NOT a stop here, only inside %b)
                let mut j = i + 1;
                if j >= f.len() {
                    out.push(b'\\');
                    i += 1;
                    continue;
                }
                if f[j].is_digit(8) {
                    let mut v = 0u32;
                    let mut k = 0;
                    while k < 3 && j < f.len() && f[j].is_digit(8) {
                        v = v * 8 + f[j].to_digit(8).unwrap();
                        j += 1;
                        k += 1;
                    }
                    out.push((v & 0xff) as u8);
                    i = j;
                    continue;
                }
                match f[j] {
                    'x' => {
                        let mut p = j + 1;
                        let mut v = 0u32;
                        let mut k = 0;
                        while k < 2 && p < f.len() && f[p].is_ascii_hexdigit() {
                            v = v * 16 + f[p].to_digit(16).unwrap();
                            p += 1;
                            k += 1;
                        }
                        if k > 0 {
                            out.push((v & 0xff) as u8);
                            i = p;
                        } else {
                            errs.push("missing hex digit for \\x".into());
                            out.extend_from_slice(b"\\x");
                            i += 2;
                        }
                        continue;
                    }
                    'u' | 'U' => {
                        let max = if f[j] == 'u' { 4 } else { 8 };
                        let mut p = j + 1;
                        let mut v = 0u32;
                        let mut k = 0;
                        while k < max && p < f.len() && f[p].is_ascii_hexdigit() {
                            v = v * 16 + f[p].to_digit(16).unwrap();
                            p += 1;
                            k += 1;
                        }
                        if k > 0 {
                            let is_c = *c_locale.get_or_insert_with(|| printf_is_c_locale(sh));
                            if is_c && v >= 0x80 {
                                use std::fmt::Write as _;
                                let mut tmp = String::new();
                                if f[j] == 'u' {
                                    let _ = write!(tmp, "\\u{:04X}", v);
                                } else {
                                    let _ = write!(tmp, "\\U{:08X}", v);
                                }
                                out.extend_from_slice(tmp.as_bytes());
                            } else {
                                push_unicode_char(&mut out, char::from_u32(v).unwrap_or('?'));
                            }
                            i = p;
                        } else {
                            errs.push(format!("missing unicode digit for \\{}", f[j]));
                            out.push(b'\\');
                            push_unicode_char(&mut out, f[j]);
                            i += 2;
                        }
                        continue;
                    }
                    'n' => { out.push(b'\n'); i += 2; continue; }
                    't' => { out.push(b'\t'); i += 2; continue; }
                    'r' => { out.push(b'\r'); i += 2; continue; }
                    'a' => { out.push(0x07); i += 2; continue; }
                    'b' => { out.push(0x08); i += 2; continue; }
                    'f' => { out.push(0x0c); i += 2; continue; }
                    'v' => { out.push(0x0b); i += 2; continue; }
                    'e' | 'E' => { out.push(0x1b); i += 2; continue; }
                    '\\' => { out.push(b'\\'); i += 2; continue; }
                    _ => {
                        out.push(b'\\');
                        i = j;
                        push_encoded_char_at(&f, &mut i, &mut out);
                        continue;
                    }
                }
            }
            if c != '%' {
                push_encoded_char_at(&f, &mut i, &mut out);
                continue;
            }
            if f.get(i + 1) == Some(&'%') {
                out.push(b'%');
                i += 2;
                continue;
            }
            // %[flags][width][.prec]conv
            let mut j = i + 1;
            let mut flags = String::new();
            while j < f.len() && "-+ #0".contains(f[j]) {
                flags.push(f[j]);
                j += 1;
            }
            const MAX_PRINTF_PAD: usize = 1024 * 1024;
            let mut width: Option<usize> = None;
            if j < f.len() && f[j] == '*' {
                let (w, ok) = parse_int_arg(args.get(ai).map(|s| s.as_str()).unwrap_or("0"), sh, &mut c_locale, &mut errs);
                if !ok {
                    st = 1;
                }
                ai += 1;
                used_arg = true;
                if w < 0 {
                    flags.push('-');
                }
                width = Some((w.unsigned_abs() as usize).min(MAX_PRINTF_PAD));
                j += 1;
            } else {
                let ws = j;
                while j < f.len() && f[j].is_ascii_digit() {
                    j += 1;
                }
                if j > ws {
                    width = Some(
                        f[ws..j]
                            .iter()
                            .collect::<String>()
                            .parse::<usize>()
                            .unwrap_or(MAX_PRINTF_PAD)
                            .min(MAX_PRINTF_PAD),
                    );
                }
            }
            let mut prec: Option<usize> = None;
            if j < f.len() && f[j] == '.' {
                j += 1;
                if j < f.len() && f[j] == '*' {
                    let (p, ok) = parse_int_arg(args.get(ai).map(|s| s.as_str()).unwrap_or("0"), sh, &mut c_locale, &mut errs);
                    if !ok {
                        st = 1;
                    }
                    ai += 1;
                    used_arg = true;
                    prec = if p < 0 { None } else { Some((p as usize).min(MAX_PRINTF_PAD)) };
                    j += 1;
                } else {
                    let ps = j;
                    while j < f.len() && f[j].is_ascii_digit() {
                        j += 1;
                    }
                    prec = Some(if j == ps {
                        0
                    } else {
                        f[ps..j]
                            .iter()
                            .collect::<String>()
                            .parse::<usize>()
                            .unwrap_or(MAX_PRINTF_PAD)
                            .min(MAX_PRINTF_PAD)
                    });
                }
            }
            if j < f.len() && f[j] == '(' {
                if let Some(close) = f[j..].iter().position(|&c| c == ')').map(|k| j + k) {
                    if f.get(close + 1) == Some(&'T') {
                        let tf: String = f[j + 1..close].iter().collect();
                        let arg = args.get(ai).map(String::as_str);
                        ai += 1;
                        used_arg = true;
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let t = match arg.map(str::trim) {
                            None | Some("-1") | Some("-2") => now,
                            Some(a) => {
                                let (n, ok) = parse_int_arg(a, sh, &mut c_locale, &mut errs);
                                if !ok {
                                    st = 1;
                                }
                                n
                            }
                        };
                        let tz_str = sh.get_str("TZ");
                        let (off, tz_name, _) = crate::runtime::dates::resolve_tz_at(tz_str.as_deref(), false, t);
                        let tf_eff = if tf.is_empty() { "%X" } else { tf.as_str() };
                        let mut body = crate::runtime::dates::format_date(tf_eff, t, 0, off, &tz_name);
                        if let Some(p) = prec {
                            body = body.chars().take(p).collect();
                        }
                        let w = width.unwrap_or(0);
                        if body.len() < w {
                            let pad = " ".repeat(w - body.len());
                            body = if flags.contains('-') { body + &pad } else { pad + &body };
                        }
                        out.extend_from_slice(&crate::shell::decode_raw_bytes(&body));
                        i = close + 2;
                        continue;
                    }
                }
            }
            // length modifiers
            while j < f.len() && "hlLjzt".contains(f[j]) {
                j += 1;
            }
            if j >= f.len() {
                let spec: String = f[i..].iter().collect();
                errs.push(format!("`{}': missing format character", spec));
                return (out, 1, errs);
            }
            let conv = f[j];
            i = j + 1;
            let arg = args.get(ai).map(String::as_str);
            if !matches!(conv, '%') {
                ai += 1;
                used_arg = true;
            }
            let left = flags.contains('-');
            let zero = flags.contains('0') && !left;
            let mut stop_after = false;
            let body: Vec<u8> = match conv {
                'n' => {
                    if let Some(name) = arg.filter(|n| !n.is_empty()) {
                        if !crate::parser::is_name(name) {
                            errs.push(format!("printf: `{}': not a valid identifier", name));
                            return (out, 1, errs);
                        }
                        if let Err(e) = sh.set_var_int(name, (out.len() - start_len) as i64) {
                            errs.push(format!("printf: {}", e));
                            return (out, 1, errs);
                        }
                    }
                    continue;
                }
                's' => {
                    let a = arg.unwrap_or_default();
                    let raw = crate::shell::decode_raw_bytes(a);
                    if let Some(p) = prec {
                        raw[..raw.len().min(p)].to_vec()
                    } else {
                        raw.into_owned()
                    }
                }
                'b' => {
                    let is_c = *c_locale.get_or_insert_with(|| printf_is_c_locale(sh));
                    let (mut bs, stop) = interpret_escapes_bytes_locale(arg.unwrap_or_default(), 2, true, is_c);
                    if let Some(p) = prec {
                        bs.truncate(p);
                    }
                    stop_after = stop;
                    bs
                }
                'q' => {
                    let a = arg.unwrap_or_default();
                    let is_c = *c_locale.get_or_insert_with(|| printf_is_c_locale(sh));
                    let mut bs = crate::shell::decode_raw_bytes(&shell_quote_locale(a, is_c)).into_owned();
                    if let Some(p) = prec {
                        bs.truncate(p);
                    }
                    bs
                }
                'Q' => {
                    let a = arg.unwrap_or_default();
                    let is_c = *c_locale.get_or_insert_with(|| printf_is_c_locale(sh));
                    let quoted = if let Some(p) = prec {
                        let raw = crate::shell::decode_raw_bytes(a);
                        shell_quote_locale(&crate::shell::encode_raw_bytes(&raw[..raw.len().min(p)]), is_c)
                    } else {
                        shell_quote_locale(a, is_c)
                    };
                    crate::shell::decode_raw_bytes(&quoted).into_owned()
                }
                'c' => {
                    let a = arg.unwrap_or_default();
                    let raw = crate::shell::decode_raw_bytes(a);
                    vec![raw.first().copied().unwrap_or(0)]
                }
                'd' | 'i' => {
                    let (v, ok) = parse_int_arg(arg.unwrap_or("0"), sh, &mut c_locale, &mut errs);
                    if !ok {
                        st = 1;
                    }
                    let mut digits = if v == 0 && prec == Some(0) {
                        String::new()
                    } else {
                        v.unsigned_abs().to_string()
                    };
                    if let Some(p) = prec {
                        if digits.len() < p {
                            let mut z = "0".repeat(p - digits.len());
                            z.push_str(&digits);
                            digits = z;
                        }
                    }
                    let sign = if v < 0 {
                        "-"
                    } else if flags.contains('+') {
                        "+"
                    } else if flags.contains(' ') {
                        " "
                    } else {
                        ""
                    };
                    if zero && prec.is_none() {
                        let w = width.unwrap_or(0);
                        let cur = sign.len() + digits.len();
                        if cur < w {
                            let mut z = "0".repeat(w - cur);
                            z.push_str(&digits);
                            digits = z;
                        }
                    }
                    if sign.is_empty() {
                        digits.into_bytes()
                    } else {
                        let mut b = Vec::with_capacity(sign.len() + digits.len());
                        b.extend_from_slice(sign.as_bytes());
                        b.extend_from_slice(digits.as_bytes());
                        b
                    }
                }
                'u' | 'x' | 'X' | 'o' => {
                    let (v, ok) = parse_uint_arg(arg.unwrap_or("0"), sh, &mut c_locale, &mut errs);
                    if !ok {
                        st = 1;
                    }
                    let mut digits = if v == 0 && prec == Some(0) {
                        String::new()
                    } else {
                        match conv {
                            'x' => format!("{:x}", v),
                            'X' => format!("{:X}", v),
                            'o' => format!("{:o}", v),
                            _ => v.to_string(),
                        }
                    };
                    if let Some(p) = prec {
                        if digits.len() < p {
                            let mut z = "0".repeat(p - digits.len());
                            z.push_str(&digits);
                            digits = z;
                        }
                    }
                    if flags.contains('#') && conv == 'o' && !digits.starts_with('0') {
                        digits.insert(0, '0');
                    }
                    let alt_prefix = if flags.contains('#') && v != 0 {
                        match conv {
                            'x' => "0x",
                            'X' => "0X",
                            _ => "",
                        }
                    } else {
                        ""
                    };
                    if zero && prec.is_none() {
                        let w = width.unwrap_or(0);
                        let cur = alt_prefix.len() + digits.len();
                        if cur < w {
                            let mut z = "0".repeat(w - cur);
                            z.push_str(&digits);
                            digits = z;
                        }
                    }
                    if alt_prefix.is_empty() {
                        digits.into_bytes()
                    } else {
                        let mut b = Vec::with_capacity(alt_prefix.len() + digits.len());
                        b.extend_from_slice(alt_prefix.as_bytes());
                        b.extend_from_slice(digits.as_bytes());
                        b
                    }
                }
                'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' | 'A' => {
                    let raw_a = arg.unwrap_or("0");
                    let is_comma = *comma_dec.get_or_insert_with(|| printf_is_comma_dec(sh));
                    let (v, ok) = parse_float_arg(raw_a, sh, &mut c_locale, is_comma, &mut errs);
                    if !ok {
                        st = 1;
                    }
                    let p = prec.unwrap_or(6).min(1024);
                    let upper = matches!(conv, 'F' | 'E' | 'G' | 'A');
                    let exact_f = if ok && matches!(conv, 'f' | 'F') && v.is_finite() {
                        try_format_exact_dec_f(raw_a, p, flags.contains('#'), is_comma)
                    } else {
                        None
                    };
                    let (is_neg, mut s) = if let Some((neg, es)) = exact_f {
                        (neg, es)
                    } else {
                        let s = if v.is_nan() {
                            if upper { "NAN" } else { "nan" }.into()
                        } else if v.is_infinite() {
                            if upper { "INF" } else { "inf" }.into()
                        } else {
                            match conv {
                                'f' | 'F' if p == 0 && flags.contains('#') => format!("{:.0}.", v.abs()),
                                'f' | 'F' => format!("{:.*}", p, v.abs()),
                                'e' | 'E' => c_exp(v.abs(), p, conv == 'E', flags.contains('#')),
                                'a' | 'A' => c_hex_float(v.abs(), prec.map(|x| x.min(1024)), conv == 'A', flags.contains('#')),
                                _ => c_general(v.abs(), p, conv == 'G', flags.contains('#')),
                            }
                        };
                        (v.is_sign_negative() && !v.is_nan(), s)
                    };
                    if is_comma && v.is_finite() && s.contains('.') {
                        s = s.replace('.', ",");
                    }
                    let sign = if is_neg {
                        "-"
                    } else if flags.contains('+') {
                        "+"
                    } else if flags.contains(' ') {
                        " "
                    } else {
                        ""
                    };
                    if zero && v.is_finite() {
                        let w = width.unwrap_or(0);
                        if s.len() + sign.len() < w {
                            let pad = "0".repeat(w - s.len() - sign.len());
                            if matches!(conv, 'a' | 'A') && s.len() >= 2 {
                                s.insert_str(2, &pad);
                            } else {
                                s = pad + &s;
                            }
                        }
                    }
                    format!("{}{}", sign, s).into_bytes()
                }
                other => {
                    errs.push(format!("%{}: invalid format character", other));
                    st = 1;
                    return (out, st, errs);
                }
            };
            // bash pads to a width in bytes, not characters
            let len = body.len();
            let w = width.unwrap_or(0);
            if len < w {
                if left {
                    out.extend_from_slice(&body);
                    out.resize(out.len() + (w - len), b' ');
                } else {
                    out.resize(out.len() + (w - len), b' ');
                    out.extend_from_slice(&body);
                }
            } else {
                out.extend_from_slice(&body);
            }
            if stop_after {
                return (out, st, errs);
            }
        }
        if ai >= args.len() || !used_arg || ai == start_ai {
            break;
        }
    }
    (out, st, errs)
}
