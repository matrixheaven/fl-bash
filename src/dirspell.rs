//! Directory spelling is shared by interactive cd and filename completion.
//! Work on path components, never on shell syntax. Preserve the user's root.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{path, shell::encode_os_str};

fn one_edit(a: &str, b: &str) -> bool {
    let mut a = a.chars();
    let mut b = b.chars();
    loop {
        match (a.next(), b.next()) {
            (None, None) => return false,
            (None, Some(_)) => return b.next().is_none(),
            (Some(_), None) => return a.next().is_none(),
            (Some(x), Some(y)) if x != y => {
                let (left, right) = (a.as_str(), b.as_str());
                return left == right
                    || left.strip_prefix(y) == Some(right)
                    || right.strip_prefix(x) == Some(left)
                    || left
                        .strip_prefix(y)
                        .is_some_and(|s| right.strip_prefix(x) == Some(s));
            }
            _ => {}
        }
    }
}

// Return the original spelling for an exact directory. An empty list means
// unavailable, inaccessible, cancelled or too many alternatives to be safe.
pub fn directories(cwd: &Path, input: &str, cancel: Option<&AtomicBool>) -> Vec<String> {
    let cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    let input = if path::IS_WIN {
        input.replace('\\', "/")
    } else {
        input.into()
    };
    if input.is_empty()
        || input.starts_with("//")
        || path::IS_WIN
            && input.as_bytes().get(1) == Some(&b':')
            && input.as_bytes().get(2) != Some(&b'/')
    {
        return vec![];
    }
    let mut roots = vec![String::new()];
    for component in input.split_inclusive('/') {
        let part = component.trim_end_matches('/');
        let mut next = Vec::new();
        for root in roots {
            if cancelled() {
                return vec![];
            }
            let exact = format!("{root}{component}");
            let target = path::resolve(cwd, &exact);
            match std::fs::metadata(&target) {
                Ok(meta) => {
                    if meta.is_dir() {
                        next.push(exact);
                    }
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => continue,
            }
            if matches!(part, "" | "." | "..")
                || part.contains(':')
                || std::fs::symlink_metadata(&target).is_ok()
            {
                continue;
            }
            let base = if root.is_empty() {
                cwd.to_owned()
            } else {
                path::resolve(cwd, &root)
            };
            let Ok(entries) = std::fs::read_dir(base) else {
                continue;
            };
            let wanted = if path::IS_WIN {
                part.to_lowercase()
            } else {
                part.to_owned()
            };
            for entry in entries.flatten() {
                if cancelled() {
                    return vec![];
                }
                let name = encode_os_str(&entry.file_name(), false);
                if name.starts_with('.') && !part.starts_with('.')
                    || name.chars().any(char::is_control)
                {
                    continue;
                }
                let key = if path::IS_WIN {
                    name.to_lowercase()
                } else {
                    name.clone()
                };
                if one_edit(&wanted, &key) && entry.path().is_dir() {
                    let slash = if component.ends_with('/') { "/" } else { "" };
                    next.push(format!("{root}{name}{slash}"));
                    if next.len() > 64 {
                        return vec![];
                    }
                }
            }
        }
        if next.is_empty() {
            return vec![];
        }
        roots = next;
    }
    roots.sort();
    roots
}

#[cfg(test)]
mod tests {
    #[test]
    fn single_unicode_edit_only() {
        for (a, b) in [
            ("项目", "目项"),
            ("中文", "中"),
            ("xy", "xyz"),
            ("cold", "gold"),
            ("abc", "ac"),
        ] {
            assert!(super::one_edit(a, b) && super::one_edit(b, a));
        }
        for (a, b) in [("a", "a"), ("ab", "cd"), ("abc", "cba")] {
            assert!(!super::one_edit(a, b));
        }
    }
}
