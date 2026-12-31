//! Explicit, read-only discovery. Only confirmation enters the install transaction.
use super::*;
use std::io::{stderr, stdin, stdout};

pub(super) fn directories(
    path: &std::ffi::OsStr,
) -> (BTreeSet<PathBuf>, BTreeMap<&'static str, usize>) {
    let mut dirs = BTreeSet::new();
    let mut skipped = BTreeMap::new();
    for p in std::env::split_paths(path) {
        let s = p.to_string_lossy();
        let why = if s.is_empty() {
            "empty"
        } else if s.starts_with("//") || s.starts_with(r"\\") {
            "share"
        } else if !p.is_absolute() {
            "relative"
        } else if let Some(d) = local(&p).filter(|d| d.is_dir()) {
            dirs.insert(d);
            continue;
        } else {
            "unavailable-or-nonlocal"
        };
        *skipped.entry(why).or_default() += 1;
    }
    (dirs, skipped)
}
pub(super) fn found(dirs: &BTreeSet<PathBuf>, exts: &[String], name: &str) -> bool {
    dirs.iter().any(|d| {
        exts.iter().any(|ext| {
            let file = d.join(format!("{name}{ext}"));
            let Ok(m) = fs::symlink_metadata(file) else {
                return false;
            };
            if !m.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                m.permissions().mode() & 0o111 != 0
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                m.file_attributes() & 0x400 == 0
            }
        })
    })
}
pub(super) fn state(root: &Path, idx: &Index, i: &Item) -> &'static str {
    let k = &i.m.name;
    if idx.revoked.contains(&i.hash) {
        "revoked"
    } else if !i.m.compatible() {
        "incompatible"
    } else if user(root, k) {
        "user"
    } else if let Some(e) = idx.rows.get(k) {
        if !e.enabled {
            "disabled"
        } else if e.pin {
            "pinned"
        } else {
            "installed"
        }
    } else if catalog::builtin(k).is_some() {
        "builtin"
    } else {
        "available"
    }
}
pub(super) fn run(root: &Path, dir: &Path, idx: Index, args: &[String]) -> Result<String> {
    let flag = |s: &str| args.iter().any(|v| v == s);
    if args
        .iter()
        .any(|v| !matches!(v.as_str(), "--json" | "--select" | "--all"))
        || flag("--json") && flag("--select")
    {
        return Err("recommend [--all] [--json | --select]".into());
    }
    let catalog = idx.catalog(dir).map_err(|e| format!("{e}, {REFRESH}"))?;
    catalog.current()?;
    let (dirs, skip) = directories(&std::env::var_os("PATH").unwrap_or_default());
    #[cfg(windows)]
    let exts: Vec<_> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|s| {
            s.starts_with('.')
                && s.len() > 1
                && s.len() <= 16
                && s[1..].bytes().all(|b| b.is_ascii_alphanumeric())
        })
        .map(str::to_owned)
        .collect();
    #[cfg(unix)]
    let exts = vec![String::new()];
    let mut rows = Vec::new();
    let mut choices = Vec::new();
    let mut unique = BTreeMap::new();
    for i in &catalog.items {
        unique.insert(&i.m.name, i);
    }
    for (k, last) in unique {
        if !found(&dirs, &exts, k) {
            continue;
        }
        let i = catalog.select(k, None).unwrap_or(last);
        let m = &i.m;
        let why = state(root, &idx, i);
        if why == "available" {
            choices.push(i)
        } else if !flag("--all") {
            continue;
        }
        let row = if flag("--json") {
            format!(
                r#"{{"command":{},"group":{},"source":"official","version":{},"bytes":{},"platform":{},"tool":{},"limits":{},"reason":{}}}"#,
                json(k),
                json(&m.group),
                json(&m.ver),
                i.size,
                json(&m.platform),
                json(&m.tool),
                json(&m.limits),
                json(why)
            )
        } else {
            format!(
                "{k}@{} @{} official {} B {} | {} | {} | {why}",
                m.ver, m.group, i.size, m.platform, m.tool, m.limits
            )
        };
        rows.push(row);
    }
    if flag("--json") {
        return Ok(format!(
            r#"{{"recommendations":[{}],"skipped":{{{}}}}}"#,
            rows.join(","),
            skip.iter()
                .map(|(k, v)| format!("{}:{v}", json(k)))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    if rows.is_empty() {
        rows.push("No matching completions".into())
    }
    for (k, n) in skip {
        rows.push(format!("PATH skipped {k}: {n}"));
    }
    let report = rows.join("\n");
    if choices.is_empty()
        || !flag("--select")
        || !stdin().is_terminal()
        || !stdout().is_terminal()
        || !stderr().is_terminal()
    {
        return Ok(report);
    }
    eprintln!("{report}\nUp/Down move, Space toggle, Enter preview, Esc cancel");
    let mut pos = 0;
    let mut picked = BTreeSet::new();
    loop {
        let name = &choices[pos].m.name;
        eprint!(
            "\r{:72}\r[{}] {}/{} {name} ({}) ",
            "",
            if picked.contains(name) { "x" } else { " " },
            pos + 1,
            choices.len(),
            picked.len()
        );
        stderr().flush().map_err(io)?;
        match key()? {
            b'A' => pos = (pos + choices.len() - 1) % choices.len(),
            b'B' => pos = (pos + 1) % choices.len(),
            b' ' => {
                if !picked.insert(name.clone()) {
                    picked.remove(name);
                }
            }
            b'\r' | b'\n' if !picked.is_empty() => break,
            27 | 3 => return Ok("\ncancelled".into()),
            _ => {}
        }
    }
    let options = |dry| Options {
        names: picked.iter().cloned().collect(),
        yes: true,
        new_only: true,
        dry,
        ..Default::default()
    };
    let preview = install(root, dir, idx.clone(), "install", options(true))?;
    let total: usize = choices
        .iter()
        .filter(|i| {
            picked.contains(&i.m.name)
                && !read(&dir.join(&i.hash), LIMIT).is_ok_and(|s| digest(s.as_bytes()) == i.hash)
        })
        .map(|i| i.size)
        .sum();
    eprintln!(
        "\n{preview}\nTotal download {total} B disk +{total} B (package data). Install? [y/N]"
    );
    if !matches!(key()?, b'y' | b'Y') {
        return Ok("cancelled".into());
    }
    if Index::load(dir)? != idx
        || picked
            .iter()
            .any(|k| user(root, k) || !found(&dirs, &exts, k))
        || install(root, dir, idx.clone(), "install", options(true))? != preview
    {
        return Err("selection changed, rerun recommend --select to confirm".into());
    }
    install(root, dir, idx, "install", options(false))
}

#[cfg(windows)]
fn key() -> Result<u8> {
    extern "C" {
        fn _getch() -> i32;
    }
    Ok(unsafe {
        match _getch() {
            0 | 224 => match _getch() {
                72 => 65,
                80 => 66,
                _ => 0,
            },
            v => v as u8,
        }
    })
}
#[cfg(unix)]
fn key() -> Result<u8> {
    unsafe {
        let mut old = std::mem::zeroed();
        if libc::tcgetattr(0, &mut old) != 0 {
            return Err("cannot read terminal".into());
        }
        let mut raw = old;
        raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 1;
        if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
            return Err("cannot enter selection".into());
        }
        let read = || {
            let mut c = 0u8;
            match libc::read(0, (&mut c as *mut u8).cast(), 1) {
                1 => Some(c),
                0 => None,
                _ => Some(27),
            }
        };
        let mut c = loop {
            if let Some(c) = read() {
                break c;
            }
        };
        if c == 27 && matches!(read(), Some(b'[' | b'O')) {
            c = read().unwrap_or(27)
        }
        libc::tcsetattr(0, libc::TCSANOW, &old);
        Ok(c)
    }
}
