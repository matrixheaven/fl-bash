//! Conservative help/man text importer. No subprocess or shell expansion.
use super::{
    author, catalog,
    cli::{array, json},
    project,
};
use std::{io::Write, path::PathBuf};

fn plain(input: &str) -> String {
    let mut chars = input.chars().peekable();
    let mut s = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    chars.by_ref().find(|x| ('@'..='~').contains(x));
                }
                Some(']') => {
                    while let Some(x) = chars.next() {
                        if x == '\x07' || x == '\x1b' && chars.next() == Some('\\') {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\x08' => {
                if !s.ends_with('\n') {
                    s.pop();
                }
            }
            '\t' => s.push_str("  "),
            '\n' => s.push(c),
            _ if !c.is_control() => s.push(c),
            _ => {}
        }
    }
    s
}
#[derive(Default)]
struct OptionLine {
    names: Vec<String>,
    values: Vec<String>,
    desc: String,
    takes: bool,
    attached: bool,
}
impl OptionLine {
    fn encode(self) -> String {
        let mut parts = vec![format!("\"names\":{}", array(&self.names))];
        if self.attached {
            parts.push("\"attached\":true".into());
        }
        if !self.values.is_empty() {
            parts.push(format!("\"values\":{}", array(&self.values)))
        } else if self.takes {
            parts.push("\"takes\":\"text\"".into())
        }
        if !self.desc.is_empty() {
            parts.push(format!("\"description\":{}", json(&self.desc)))
        }
        format!("{{{}}}", parts.join(","))
    }
}
fn warn(i: usize) {
    let _ = writeln!(
        std::io::stderr().lock(),
        "warning: line {i}: ambiguous or truncated input; review draft"
    );
}
pub(super) fn run(cmd: &str, from: &str, file: &str, save: bool) -> Result<String, String> {
    catalog::command(cmd)?;
    let source = match from {
        "--from-help" => "help",
        "--from-man" => "man",
        _ => return Err("expected --from-help or --from-man".into()),
    };
    let path = PathBuf::from(crate::path::to_native(file));
    let input = author::read(&path)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut options = Vec::<OptionLine>::new();
    let mut continuation = false;
    let text = plain(&input);
    if !text.ends_with('\n') {
        warn(text.lines().count())
    }
    for (i, line) in text.lines().enumerate() {
        let s = line.trim();
        if !s.starts_with('-') {
            if continuation && !s.is_empty() && s != line {
                let prev = options.last_mut().unwrap();
                if !prev.desc.is_empty() {
                    prev.desc.push(' ')
                }
                prev.desc.push_str(s);
                if prev.desc.len() > 256 {
                    warn(i + 1);
                    while prev.desc.len() > 256 {
                        prev.desc.pop();
                    }
                }
            } else {
                continuation = false
            }
            continue;
        }
        continuation = false;
        let mut opt = OptionLine::default();
        let mut rest = s;
        while rest.starts_with('-') {
            let n = rest
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
                .count();
            let key = &rest[..n];
            if key.trim_start_matches('-').is_empty() || !seen.insert(key) {
                warn(i + 1);
                break;
            }
            opt.names.push(key.into());
            rest = &rest[n..];
            if let Some(tail) = rest.strip_prefix(',').or_else(|| rest.strip_prefix('|')) {
                rest = tail.trim_start()
            } else if rest.starts_with(" -") && !rest.starts_with(" -- ") {
                rest = rest.trim_start()
            } else {
                break;
            }
        }
        if opt.names.is_empty() {
            continue;
        }
        let optional = rest.starts_with("[=");
        let tail = rest.trim_start_matches([' ', '=', '[']);
        if let Some(body) = tail.strip_prefix('{') {
            if let Some((list, end)) = body.split_once('}') {
                opt.values = list
                    .split([',', '|'])
                    .map(|x| x.trim().to_owned())
                    .collect();
                if optional && !end.starts_with(']') {
                    warn(i + 1)
                }
                if optional {
                    opt.attached = true;
                }
                rest = end.trim_start_matches(']');
            } else {
                warn(i + 1);
                rest = ""
            }
        } else {
            let token = tail.split_whitespace().next().unwrap_or("");
            if token.starts_with('<')
                || rest.starts_with('=')
                || !rest.starts_with("  ")
                    && token.len() > 1
                    && token.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            {
                if token.is_empty() || token.starts_with('<') && !token.ends_with('>') {
                    warn(i + 1)
                }
                opt.takes = true;
                rest = &tail[token.len()..];
            } else if !rest.is_empty() && !rest.starts_with("  ") {
                warn(i + 1)
            }
        }
        opt.desc = rest.trim().into();
        if opt.desc.len() > 256 {
            warn(i + 1);
            while opt.desc.len() > 256 {
                opt.desc.pop();
            }
        }
        options.push(opt);
        continuation = true;
    }
    if options.is_empty() {
        return Err("no recognizable options".into());
    }
    let opts = options
        .into_iter()
        .map(OptionLine::encode)
        .collect::<Vec<_>>()
        .join(",\n    ");
    let output = format!(
        r#"{{
  "schema": 1,
  "command": {},
  "generator": {{"version":1,"source":"{source}","sha256":"{}"}},
  "files": "paths",
  "options": [
    {opts}
  ]
}}"#,
        json(cmd),
        project::digest(input.as_bytes())
    );
    author::output(cmd, output, true, save)
}
