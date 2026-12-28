//! Completion inspects literal text and directory entries. It never expands a shell word.
use crate::shell::Shell;
use std::collections::BTreeMap;

struct Word {
    start: usize,
    value: String,
    quote: Option<char>,
    command: bool,
}

fn word(text: &str) -> Word {
    let mut start = 0;
    let mut value = String::new();
    let mut quote = None;
    let mut command = true;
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
                if !value.is_empty() && !(command && assignment(&value)) {
                    command = false;
                }
                start = i + c.len_utf8();
                value.clear();
            }
            (None, ';' | '|' | '&' | '(' | '\n') => {
                command = true;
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
    }
}

fn assignment(s: &str) -> bool {
    s.split_once('=')
        .is_some_and(|(name, _)| crate::parser::is_name(name))
}

pub fn complete(sh: &Shell, text: &str, cursor: usize) -> Option<(usize, String, Vec<String>)> {
    let Word {
        start,
        value,
        quote,
        command,
    } = word(&text[..cursor]);
    // Completing in the middle of a token can duplicate its suffix. Wait for
    // a word boundary so insertion cannot silently change a different argument.
    if text[cursor..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace() && !matches!(c, ';' | '|' | '&'))
    {
        return None;
    }
    let value = value.replace('\\', "/");
    let mut hits = BTreeMap::new();
    let add = |map: &mut BTreeMap<String, (String, bool)>, name: String, directory| {
        if name.to_lowercase().starts_with(&value.to_lowercase())
            && !name.chars().any(char::is_control)
        {
            map.entry(name.to_lowercase()).or_insert((name, directory));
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
            let Ok(entries) = std::fs::read_dir(crate::path::resolve(&sh.cwd, &dir)) else {
                continue;
            };
            for e in entries.flatten() {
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
    if let Some(entries) = dir.and_then(|d| std::fs::read_dir(d).ok()) {
        for e in entries.flatten() {
            let name = crate::shell::encode_os_str(&e.file_name(), false);
            if (name.starts_with('.') && !tail.starts_with('.'))
                || !name.to_lowercase().starts_with(&tail.to_lowercase())
            {
                continue;
            }
            let directory = e.path().is_dir();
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
    if hits.is_empty() {
        return None;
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
        if bytes < value.len() {
            return None;
        }
        &first[..bytes]
    };
    let mut insert = quoted(matched, quote, unique && !dir);
    if unique && !dir {
        insert.push(' ');
    }
    let display = if unique {
        Vec::new()
    } else {
        hits.into_values().take(40).map(|(name, _)| name).collect()
    };
    Some((start, insert, display))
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
        let found = word(r#"echo "C:\Program Fi"#);
        assert_eq!(
            (&*found.value, found.quote, found.command),
            ("C:/Program Fi", Some('"'), false)
        );
        assert_eq!(quoted("名字 $x", None, true), r"名字\ \$x");
        assert_eq!(quoted("a'b", Some('\''), true), "'a'\\''b'");
        assert!(word("X=1; gre").command);
    }
}
