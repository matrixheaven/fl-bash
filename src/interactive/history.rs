use crate::shell::{Io, Shell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) mod expansion;
mod fc;
pub(crate) use fc::fc;

type Entry = Arc<str>;
// Each file row carries its own read flag. An append may observe other
// sessions' rows before -n is called, including identical command strings.
#[derive(Clone, Default)]
struct Snapshot(VecDeque<(Entry, bool)>);

#[derive(Clone, Default)]
pub(crate) struct History {
    entries: VecDeque<Entry>,
    pending: VecDeque<Entry>,
    // Keep explicit deletions separate from HISTSIZE eviction.
    deleted: Vec<std::sync::Weak<str>>,
    active: Option<Entry>,
    files: HashMap<PathBuf, Snapshot>,
    replaying: bool,
}

fn state(sh: &Shell) -> Option<&History> {
    sh.rare.as_ref()?.history.as_deref()
}
fn history(sh: &mut Shell) -> &mut History {
    Arc::make_mut(
        sh.rare
            .get_or_insert_with(Default::default)
            .history
            .get_or_insert_with(Default::default),
    )
}

pub fn finish(sh: &mut Shell) {
    if state(sh).is_some_and(|h| h.active.is_some()) {
        history(sh).active = None;
    }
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

pub fn load(sh: &mut Shell) {
    if let Some(p) = path(sh) {
        let _ = sync(sh, "-r", &p);
    }
}

pub fn save(sh: &mut Shell, io: &Io) {
    if let Some(p) = path(sh) {
        let append = sh.opts.shopt_enabled("histappend");
        file_command(sh, io, if append { "-a" } else { "save" }, &p);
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

fn trim<T>(entries: &mut VecDeque<T>, limit: Option<usize>) {
    if let Some(n) = limit {
        entries.drain(..entries.len().saturating_sub(n));
    }
}

impl Snapshot {
    fn read(file: &File, previous: Option<&Self>, erase: bool) -> io::Result<Self> {
        let mut rows = VecDeque::new();
        for line in BufReader::new(file).lines() {
            rows.push_back((Entry::from(decode(&line?)), false));
        }
        // With erasedups an append can also remove rows from the middle.
        // The retained prefix is still ordered, but no longer contiguous.
        if let Some(Self(old)) = previous.filter(|_| erase) {
            let mut candidates = old.iter();
            for row in &mut rows {
                let Some(src) = candidates.find(|src| src.0 == row.0) else {
                    break;
                };
                *row = src.clone();
            }
            return Ok(Self(rows));
        }
        // A capped file loses old rows at the front. Match the longest
        // surviving suffix, preserving occurrence counts, not just membership.
        if let (Some(Self(old)), Some(first)) = (previous, rows.front()) {
            for start in old.len().saturating_sub(rows.len())..old.len() {
                if old[start].0 == first.0
                    && old.iter().skip(start).zip(&rows).all(|(a, b)| a.0 == b.0)
                {
                    for (dst, src) in rows.iter_mut().zip(old.iter().skip(start)) {
                        *dst = src.clone();
                    }
                    break;
                }
            }
        }
        Ok(Self(rows))
    }

    fn write(&self, mut file: &File) -> io::Result<()> {
        let mut data = String::new();
        for (entry, _) in &self.0 {
            data.push_str(&encode(entry));
            data.push('\n');
        }
        file.rewind()?;
        file.write_all(data.as_bytes())?;
        file.set_len(data.len() as u64)?;
        file.flush()
    }
}

fn sync(sh: &mut Shell, op: &str, p: &Path) -> io::Result<()> {
    let capacity = limit(sh, "HISTSIZE");
    let disk = limit(sh, "HISTFILESIZE");
    let erase = sh
        .get_str("HISTCONTROL")
        .is_some_and(|v| v.split(':').any(|s| s == "erasedups"));
    let h = history(sh);
    let snapshot = match op {
        "-n" | "-r" => {
            let file = File::open(p)?;
            file.lock_shared()?;
            let mut snapshot = Snapshot::read(&file, h.files.get(p), erase)?;
            let incoming = snapshot.0.iter().filter(|(_, seen)| op == "-r" || !seen);
            if erase && op == "-n" {
                let moved: HashSet<_> = incoming.map(|(entry, _)| entry).collect();
                h.entries.retain(|entry| !moved.contains(entry));
            }
            for (entry, seen) in &mut snapshot.0 {
                if op == "-r" || !*seen {
                    h.entries.push_back(entry.clone());
                    *seen = true;
                }
            }
            trim(&mut h.entries, capacity);
            snapshot
        }
        "-a" | "-w" | "save" => {
            let merge = op != "-w";
            let delete = op == "save" && !h.deleted.is_empty();
            if merge && !delete && h.pending.is_empty() {
                return Ok(());
            }
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(p)?;
            file.lock()?;
            let mut rewrite = !merge || erase;
            let mut snapshot = if merge {
                let previous = h.files.get(p);
                let mut saved = Snapshot::read(&file, previous, erase)?;
                // Only propagate explicit edits to an unchanged snapshot. A peer
                // may have appended, rotated or replaced the file since -n.
                if delete && previous.is_some_and(|old| old.0 == saved.0) {
                    let removed: HashSet<_> = h.deleted.iter().map(std::sync::Weak::as_ptr).collect();
                    let before = saved.0.len();
                    saved.0.retain(|(e, _)| !removed.contains(&Arc::as_ptr(e)));
                    rewrite |= before != saved.0.len();
                }
                if erase {
                    let new: HashSet<_> = h.pending.iter().collect();
                    saved.0.retain(|(entry, _)| !new.contains(entry));
                }
                saved.0.extend(h.pending.iter().cloned().map(|e| (e, true)));
                saved
            } else {
                Snapshot(h.entries.iter().cloned().map(|e| (e, true)).collect())
            };
            let append_only = !rewrite && disk.is_none_or(|n| snapshot.0.len() <= n);
            trim(&mut snapshot.0, disk);
            if append_only {
                use std::io::Read;
                let mut file = file;
                if file.metadata()?.len() > 0 {
                    file.seek(io::SeekFrom::End(-1))?;
                    let mut last = [0];
                    file.read_exact(&mut last)?;
                    if last[0] != b'\n' {
                        writeln!(file)?;
                    }
                }
                for entry in &h.pending {
                    writeln!(file, "{}", encode(entry))?;
                }
                file.flush()?;
            } else {
                snapshot.write(&file)?;
            }
            h.pending.clear();
            snapshot
        }
        _ => unreachable!(),
    };
    h.files.insert(p.to_owned(), snapshot);
    Ok(())
}

fn file_command(sh: &mut Shell, io: &Io, op: &str, p: &Path) -> i32 {
    if let Err(e) = sync(sh, op, p) {
        sh.errf(
            io,
            format_args!(
                "history: {}: {}",
                p.display(),
                crate::shell::io_err_text(&e)
            ),
        );
        return 1;
    }
    0
}

pub fn record(sh: &mut Shell, command: &str) {
    let line = command.strip_suffix('\n').unwrap_or(command);
    let combined = sh.opts.shopt_enabled("cmdhist");
    if !line.contains('\n') || combined && sh.opts.shopt_enabled("lithist") {
        insert(sh, line, true);
    } else if !combined {
        // Splitting must never expose the rest of an ignored submission.
        let flags = sh.get_str("HISTCONTROL").unwrap_or_default();
        let control = |flag: &str| flags.split(':').any(|x| x == flag);
        if filtered(line, &control, sh.get_str("HISTIGNORE").as_deref()) {
            return;
        }
        for part in line.split('\n') {
            insert(sh, part, true);
        }
    } else {
        insert(sh, &fold_lines(line), true);
    }
}

// Collapse simple compound commands only. Keep physical lines if joining
// could change quotes, substitutions, comments, here-documents or escapes.
fn fold_lines(line: &str) -> String {
    if line.contains(['#', '\\', '`', '<', '(', ')', '{', '}', '[', ']'])
        || line.lines().any(|s| {
            let mut quote = None;
            for c in s.chars() {
                if quote == Some(c) {
                    quote = None;
                } else if quote.is_none() && matches!(c, '\'' | '"') {
                    quote = Some(c);
                }
            }
            quote.is_some() || s.trim().is_empty() || s.trim_start().starts_with("case ")
        })
    {
        return line.to_owned();
    }
    let mut lines = line.split('\n');
    let mut prev = lines.next().unwrap_or_default().trim_end();
    let mut result = prev.to_owned();
    for next in lines {
        let last = prev.rsplit(';').next().unwrap_or_default().trim();
        let space = prev.ends_with([';', '|', '&'])
            || matches!(last, "then" | "do" | "else" | "if" | "while" | "until" | "elif");
        result.push_str(if space { " " } else { "; " });
        prev = next.trim();
        result.push_str(prev);
    }
    result
}

fn insert(sh: &mut Shell, line: &str, automatic: bool) {
    let capacity = limit(sh, "HISTSIZE");
    let disk = limit(sh, "HISTFILESIZE");
    if line.trim().is_empty() || capacity == Some(0) {
        return;
    }
    let flags = sh.get_str("HISTCONTROL").unwrap_or_default();
    let control = |flag: &str| flags.split(':').any(|x| x == flag);
    let ignore = sh.get_str("HISTIGNORE");
    if filtered(line, &control, ignore.as_deref()) {
        return;
    }
    let h = history(sh);
    if (control("ignoredups")
        || control("ignoreboth")
        || ignore
            .as_deref()
            .is_some_and(|v| v.split(':').any(|p| p == "&")))
        && h.entries.back().is_some_and(|last| &**last == line)
    {
        return;
    }
    if control("erasedups") {
        h.entries.retain(|e| &**e != line);
        h.pending.retain(|e| &**e != line);
    }
    let entry = Entry::from(line);
    if automatic {
        h.active = Some(entry.clone());
    }
    h.entries.push_back(entry.clone());
    h.pending.push_back(entry);
    trim(&mut h.entries, capacity);
    trim(&mut h.pending, disk);
}

// Compare by identity so deleting a loaded duplicate cannot drop a local write.
fn remove_active(h: &mut History) {
    if let Some(active) = h.active.take() {
        h.entries.retain(|e| !Arc::ptr_eq(e, &active));
        h.pending.retain(|e| !Arc::ptr_eq(e, &active));
    }
}

fn filtered(line: &str, control: &impl Fn(&str) -> bool, ignore: Option<&str>) -> bool {
    ((control("ignorespace") || control("ignoreboth")) && line.starts_with(' '))
        || ignore.is_some_and(|patterns| {
            patterns
                .split(':')
                .any(|pattern| !pattern.is_empty() && pattern != "&" && match_ignore(pattern, line))
        })
}

#[cfg(windows)]
pub(super) fn suggestion(sh: &Shell, prefix: &str) -> Option<String> {
    if prefix.is_empty() || !sh.opts.history_enabled() || limit(sh, "HISTSIZE") == Some(0) {
        return None;
    }
    let control = sh.get_str("HISTCONTROL").unwrap_or_default();
    let ignore = sh.get_str("HISTIGNORE");
    state(sh)?.entries.iter().rev().find_map(|value| {
        let suffix = value.strip_prefix(prefix)?;
        if suffix.is_empty()
            || filtered(
                value,
                &|flag| control.split(':').any(|x| x == flag),
                ignore.as_deref(),
            )
            || value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
        {
            return None;
        }
        Some(suffix.to_owned())
    })
}

fn match_ignore(pattern: &str, line: &str) -> bool {
    crate::pattern::compile_str(pattern).matches(line)
}

#[cfg(windows)]
pub(super) fn entries(sh: &Shell) -> Vec<String> {
    state(sh).map_or_else(Vec::new, |h| {
        h.entries.iter().map(ToString::to_string).collect()
    })
}

fn number(s: &str, len: usize) -> Option<usize> {
    let n = s.parse::<isize>().ok()?;
    let i = if n < 0 {
        len.checked_add_signed(n)?
    } else {
        (n as usize).checked_sub(1)?
    };
    (i < len).then_some(i)
}

pub(crate) fn builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    match args {
        [flag] if flag == "-c" => {
            let h = history(sh);
            h.deleted.retain(|e| e.strong_count() > 0);
            h.deleted.extend(h.entries.drain(..).map(|entry| Arc::downgrade(&entry)));
            h.pending.clear();
            h.active = None;
        }
        [flag, words @ ..] if flag == "-s" => {
            remove_active(history(sh));
            let words = if words.first().is_some_and(|s| s == "--") {
                &words[1..]
            } else {
                words
            };
            insert(sh, &words.join(" "), false);
        }
        [flag, range] if flag == "-d" => {
            let h = history(sh);
            let len = h.entries.len();
            let (a, b) = range
                .char_indices()
                .skip(1)
                .find(|(_, c)| *c == '-')
                .map_or((range.as_str(), range.as_str()), |(i, _)| {
                    (&range[..i], &range[i + 1..])
                });
            let Some((a, b)) = number(a, len).zip(number(b, len)).filter(|(a, b)| a <= b) else {
                sh.errf(
                    io,
                    format_args!("history: {range}: history position out of range"),
                );
                return 1;
            };
            h.deleted.retain(|e| e.strong_count() > 0);
            let deleted = h.deleted.len();
            h.deleted.extend(h.entries.drain(a..=b).map(|entry| Arc::downgrade(&entry)));
            let removed: HashSet<_> = h.deleted[deleted..].iter().map(std::sync::Weak::as_ptr).collect();
            h.pending.retain(|e| !removed.contains(&Arc::as_ptr(e)));
        }
        [op, rest @ ..] if matches!(op.as_str(), "-a" | "-n" | "-r" | "-w") && rest.len() <= 1 => {
            let Some(p) = rest
                .first()
                .map(|s| crate::path::resolve(&sh.cwd, s))
                .or_else(|| path(sh))
            else {
                return 0;
            };
            return file_command(sh, io, op, &p);
        }
        _ => {
            let count = match args {
                [] => usize::MAX,
                [s] if s.parse::<usize>().is_ok() => s.parse().unwrap(),
                _ => {
                    sh.errmsg(io,"history: usage: history [count | -c | -s words... | -d offset | -anrw [file]]");
                    return 2;
                }
            };
            if let Some(h) = state(sh) {
                for (i, entry) in h
                    .entries
                    .iter()
                    .enumerate()
                    .skip(h.entries.len().saturating_sub(count))
                {
                    io.outf(format_args!("{:5}  {}\n", i + 1, entry));
                }
            }
        }
    }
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
