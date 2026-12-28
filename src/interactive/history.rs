use crate::shell::{Io, Shell};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, Write};
use std::path::{Path, PathBuf};

#[derive(Default)]
struct History {
    entries: VecDeque<String>,
    new: VecDeque<String>,
}

thread_local! {
    static CURRENT: RefCell<Option<History>> = const { RefCell::new(None) };
}

pub fn defaults(sh: &mut Shell) {
    if sh.get_str("HISTFILE").is_none() {
        if let Some(home) = super::home(sh) {
            let _ = sh.set_var(
                "HISTFILE",
                crate::path::to_posix(&home.join(".fsh_history")),
            );
        }
    }
    for (name, value) in [
        ("HISTSIZE", "500"),
        ("HISTFILESIZE", "2000"),
        ("HISTCONTROL", "ignorespace"),
    ] {
        if sh.get_str(name).is_none() {
            let _ = sh.set_var_str(name, value);
        }
    }
}

fn limit(sh: &Shell, var: &str) -> Option<usize> {
    let value = sh.get_str(var)?;
    if value.is_empty() || value.starts_with('-') {
        return None;
    }
    value.parse().ok()
}

fn path(sh: &Shell) -> Option<PathBuf> {
    sh.get_str("HISTFILE")
        .filter(|v| !v.is_empty())
        .map(|v| crate::path::resolve(&sh.cwd, &v))
}

pub struct Session;

impl Session {
    pub fn new(sh: &Shell, enabled: bool) -> Self {
        if enabled {
            let mut h = History::default();
            if let Some(p) = path(sh) {
                if let Ok(file) = File::open(p) {
                    if file.lock_shared().is_ok() {
                        h.entries = read(&file, limit(sh, "HISTSIZE")).unwrap_or_default();
                    }
                }
            }
            CURRENT.with(|slot| slot.replace(Some(h)));
        }
        Self
    }

    pub fn save(&self, sh: &Shell, io: &Io) {
        let Some(history) = CURRENT.with(|slot| slot.take()) else {
            return;
        };
        let Some(path) = path(sh) else { return };
        if history.new.is_empty() {
            return;
        }
        let erase_dups = sh
            .get_str("HISTCONTROL")
            .is_some_and(|v| v.split(':').any(|p| p == "erasedups"));
        if let Err(err) = append(&path, &history.new, limit(sh, "HISTFILESIZE"), erase_dups) {
            sh.errf(
                io,
                format_args!(
                    "history: {}: {}",
                    path.display(),
                    crate::shell::io_err_text(&err)
                ),
            );
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        CURRENT.with(|slot| slot.take());
    }
}

fn encode(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn decode(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(x) => {
                    out.push('\\');
                    out.push(x);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn read(file: &File, limit: Option<usize>) -> io::Result<VecDeque<String>> {
    let mut history = VecDeque::new();
    for line in BufReader::new(file).lines() {
        history.push_back(decode(&line?));
        trim(&mut history, limit);
    }
    Ok(history)
}

fn trim(entries: &mut VecDeque<String>, limit: Option<usize>) {
    if let Some(n) = limit {
        entries.drain(..entries.len().saturating_sub(n));
    }
}

fn append(
    path: &Path,
    entries: &VecDeque<String>,
    limit: Option<usize>,
    erase_dups: bool,
) -> io::Result<()> {
    if limit == Some(0) {
        return Ok(());
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.lock()?;
    if limit.is_some() || erase_dups {
        let mut saved = read(&file, limit)?;
        if erase_dups {
            let new: std::collections::HashSet<_> = entries.iter().collect();
            saved.retain(|entry| !new.contains(entry));
        }
        saved.extend(entries.iter().cloned());
        trim(&mut saved, limit);
        let mut text = String::new();
        for entry in saved {
            text.push_str(&encode(&entry));
            text.push('\n');
        }
        file.rewind()?;
        file.write_all(text.as_bytes())?;
        file.set_len(text.len() as u64)?;
    } else {
        file.seek(io::SeekFrom::End(0))?;
        for entry in entries {
            writeln!(file, "{}", encode(entry))?;
        }
    }
    file.flush()
}

pub fn record(sh: &Shell, command: &str) {
    let line = command.strip_suffix('\n').unwrap_or(command);
    if line.trim().is_empty() || limit(sh, "HISTSIZE") == Some(0) {
        return;
    }
    let control = sh.get_str("HISTCONTROL").unwrap_or_default();
    let control = |flag: &str| control.split(':').any(|x| x == flag);
    let ignore = sh.get_str("HISTIGNORE");
    if filtered(line, &control, ignore.as_deref()) { return; }
    CURRENT.with(|slot| {
        let mut ctx = slot.borrow_mut();
        let Some(h) = ctx.as_mut() else { return };
        if (control("ignoredups")
            || control("ignoreboth")
            || ignore
                .as_deref()
                .is_some_and(|v| v.split(':').any(|p| p == "&")))
            && h.entries.back().is_some_and(|last| last == line)
        {
            return;
        }
        if control("erasedups") {
            h.entries.retain(|s| s != line);
            h.new.retain(|s| s != line);
        }
        h.entries.push_back(line.into());
        h.new.push_back(line.into());
        trim(&mut h.entries, limit(sh, "HISTSIZE"));
        trim(&mut h.new, limit(sh, "HISTFILESIZE"));
    });
}

fn filtered(line: &str, control: &impl Fn(&str) -> bool, ignore: Option<&str>) -> bool {
    ((control("ignorespace") || control("ignoreboth")) && line.starts_with(' '))
        || ignore.is_some_and(|patterns| {
            patterns.split(':').any(|pattern|
                !pattern.is_empty() && pattern != "&" && match_ignore(pattern, line))
        })
}

#[cfg(windows)]
pub(super) fn suggestion(sh: &Shell, prefix: &str) -> Option<String> {
    if prefix.is_empty() || !sh.opts.history_enabled() || limit(sh, "HISTSIZE") == Some(0) {
        return None;
    }
    let control = sh.get_str("HISTCONTROL").unwrap_or_default();
    let ignore = sh.get_str("HISTIGNORE");
    CURRENT.with(|slot| {
        let slot = slot.borrow();
        let history = slot.as_ref()?;
        history.entries.iter().rev().find_map(|value| {
            let suffix = value.strip_prefix(prefix)?;
            if suffix.is_empty() || filtered(value, &|flag| control.split(':').any(|x| x == flag), ignore.as_deref())
                || value.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
            { return None; }
            Some(suffix.to_owned())
        })
    })
}

fn match_ignore(pattern: &str, line: &str) -> bool {
    crate::pattern::compile_str(pattern).matches(line)
}

#[cfg(windows)]
pub(super) fn entries() -> Vec<String> {
    CURRENT.with(|slot| {
        slot.borrow()
            .as_ref()
            .map_or_else(Vec::new, |h| h.entries.iter().cloned().collect())
    })
}

pub(crate) fn builtin(sh: &Shell, args: &[String], io: &Io) -> i32 {
    let limit = match args {
        [] => usize::MAX,
        [flag] if flag == "-c" => {
            if sh.subshell == 0 {
                CURRENT.with(|slot| {
                    if let Some(h) = slot.borrow_mut().as_mut() {
                        h.entries.clear();
                        h.new.clear();
                    }
                });
            }
            return 0;
        }
        [count] if count.parse::<usize>().is_ok() => count.parse().unwrap_or(0),
        _ => {
            sh.errmsg(io, "history: usage: history [-c] [count]");
            return 2;
        }
    };
    CURRENT.with(|slot| {
        if let Some(h) = slot.borrow().as_ref() {
            for (i, entry) in h
                .entries
                .iter()
                .enumerate()
                .skip(h.entries.len().saturating_sub(limit))
            {
                io.outf(format_args!("{:5}  {}\n", i + 1, entry));
            }
        }
    });
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn history_encoding_round_trips() {
        for cmd in ["echo hi", "一行\n下一行", r"echo C:\new\reports", "hi\r"] {
            assert_eq!(super::decode(&super::encode(cmd)), cmd);
        }
    }
}
