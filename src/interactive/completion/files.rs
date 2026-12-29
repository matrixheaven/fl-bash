//! Expand a literal directory prefix for lookup without evaluating a shell word.
use super::Context;
use crate::shell::Shell;
use std::sync::atomic::AtomicBool;

pub(super) struct Search {
    pub prefixes: Vec<String>,
    // The expanded root and its original spelling when direxpand is off.
    preserve: Option<(String, String)>,
}

impl Search {
    pub fn new(sh: &Shell, ctx: &Context, raw: &str, cancel: Option<&AtomicBool>) -> Self {
        let value = ctx.prefix.replace('\\', "/");
        let mut search = Self {
            prefixes: vec![value.clone()],
            preserve: None,
        };
        let Some((head, tail)) = value.rsplit_once('/') else {
            return search;
        };
        let mut base = &sh.cwd;
        let mut anchor = String::new();
        let mut relative = head;
        let root_dir;
        let token = value.split('/').next().unwrap_or_default();
        let literal = raw.strip_prefix('"').unwrap_or(raw);
        if literal.starts_with(token)
            && (token.starts_with('$') || token == "~" && raw.starts_with('~'))
        {
            let variable = if token == "~" {
                "HOME"
            } else if let Some(name) = token.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
                name
            } else {
                &token[1..]
            };
            // Only plain variable names. No defaults, indexing or substitutions.
            let Some(dir) = crate::parser::is_name(variable)
                .then(|| sh.lookup(variable).and_then(|v| v.scalar()))
                .flatten()
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
            else {
                search.prefixes.clear();
                return search;
            };
            root_dir = crate::path::resolve(&sh.cwd, &dir);
            base = &root_dir;
            anchor = dir.replace('\\', "/");
            if !anchor.ends_with('/') {
                anchor.push('/');
            }
            if !sh.opts.shopt_enabled("direxpand") {
                search.preserve = Some((anchor.clone(), token.into()));
            }
            relative = head[token.len()..].trim_start_matches('/');
        }
        let parent = if relative.is_empty() && anchor.is_empty() {
            "/".to_owned()
        } else if relative.is_empty() {
            String::new()
        } else {
            format!("{relative}/")
        };
        let dirs = if !parent.is_empty()
            && sh.opts.shopt_enabled("dirspell")
            && !crate::path::resolve(base, &parent).is_dir()
        {
            crate::dirspell::directories(base, &parent, cancel)
        } else {
            vec![parent]
        };
        search.prefixes = dirs
            .into_iter()
            .map(|d| format!("{anchor}{d}{tail}"))
            .collect();
        search
    }

    pub fn render(
        &self,
        ctx: &Context,
        name: &str,
        dir: bool,
        complete: bool,
        noquote: bool,
        nospace: bool,
    ) -> String {
        if let Some((root, token)) = &self.preserve {
            if let Some(tail) = name.strip_prefix(root) {
                let slash = if ctx.prefix.contains('\\') && !ctx.prefix.contains('/') {
                    "\\"
                } else {
                    "/"
                };
                let mut result =
                    ctx.render(&format!("{slash}{tail}"), dir, complete, noquote, nospace);
                if token == "~" || noquote {
                    result.insert_str(0, token);
                } else if ctx.quote == Some('"') {
                    result.insert_str(1, token);
                } else if root.chars().any(|c| c.is_whitespace() || "*?[".contains(c)) {
                    result.insert_str(0, &format!("\"{token}\""));
                } else {
                    result.insert_str(0, token);
                }
                return result;
            }
        }
        ctx.render(name, dir, complete, noquote, nospace)
    }
}

/// Read an explicitly configured hosts file only. Do not resolve names, follow
/// include directives or retain stale candidates between Tab requests.
pub(super) fn hosts(
    sh: &Shell,
    value: &str,
    cancel: Option<&AtomicBool>,
    mut add: impl FnMut(String),
) {
    use std::io::Read;
    let Some((user, prefix)) = value.split_once('@') else {
        return;
    };
    let valid = |s: &str| s.chars().all(|c| c.is_alphanumeric() || ".-_".contains(c));
    if !valid(user) || !valid(prefix) {
        return;
    }
    let Some(file) = sh.get_str("HOSTFILE") else {
        return;
    };
    if file.is_empty() || file.replace('\\', "/").starts_with("//") {
        return;
    }
    let path = crate::path::resolve(&sh.cwd, &file);
    const LIMIT: u64 = 1 << 20;
    if !path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
    {
        return;
    }
    let Ok(input) = std::fs::File::open(path) else {
        return;
    };
    let mut text = String::new();
    if input.take(LIMIT + 1).read_to_string(&mut text).is_err() || text.len() as u64 > LIMIT {
        return;
    }
    let prefix = prefix.to_lowercase();
    for line in text.trim_start_matches('\u{feff}').lines() {
        if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return;
        }
        let mut fields = line
            .split('#')
            .next()
            .unwrap_or_default()
            .split_whitespace();
        if !fields
            .next()
            .is_some_and(|ip| ip.parse::<std::net::IpAddr>().is_ok())
        {
            continue;
        }
        for name in fields {
            if valid(name) && name.to_lowercase().starts_with(&prefix) {
                add(format!("{user}@{name}"));
            }
        }
    }
}
