//! Completion inspects literal text and directory entries. It never expands a shell word.
use crate::shell::{Io, Shell};
use std::collections::BTreeMap;

struct Word {
    start: usize,
    value: String,
    quote: Option<char>,
    command: bool,
    previous: Vec<String>,
}

fn word(text: &str, tail: bool) -> Word {
    let mut start = 0;
    let mut value = String::new();
    let mut quote = None;
    let mut command = !tail;
    let mut previous = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let in_path = value.as_bytes().get(1) == Some(&b':') || value.contains(['/', '\\']);
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None | Some('"'), '\\') => {
                if let Some(&(_, next)) = chars.peek() {
                    if matches!(next, ' ' | '"' | '\'' | '$' | '\\' | '(' | ')' | '[' | ']')
                        || (!in_path && !next.is_alphanumeric())
                    {
                        value.push(chars.next().unwrap().1);
                    } else {
                        value.push('/');
                    }
                } else {
                    value.push('/');
                }
            }
            (None, ' ' | '\t') => {
                if i > start && !(command && assignment(&value)) {
                    command = false;
                    previous.push(std::mem::take(&mut value));
                }
                start = i + c.len_utf8();
                value.clear();
            }
            (None, ';' | '|' | '&' | '(' | '\n') => {
                if tail {
                    if i > start { previous.push(value); }
                    return Word { start: i, value: String::new(), quote: None, command: false, previous };
                }
                command = true;
                previous.clear();
                start = i + 1;
                value.clear();
            }
            (None, '<' | '>') => {
                command = false;
                start = i + 1;
                value.clear();
            }
            _ => value.push(c),
        }
    }
    Word {
        start,
        value,
        quote,
        command,
        previous,
    }
}

fn assignment(s: &str) -> bool {
    s.split_once('=')
        .is_some_and(|(name, _)| crate::parser::is_name(name))
}

pub(super) struct Candidate {
    pub label: String,
    pub insert: String,
}

pub(super) struct Matches {
    pub start: usize,
    pub insert: String,
    pub candidates: Vec<Candidate>,
    pub correction: bool,
}

pub(super) fn complete(sh: &Shell, io: &Io, text: &str, cursor: usize, command_line: bool)
    -> Option<(usize, String, Vec<String>)>
{
    let found = find(sh, io, text, cursor, command_line, None)?;
    let display = if found.candidates.len() == 1 { Vec::new() } else {
        found.candidates.into_iter().take(40).map(|c| c.label).collect()
    };
    Some((found.start, found.insert, display))
}

pub(super) fn find(sh: &Shell, io: &Io, text: &str, cursor: usize, command_line: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Option<Matches> {
    let cancelled = || cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
    if cancelled() { return None; }
    let cap = if cancel.is_some() { 256 } else { 40 };
    let Word {
        start,
        value,
        quote,
        command,
        mut previous,
    } = word(&text[..cursor], false);
    // Completing in the middle of a token can duplicate its suffix. Wait for
    // a word boundary so insertion cannot silently change a different argument.
    if text[cursor..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace() && !matches!(c, ';' | '|' | '&'))
    {
        return None;
    }
    let index = previous.len();
    previous.push(value.clone());
    if let Some(candidates) = command_line.then(|| {
        let rest = &text[cursor..];
        if !rest.is_empty() {
            let parsed = word(rest, true);
            previous.extend(parsed.previous);
            if parsed.start < rest.len() && !parsed.value.is_empty() { previous.push(parsed.value); }
        }
        super::programmable::run(sh, io, super::programmable::Request {
            line: text, cursor, words: previous, index,
        })
    }).flatten() {
        let items: Vec<_> = candidates.items.into_iter().filter(|name| !name.is_empty() && !name.chars().any(char::is_control)).collect();
        let first = items.first()?;
        let unique = items.len() == 1;
        let mut len = first.len();
        for item in &items[1..] {
            len = first[..len].char_indices().zip(item.chars()).take_while(|((_, a), b)| a == b)
                .last().map_or(0, |((i, c), _)| i + c.len_utf8());
        }
        let directory = unique && candidates.options.contains("filenames")
            && crate::path::resolve(&sh.cwd, first).is_dir();
        let mut insert = if !unique && len < value.len() { text[start..cursor].to_owned() }
            else if candidates.options.contains("noquote") { first[..len].to_owned() }
            else { quoted(&first[..len], quote, unique && !directory) };
        if directory && !insert.ends_with('/') { insert.push('/'); }
        if unique && !directory && !candidates.options.contains("nospace") { insert.push(' '); }
        let candidates = items.into_iter().take(cap).filter_map(|name| {
            if cancelled() { return None; }
            let directory = candidates.options.contains("filenames") &&
                (if unique { directory } else if cancel.is_some() {
                    crate::path::resolve(&sh.cwd, &name).is_dir()
                } else { false });
            let mut replacement = if candidates.options.contains("noquote") { name.clone() }
                else { quoted(&name, quote, !directory) };
            if directory && !replacement.ends_with('/') { replacement.push('/'); }
            if !directory && !candidates.options.contains("nospace") { replacement.push(' '); }
            Some(Candidate { label: name, insert: replacement })
        }).collect();
        return Some(Matches { start, insert, candidates, correction: false });
    }
    let command = command && command_line;
    let value = value.replace('\\', "/");
    let prefix = value.to_lowercase();
    let mut hits = BTreeMap::new();
    let mut corrections = BTreeMap::new();
    let can_correct = cancel.is_some() && command && prefix.len() >= 2 && prefix.is_ascii()
        && !prefix.contains(['/', ':']);
    let mut add = |map: &mut BTreeMap<String, (String, bool)>, name: String, directory| {
        if name.chars().any(char::is_control) { return; }
        let key = name.to_lowercase();
        if key.starts_with(&prefix) {
            map.entry(key).or_insert((name, directory));
        } else if can_correct && !directory && key.is_ascii() && typo(prefix.as_bytes(), key.as_bytes()) {
            corrections.entry(key).or_insert((name, false));
            if corrections.len() > 40 { corrections.pop_last(); }
        }
    };
    if command && !value.contains(['/', ':']) {
        for name in crate::builtins::BUILTINS
            .split_ascii_whitespace()
            .chain(crate::applets::names().split_ascii_whitespace())
            .chain(sh.funcs.keys().map(String::as_str))
        {
            add(&mut hits, name.into(), false);
        }
        if let Some(aliases) = sh.aliases_for_parser() {
            for name in aliases.into_keys() {
                add(&mut hits, name, false);
            }
        }
        let ext = sh
            .get_str("PATHEXT")
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
            .to_lowercase();
        for dir in sh
            .get_str("PATH")
            .into_iter()
            .flat_map(|s| crate::shell::split_path_list(&s))
        {
            if cancelled() { return None; }
            let Ok(entries) = std::fs::read_dir(crate::path::resolve(&sh.cwd, &dir)) else {
                continue;
            };
            for e in entries.flatten() {
                if cancelled() { return None; }
                let enc = crate::shell::encode_os_str(&e.file_name(), false);
                if let Some((stem, suffix)) = enc.rsplit_once('.') {
                    if ext.split(';').any(|s| {
                        s.strip_prefix('.')
                            .is_some_and(|x| x.eq_ignore_ascii_case(suffix))
                    }) {
                        add(&mut hits, stem.into(), false);
                    }
                }
            }
        }
    }
    let split = value.rfind('/').map_or_else(
        || {
            if value.as_bytes().get(1) == Some(&b':') {
                2
            } else {
                0
            }
        },
        |i| i + 1,
    );
    let head = &value[..split];
    let tail = &value[split..];
    let dir = if let Some(relative) = head.strip_prefix("~/") {
        super::home(sh).map(|p| p.join(relative))
    } else {
        Some(crate::path::resolve(
            &sh.cwd,
            if head.is_empty() { "." } else { head },
        ))
    };
    if cancelled() { return None; }
    if let Some(entries) = dir.and_then(|d| std::fs::read_dir(d).ok()) {
        for e in entries.flatten() {
            if cancelled() { return None; }
            let name = crate::shell::encode_os_str(&e.file_name(), false);
            if (name.starts_with('.') && !tail.starts_with('.'))
                || !name.to_lowercase().starts_with(&tail.to_lowercase())
            {
                continue;
            }
            let directory = e.file_type().is_ok_and(|f| f.is_dir() || f.is_symlink() && e.path().is_dir());
            if command && head.is_empty() && !directory {
                continue;
            }
            add(
                &mut hits,
                format!("{}{}{}", head, name, if directory { "/" } else { "" }),
                directory,
            );
        }
    }
    if cancelled() { return None; }
    let replacement = |name: &str, directory: bool| {
        let mut insert = quoted(name, quote, !directory);
        if !directory { insert.push(' '); }
        insert
    };
    if hits.is_empty() {
        if corrections.is_empty() { return None; }
        return Some(Matches {
            start, insert: text[start..cursor].into(), correction: true,
            candidates: corrections.into_values().map(|(name, _)| Candidate {
                insert: replacement(&name, false), label: name,
            }).collect(),
        });
    }
    let mut names = hits.values();
    let (first, dir) = names.next()?;
    let unique = hits.len() == 1;
    let matched = if unique {
        first.as_str()
    } else {
        let mut bytes = first.len();
        for (candidate, _) in names {
            bytes = first[..bytes]
                .char_indices()
                .zip(candidate.chars())
                .take_while(|((_, a), b)| a.eq_ignore_ascii_case(b))
                .map(|((i, c), _)| i + c.len_utf8())
                .last()
                .unwrap_or(0);
        }
        if bytes < value.len() && cancel.is_none() { return None; }
        if bytes < value.len() { &text[start..cursor] } else { &first[..bytes] }
    };
    let mut insert = if unique { replacement(matched, *dir) } else { quoted(matched, quote, false) };
    if !unique && !matched.to_lowercase().starts_with(&prefix) { insert = text[start..cursor].into(); }
    let make = |(name, directory): &(String, bool)| Candidate {
        insert: replacement(name, *directory), label: name.clone(),
    };
    let candidates = if cancel.is_some() && command && head.is_empty() {
        // Rank command names separately from directories in the current
        // directory. Each group keeps its case-insensitive name order.
        hits.values().filter(|(_, dir)| !dir).chain(hits.values().filter(|(_, dir)| *dir))
            .take(cap).map(make).collect()
    } else {
        hits.values().take(cap).map(make).collect()
    };
    Some(Matches { start, insert, candidates, correction: false })
}

fn typo(a: &[u8], b: &[u8]) -> bool {
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[i..], &b[i..]);
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Equal => !a.is_empty() && (a[1..] == b[1..]
            || a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]),
        std::cmp::Ordering::Less => b.get(1..) == Some(a),
        std::cmp::Ordering::Greater => a.get(1..) == Some(b),
    }
}

fn quoted(value: &str, quote: Option<char>, close: bool) -> String {
    let mut result = String::new();
    let tilde = value.starts_with("~/");
    if let Some(q) = quote {
        result.push(q);
    }
    for (i, c) in value.char_indices() {
        match (quote, c) {
            (Some('\''), '\'') => result.push_str("'\\''"),
            (Some('"'), '"' | '\\' | '$' | '\x60') => {
                result.push('\\');
                result.push(c);
            }
            (None, _)
                if (i != 0 || c != '~' || !tilde)
                    && (c.is_whitespace()
                        || matches!(
                            c,
                            '\\' | '\''
                                | '"'
                                | '$'
                                | '\x60'
                                | '|'
                                | '&'
                                | ';'
                                | '<'
                                | '>'
                                | '('
                                | ')'
                                | '['
                                | ']'
                                | '*'
                                | '?'
                                | '#'
                                | '!'
                                | '{'
                                | '}'
                                | '~'
                        )) =>
            {
                result.push('\\');
                result.push(c);
            }
            _ => result.push(c),
        }
    }
    if close {
        if let Some(q) = quote {
            result.push(q);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_uses_literal_input() {
        let found = word(r#"echo "C:\Program Fi"#, false);
        assert_eq!(
            (&*found.value, found.quote, found.command),
            ("C:/Program Fi", Some('"'), false)
        );
        assert_eq!(quoted("名字 $x", None, true), r"名字\ \$x");
        assert_eq!(quoted("a'b", Some('\''), true), "'a'\\''b'");
        assert!(word("X=1; gre", false).command);
    }

    #[test]
    fn completion_context_includes_later_arguments_in_the_same_command() {
        let tail = word(" 'later word' another; echo unrelated", true);
        assert_eq!(tail.previous, ["later word", "another"]);
        assert!(tail.value.is_empty());
    }
}
