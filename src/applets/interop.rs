//! Streaming migration tools. These run in their own applet process.
use crate::{path, shell};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, IsTerminal, Read, Write};

pub fn run(name: &str, args: &[String]) -> i32 {
    if args.first().is_some_and(|s| s == "--help") {
        println!(
            "{}",
            match name {
                "envsubst" => "envsubst [-v|--variables] [SHELL-FORMAT]",
                "nohup" => "nohup COMMAND [ARG...] (Windows job lifetime still applies)",
                _ => "gzip [-cdkt1-9] [FILE...] or gunzip [-ckt] [FILE...] (never overwrites)",
            }
        );
        return 0;
    }
    if name == "nohup" {
        return nohup(args);
    }
    let result = if name == "envsubst" {
        envsubst(args)
    } else {
        gzip(name == "gunzip", args)
    };
    match result {
        Ok(()) => 0,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 141,
        Err(e) => {
            eprintln!("{name}: {e}");
            1
        }
    }
}

fn envsubst(args: &[String]) -> io::Result<()> {
    let list = args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "-v" | "--variables"));
    let fmt = if list || args.first().is_some_and(|a| a == "--") {
        &args[1..]
    } else {
        args
    };
    if fmt.len() > 1
        || list && fmt.is_empty()
        || fmt.len() == args.len() && fmt.first().is_some_and(|a| a.starts_with('-'))
    {
        return Err(io::Error::other("expected [-v] [SHELL-FORMAT]"));
    }
    let re =
        regex::bytes::Regex::new(r"\$(?:([a-zA-Z_][a-zA-Z_0-9]*)|\{([a-zA-Z_][a-zA-Z_0-9]*)\})")
            .unwrap();
    fn key<'a>(c: &regex::bytes::Captures<'a>) -> &'a str {
        std::str::from_utf8(c.get(1).or_else(|| c.get(2)).unwrap().as_bytes()).unwrap()
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut allowed = std::collections::HashSet::new();
    if let Some(s) = fmt.first() {
        for c in re.captures_iter(s.as_bytes()) {
            if list {
                writeln!(out, "{}", key(&c))?;
            }
            allowed.insert(key(&c));
        }
    }
    if !list {
        let mut input = io::stdin().lock();
        let mut row = Vec::new();
        loop {
            row.clear();
            if input.read_until(b'\n', &mut row)? == 0 {
                break;
            }
            let mut pos = 0;
            for c in re.captures_iter(&row) {
                let name = key(&c);
                if !fmt.is_empty() && !allowed.contains(name) {
                    continue;
                }
                let m = c.get(0).unwrap();
                out.write_all(&row[pos..m.start()])?;
                if let Some(v) = std::env::var_os(name) {
                    out.write_all(&shell::decode_raw_bytes(&shell::encode_os_str(&v, true)))?;
                }
                pos = m.end();
            }
            out.write_all(&row[pos..])?;
        }
    }
    out.flush()
}

fn nohup(args: &[String]) -> i32 {
    let args = if args.first().is_some_and(|s| s == "--") {
        &args[1..]
    } else {
        args
    };
    if args.is_empty() {
        eprintln!("nohup: missing command");
        return 125;
    }
    let sh = shell::Shell::new("nohup", vec![]);
    let mut cmd = match sh.build_command(args, &[]) {
        Ok(cmd) => cmd,
        Err((code, msg)) => {
            eprintln!("nohup: {msg}");
            return code;
        }
    };
    let mut start = || -> io::Result<_> {
        if io::stdin().is_terminal() {
            cmd.stdin(std::process::Stdio::null());
        }
        let mut log = None;
        if io::stdout().is_terminal() {
            let open = |p: &std::path::Path| {
                let mut o = OpenOptions::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    o.mode(0o600);
                }
                o.create(true).append(true).open(p.join("nohup.out"))
            };
            let file = open(&sh.cwd).or_else(|e| match sh.get_str("HOME") {
                Some(h) => open(&path::resolve(&sh.cwd, &h)),
                None => Err(e),
            })?;
            cmd.stdout(file.try_clone()?);
            log = Some(file);
        }
        if io::stderr().is_terminal() {
            if let Some(file) = log {
                cmd.stderr(file);
            } else {
                #[cfg(windows)]
                {
                    use std::os::windows::io::AsHandle;
                    cmd.stderr(io::stdout().as_handle().try_clone_to_owned()?);
                }
                #[cfg(unix)]
                {
                    use std::os::fd::AsFd;
                    cmd.stderr(io::stdout().as_fd().try_clone_to_owned()?);
                }
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                cmd.pre_exec(|| {
                    if libc::signal(libc::SIGHUP, libc::SIG_IGN) == libc::SIG_ERR {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(
                windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP
                    | windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
            );
        }
        cmd.status()
    };
    match start() {
        Ok(st) => crate::proc::status_code(st),
        Err(e) => {
            eprintln!("nohup: {e}");
            if e.kind() == io::ErrorKind::NotFound {
                127
            } else {
                126
            }
        }
    }
}

fn gzip(mut decode: bool, args: &[String]) -> io::Result<()> {
    let (mut stdout, mut keep, mut test, mut options) = (false, false, false, true);
    let mut level = flate2::Compression::default();
    let mut files = Vec::new();
    for a in args {
        if options && a == "--" {
            options = false;
            continue;
        }
        if options && a.starts_with('-') && a != "-" {
            for c in match a.as_str() {
                "--stdout" => "c",
                "--decompress" => "d",
                "--keep" => "k",
                "--test" => "t",
                "--fast" => "1",
                "--best" => "9",
                "--no-name" => "n",
                _ => &a[1..],
            }
            .chars()
            {
                match c {
                    'c' => stdout = true,
                    'k' => keep = true,
                    'd' => decode = true,
                    't' => {
                        test = true;
                        decode = true;
                    }
                    'n' => (),
                    '1'..='9' => level = flate2::Compression::new(c as u32 - '0' as u32),
                    _ => return Err(io::Error::other(format!("unsupported option {a}"))),
                }
            }
        } else {
            files.push(a.as_str());
        }
    }
    if files.is_empty() {
        files.push("-");
    }
    let cwd = std::env::current_dir()?;
    let mut output = io::stdout().lock();
    for name in files {
        let src = path::resolve(&cwd, name);
        let replace = !stdout && !test && name != "-";
        if replace && !decode && name.ends_with(".gz") {
            return Err(io::Error::other("already has .gz suffix"));
        }
        if replace && !fs::symlink_metadata(&src)?.is_file() {
            return Err(io::Error::other("expected regular file"));
        }
        let mut input: Box<dyn Read> = if name == "-" {
            Box::new(io::stdin().lock())
        } else {
            Box::new(File::open(&src)?)
        };
        let mut transfer = |out: &mut dyn Write| -> io::Result<()> {
            if decode {
                io::copy(&mut flate2::read::MultiGzDecoder::new(&mut input), out)?;
            } else {
                let mut encoder = flate2::write::GzEncoder::new(&mut *out, level);
                io::copy(&mut input, &mut encoder)?;
                encoder.finish()?;
            }
            out.flush()
        };
        if test {
            transfer(&mut io::sink())?;
        } else if !replace {
            if io::stdout().is_terminal() && !decode {
                return Err(io::Error::other("refusing compressed output to terminal"));
            }
            transfer(&mut output)?;
        } else {
            let target = if decode {
                name.strip_suffix(".gz")
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| io::Error::other("expected .gz suffix"))?
                    .to_owned()
            } else {
                format!("{name}.gz")
            };
            let dst = path::resolve(&cwd, &target);
            let mut out = shell::open_private_temp_file(&dst)?;
            let result = transfer(&mut out).and_then(|_| out.sync_all());
            #[cfg(unix)]
            let result = result.and_then(|_| {
                use std::os::unix::fs::PermissionsExt;
                out.set_permissions(fs::Permissions::from_mode(
                    fs::metadata(&src)?.permissions().mode() & 0o777,
                ))
            });
            drop(out);
            if let Err(e) = result {
                let _ = fs::remove_file(&dst);
                return Err(e);
            }
            drop(input);
            if !keep {
                fs::remove_file(src)?;
            }
        }
    }
    Ok(())
}
