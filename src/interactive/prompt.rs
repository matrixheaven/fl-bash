use crate::shell::{Flow, Io, Shell, Value};

#[derive(Default)]
pub(super) struct Prompt {
    pub plain: String,
    #[cfg(windows)]
    pub styled: String,
}

pub(super) fn before_primary(sh: &mut Shell, io: &mut Io) -> Option<i32> {
    let commands = match sh.lookup("PROMPT_COMMAND").map(|v| &v.val) {
        Some(Value::Arr(items)) => items.values().cloned().collect(),
        _ => sh.get_str("PROMPT_COMMAND").into_iter().collect::<Vec<_>>(),
    };
    let saved = sh.status;
    for cmd in commands {
        if cmd.is_empty() {
            continue;
        }
        sh.status = saved;
        if let Err(Flow::Exit(code)) = sh.run_source_incremental(&cmd, io, true, false, None) {
            return Some(code);
        }
    }
    sh.status = saved;
    None
}

pub(super) fn render(sh: &Shell, _io: &Io, continued: bool) -> Prompt {
    let mut result = Prompt::default();
    let (name, default) = if continued {
        ("PS2", "> ")
    } else {
        ("PS1", "fsh \\W\\$ ")
    };
    let source = sh.get_str(name).unwrap_or_else(|| default.into());
    let mut visible = true;
    let mut it = source.chars().peekable();
    let mut add = |s: &str, visible| {
        #[cfg(windows)]
        result.styled.push_str(s);
        if visible {
            result.plain.extend(
                s.chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t' | '\x1b')),
            );
        }
    };
    while let Some(c) = it.next() {
        let mut one = [0u8; 4];
        if c == '$' && sh.opts.shopt_enabled("promptvars") {
            let val = match it.peek() {
                Some('?') => {
                    it.next();
                    Some(sh.status.to_string())
                }
                Some('$') => {
                    it.next();
                    Some(std::process::id().to_string())
                }
                Some('{') => {
                    it.next();
                    let mut name = String::new();
                    while it.peek().is_some_and(|&c| c != '}') {
                        name.push(it.next().unwrap());
                    }
                    if it.next().is_some() && crate::parser::is_name(&name) {
                        Some(sh.get_str(&name).unwrap_or_default())
                    } else {
                        Some(format!("{}{{{name}}}", '$'))
                    }
                }
                Some(c) if c.is_ascii_alphabetic() || *c == '_' => {
                    let mut name = String::new();
                    while it
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                    {
                        name.push(it.next().unwrap());
                    }
                    Some(sh.get_str(&name).unwrap_or_default())
                }
                _ => None,
            };
            add(val.as_deref().unwrap_or("$"), visible);
        } else if c != '\\' {
            add(c.encode_utf8(&mut one), visible);
        } else {
            let next = it.next().unwrap_or('\\');
            match next {
                '[' => visible = false,
                ']' => visible = true,
                'n' => add("\n", visible),
                'r' => add("\r", visible),
                't' => add("\t", visible),
                'e' => add("\x1b", visible),
                'a' => add("\x07", visible),
                's' => add("fsh", visible),
                '\\' => add("\\", visible),
                '$' => {
                    #[cfg(unix)]
                    let root = unsafe { libc::geteuid() == 0 };
                    #[cfg(not(unix))]
                    let root = false;
                    add(if root { "#" } else { "$" }, visible);
                }
                'u' => add(
                    &sh.get_str("USER")
                        .or_else(|| sh.get_str("USERNAME"))
                        .unwrap_or_default(),
                    visible,
                ),
                'h' | 'H' => {
                    let host = sh
                        .get_str("HOSTNAME")
                        .or_else(|| sh.get_str("COMPUTERNAME"))
                        .unwrap_or_default();
                    add(
                        if next == 'H' {
                            &host
                        } else {
                            host.split('.').next().unwrap_or("")
                        },
                        visible,
                    );
                }
                'w' | 'W' => {
                    let cwd = crate::path::to_posix(&sh.cwd);
                    let home = super::home(sh).map(|p| crate::path::to_posix(&p));
                    let expanded = match home.as_deref() {
                        Some(h) if cwd == h => "~".into(),
                        Some(h)
                            if cwd
                                .strip_prefix(h)
                                .is_some_and(|tail| tail.starts_with('/')) =>
                        {
                            format!("~{}", &cwd[h.len()..])
                        }
                        _ => cwd,
                    };
                    let tail = expanded
                        .rsplit('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&expanded);
                    add(if next == 'W' { tail } else { &expanded }, visible);
                }
                d @ '0'..='7' => {
                    let mut oct = d as u32 - '0' as u32;
                    for _ in 0..2 {
                        if let Some(&d @ '0'..='7') = it.peek() {
                            it.next();
                            oct = oct * 8 + d as u32 - '0' as u32;
                        }
                    }
                    add((oct as u8 as char).encode_utf8(&mut one), visible);
                }
                c => {
                    add("\\", visible);
                    add(c.encode_utf8(&mut one), visible);
                }
            }
        }
    }
    if result.plain.contains('\x1b') {
        result.plain = visible_text(&result.plain);
    }
    result
}

// Some prompts embed raw SGR colors (including through variables) without
// Readline's nonprinting markers. Keep escape bytes out of the cell count.
fn visible_text(text: &str) -> String {
    let mut visible = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            visible.push(c);
        } else if chars.next_if_eq(&'[').is_some() {
            for part in chars.by_ref() {
                if ('@'..='~').contains(&part) { break; }
            }
        }
    }
    visible
}

#[cfg(test)]
mod tests {
    #[test]
    fn colors_are_not_columns() {
        assert_eq!(super::visible_text("\x1b[38;5;33m中\x1b[0m\n> "), "中\n> ");
    }
}
