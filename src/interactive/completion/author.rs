//! Local declarative rules. Inheritance never opens a second file.
use super::{
    catalog::{self, array, field, fields, strings},
    cli::{json, string},
    project,
    rules::{self, Policy, Rule},
    Context,
};
use crate::runtime::json::{parse_rule, J};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(super) fn read(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    if !fs::metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Err("expected regular file".into());
    }
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    if !f.metadata().is_ok_and(|m| m.is_file()) {
        return Err("expected regular file".into());
    }
    f.take(65537)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > 65536 {
        return Err("exceeds 64 KiB".into());
    }
    Ok(text)
}
fn resolve(rows: &BTreeMap<String, &J>, cmd: &str) -> Result<Rule, String> {
    let mut chain = Vec::<&J>::new();
    let mut name = cmd.to_owned();
    loop {
        let row = *rows
            .get(&name)
            .ok_or_else(|| format!("missing rule {name:?}"))?;
        if chain.len() >= 8 || chain.iter().any(|v| std::ptr::eq(*v, row)) {
            return Err("cyclic inheritance or depth exceeds 8".into());
        }
        chain.push(row);
        let Some(parent) = field(row, "extends") else {
            break;
        };
        name = string(parent)?;
    }
    chain
        .into_iter()
        .rev()
        .try_fold(Rule::default(), |base, v| catalog::compile(v, cmd, base))
}
pub(super) fn cases(v: &J, r: &Rule, run: bool) -> Result<usize, String> {
    let tests = array(v, "tests")?;
    if tests.len() > 128 {
        return Err("too many tests".into());
    }
    for (i, t) in tests.iter().enumerate() {
        fields(t, "line candidates")?;
        let line = string(field(t, "line").ok_or("missing test line")?)?;
        if field(t, "candidates").is_none() {
            return Err("missing candidates".into());
        }
        let expected = strings(t, "candidates")?;
        let args = Context::arguments(&line, line.len());
        if args
            .words
            .get(rules::command_index(&args))
            .is_none_or(|s| rules::name(s) != r.command)
        {
            return Err(format!("tests[{i}] wrong command"));
        }
        if run {
            let mut d = rules::decide(
                &args,
                &Policy::new("static", ""),
                std::slice::from_ref(r),
                false,
            );
            d.edit(&line, line.len(), &Context::parse(&line, line.len()), &args);
            if d.candidates != expected {
                return Err(format!(
                    "tests[{i}] expected {expected:?}, got {:?}",
                    d.candidates
                ));
            }
        }
    }
    Ok(tests.len())
}
fn parse(text: &str, cmd: &str, strict: bool, run: bool) -> Result<(Rule, usize), String> {
    if text.len() > 65536 {
        return Err("exceeds 64 KiB".into());
    }
    let data = parse_rule(text.trim_start_matches('\u{feff}'))?;
    let list = match &data {
        J::Arr(a) => a.as_slice(),
        _ => std::slice::from_ref(&data),
    };
    if list.len() > 128 {
        return Err("more than 128 rules".into());
    }
    let mut rows = BTreeMap::new();
    let mut primary = Vec::new();
    for (i, v) in list.iter().enumerate() {
        let names = catalog::names(v).map_err(|e| format!("[{i}] {e}"))?;
        primary.push(names[0].clone());
        for k in names {
            if rows.insert(k, v).is_some() {
                return Err("duplicate command or alias".into());
            }
        }
        if let Some(g) = field(v, "generator") {
            fields(g, "version sha256 source")?;
            if !matches!(field(g,"version"),Some(J::Num(n,_)) if *n==1.)
                || !matches!(field(g,"source"),Some(J::Str(s)) if matches!(&**s,"help"|"man"))
                || !matches!(field(g,"sha256"),Some(J::Str(s)) if s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit()))
            {
                return Err("invalid generator metadata".into());
            }
        }
    }
    if strict && !primary.iter().any(|s| s == cmd) {
        return Err("filename must match command".into());
    }
    let mut count = 0;
    let mut result = None;
    for (i, k) in primary.iter().enumerate() {
        let r = resolve(&rows, k).map_err(|e| format!("[{i}]{e}"))?;
        count += cases(rows[k], &r, run).map_err(|e| format!("[{i}].tests: {e}"))?;
        if k == cmd {
            result = Some(r)
        }
    }
    let rule = match result {
        Some(r) => r,
        None => resolve(&rows, cmd)?,
    };
    Ok((rule, count))
}
fn error(path: &Path, e: String) -> String {
    format!("{}: $ {e}", path.display())
        .chars()
        .filter(|c| !c.is_control())
        .take(1024)
        .collect()
}
pub(super) fn preview(file: &str, cmd: &str) -> Result<Rule, String> {
    let path = PathBuf::from(crate::path::to_native(file));
    read(&path)
        .and_then(|s| parse(&s, cmd, false, false))
        .map(|p| p.0)
        .map_err(|e| error(&path, e))
}
pub(super) fn check(file: &str, run: bool) -> Result<String, String> {
    let path = PathBuf::from(crate::path::to_native(file));
    let cmd = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".json"))
        .ok_or("expected command.json")?;
    let (_, n) = read(&path)
        .and_then(|s| parse(&s, cmd, true, run))
        .map_err(|e| error(&path, e))?;
    if run && n == 0 {
        return Err("no tests".into());
    }
    Ok(if run {
        format!("{n} tests passed")
    } else {
        format!("{cmd} valid")
    })
}
pub(super) fn home() -> Option<PathBuf> {
    let s = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    project::local(Path::new(&crate::path::to_native(&s)))
}
const USER: &str = "completions";
const GENERATED: &str = "completions-generated";
pub(super) fn output(
    cmd: &str,
    text: String,
    generated: bool,
    save: bool,
) -> Result<String, String> {
    parse(&text, cmd, true, false)?;
    if !save {
        return Ok(text);
    }
    let mut path = home().ok_or("expected absolute local HOME")?;
    for part in [".fsh", if generated { GENERATED } else { USER }] {
        path.push(part);
        if let Err(e) = fs::create_dir(&path) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e.to_string());
            }
        }
        project::local(&path).ok_or("expected local directory without links")?;
    }
    path.push(format!("{cmd}.json"));
    let mut f = fs::File::create_new(&path).map_err(|e| error(&path, e.to_string()))?;
    f.write_all(text.as_bytes())
        .map_err(|e| error(&path, e.to_string()))?;
    Ok(path.display().to_string())
}
pub(super) fn init(cmd: &str, save: bool) -> Result<String, String> {
    catalog::command(cmd)?;
    let text = format!(
        r#"{{
  "schema": 1,
  "command": {},
  "files": "never",
  "options": [{{"names":["--help","-h"],"description":"Show help"}}],
  "tests": [{{"line":{},"candidates":["--help"]}}]
}}"#,
        json(cmd),
        json(&format!("{cmd} --h"))
    );
    output(cmd, text, false, save)
}

// Bound last-known-good data by raw input size, independent of expanded aliases.
#[derive(Default, Clone)]
pub(in crate::interactive) struct Local(Arc<Mutex<State>>, Arc<super::packages::Lookup>);
#[derive(Default)]
struct State {
    good: VecDeque<(PathBuf, String)>,
    warning: Option<String>,
}
impl Local {
    pub(super) fn notice(&self, message: &str) {
        self.0.lock().unwrap().warning = Some(message.into());
    }
    pub(in crate::interactive) fn warning(&self) -> Option<String> {
        self.0.lock().unwrap().warning.take()
    }
    pub(super) fn lookup(&self, cmd: &str, p: &Policy) -> Vec<Rule> {
        if catalog::command(cmd).is_err() || p.mode == "off" {
            return vec![];
        }
        let Some(root) = home() else { return vec![] };
        let mut found = Vec::new();
        for (layer, dir) in [("user", USER), ("generated", GENERATED)] {
            if p.blocked(cmd, layer) {
                continue;
            }
            let path = root.join(".fsh").join(dir).join(format!("{cmd}.json"));
            let local = project::local(&path);
            let parsed = local
                .as_ref()
                .map(|path| read(path).and_then(|s| Ok((parse(&s, cmd, true, false)?.0, s))));
            let mut state = self.0.lock().unwrap();
            let old = state
                .good
                .iter()
                .position(|(k, _)| k == &path)
                .and_then(|i| state.good.remove(i));
            let Some(parsed) = parsed else { continue };
            let (mut r, text) = match parsed {
                Ok(ok) => ok,
                Err(e) => {
                    state.warning = Some(error(&path, e));
                    let Some((_, s)) = old else { continue };
                    state.good.push_back((path, s.clone()));
                    drop(state);
                    let Ok((mut rule, _)) = parse(&s, cmd, true, false) else {
                        continue;
                    };
                    rule.source = layer.into();
                    found.push(rule);
                    continue;
                }
            };
            r.source = layer.into();
            if state.good.len() == 16 {
                state.good.pop_front();
            }
            state.good.push_back((path, text));
            found.push(r);
        }
        if !p.blocked(cmd, "installed") {
            match self.1.installed(&root, cmd) {
                Ok(Some(rule)) => found.push(rule),
                Err(e) => self.0.lock().unwrap().warning = Some(format!("completion {cmd}: {e}")),
                _ => {}
            }
        }
        found
    }
}
