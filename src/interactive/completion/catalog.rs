//! Decode only the selected record. The index and pool are trusted build
//! outputs. Explicit JSON input never supplies offsets or compressed bytes.
use super::{cli::string, rules::Rule};
use crate::runtime::json::{parse_fixture, J};

const INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.index"));
const POOL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.pool"));
const DATA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.rules"));

pub(super) fn builtin_names() -> impl Iterator<Item = &'static str> {
    INDEX
        .chunks_exact(4)
        .map(|b| std::str::from_utf8(token(b)).unwrap())
}

fn offset(b: &[u8]) -> usize {
    u16::from_le_bytes([b[0], b[1]]) as usize
}
fn token(b: &[u8]) -> &'static [u8] {
    let tail = &POOL[offset(b)..];
    &tail[..tail.iter().position(|&c| c == 0).unwrap()]
}

#[inline(never)]
fn record(command: &str) -> Option<usize> {
    let mut lo = 0;
    let mut hi = INDEX.len() / 4;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let entry = &INDEX[mid * 4..];
        match token(entry).cmp(command.as_bytes()) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                return Some(offset(&entry[2..]));
            }
        }
    }
    None
}

// The first group contains the bundled tools, including aliases. An explicit
// executable path might select an unrelated program with the same name.
pub(super) fn bundled_tool(command: &str) -> bool {
    const END: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.tools-end"));
    record(command).is_some_and(|pos| pos < offset(END))
}

fn decode(command: &str) -> Option<String> {
    let mut src = &DATA[record(command)?..];
    let mut bytes = Vec::new();
    loop {
        match src[0] {
            0 => return String::from_utf8(bytes).ok(),
            255 => {
                bytes.extend_from_slice(token(&src[1..]));
                src = &src[3..];
            }
            c => {
                bytes.push(c);
                src = &src[1..];
            }
        }
    }
}

pub(super) fn builtin(command: &str) -> Option<Rule> {
    let input = decode(command)?;
    let obj = parse_fixture(&input).ok()?;
    parse(&obj, command).ok().flatten()
}

pub(super) fn field<'a>(v: &'a J, k: &str) -> Option<&'a J> {
    let J::Obj(obj) = v else { return None };
    obj.iter().find(|(name, _)| &**name == k).map(|(_, v)| v)
}
pub(super) fn array<'a>(v: &'a J, k: &str) -> Result<&'a [J], String> {
    match field(v, k) {
        Some(J::Arr(a)) => Ok(a),
        None => Ok(&[]),
        _ => Err(format!("expected array {k}")),
    }
}
pub(super) fn strings(v: &J, k: &str) -> Result<Vec<String>, String> {
    array(v, k)?.iter().map(string).collect()
}
fn label(v: &J) -> Result<String, String> {
    string(field(v, "name").unwrap_or(v))
}
fn description(r: &mut Rule, v: &J, key: &str) -> Result<(), String> {
    if let Some(s) = field(v, "description") {
        r.descriptions.insert(key.into(), string(s)?);
    }
    Ok(())
}
pub(super) fn fields(v: &J, allowed: &str) -> Result<(), String> {
    let J::Obj(o) = v else {
        return Err("expected object".into());
    };
    for (k, _) in o.iter() {
        if !allowed.split_ascii_whitespace().any(|s| s == &**k) {
            return Err(format!("unknown field {k:?}"));
        }
    }
    Ok(())
}
pub(super) fn command(s: &str) -> Result<(), String> {
    let stem = s.split('.').next().unwrap().to_ascii_uppercase();
    if s.is_empty()
        || s.len() > 64
        || s.starts_with(['.', '-'])
        || s.ends_with('.')
        || !s.chars().all(|c| c.is_alphanumeric() || "_-.+".contains(c))
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|v| v.chars().count() == 1 && "0123456789¹²³".contains(v))
        })
        || super::rules::name(s) != s
    {
        return Err(format!("invalid or reserved command {s:?}"));
    }
    Ok(())
}
fn flag(v: &J, key: &str) -> Result<bool, String> {
    match field(v, key) {
        None => Ok(false),
        Some(J::Bool(b)) => Ok(*b),
        _ => Err(format!("expected boolean {key}")),
    }
}
fn unique(items: &[String], k: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    if items.len() > 512 || items.iter().any(|x| !seen.insert(x)) {
        return Err(format!("duplicate or too many {k}"));
    }
    Ok(())
}
fn option(r: &mut Rule, o: &J) -> Result<(), String> {
    if !matches!(o, J::Str(_)) {
        fields(
            o,
            "name names description repeatable attached takes values requires",
        )?
    }
    let keys = if field(o, "names").is_some() {
        if field(o, "name").is_some() {
            return Err("use name or names".into());
        }
        strings(o, "names")?
    } else {
        vec![label(o)?]
    };
    if keys.is_empty() || keys.len() > 8 {
        return Err("expected 1..8 names".into());
    }
    let repeat = flag(o, "repeatable")?;
    let attached = flag(o, "attached")?;
    let values = strings(o, "values")?;
    unique(&values, "values")?;
    let requires = strings(o, "requires")?;
    unique(&requires, "requires")?;
    let takes = field(o, "takes").map(string).transpose()?;
    if field(o, "values").is_some() && (values.is_empty() || takes.is_some())
        || attached && values.is_empty()
    {
        return Err("expected nonempty values or takes; attached needs values".into());
    }
    for key in &keys {
        if !key.starts_with(['-', '/'])
            || key == "/"
            || key.starts_with('/') && key[1..].contains('/')
            || key == "-"
            || key == "--"
            || key.contains('=')
            || key.chars().any(char::is_whitespace)
            || r.spellings.insert(key.clone(), keys[0].clone()).is_some()
        {
            return Err(format!("invalid or duplicate option {key:?}"));
        }
        description(r, o, key)?;
        if repeat {
            r.repeat.push(key.clone())
        }
        if !requires.is_empty() {
            r.requires.insert(key.clone(), requires.clone());
        }
        if !attached && (!values.is_empty() || takes.is_some()) {
            r.value_options.push(key.clone())
        }
        match takes.as_deref() {
            Some("file") => r.file_options.push(key.clone()),
            Some("directory") => r.dir_options.push(key.clone()),
            Some("text") | None => {}
            _ => return Err("bad value type".into()),
        }
        if !values.is_empty() {
            r.enums.insert(key.clone(), values.clone());
        }
        r.options.push(key.clone());
    }
    Ok(())
}
fn node(v: &J, mut r: Rule, depth: usize) -> Result<Rule, String> {
    if depth > 8 {
        return Err("subcommands exceed depth 8".into());
    }
    if depth > 0 {
        fields(
            v,
            "name description options files positions subcommands exclusive",
        )?
    }
    if let Some(f) = field(v, "files") {
        (r.files, r.directories) = match string(f)?.as_str() {
            "paths" => (true, false),
            "directories" => (true, true),
            "never" => (false, false),
            _ => return Err("bad files policy".into()),
        }
    }
    r.positions.extend(strings(v, "positions")?);
    unique(&r.positions, "positions")?;
    for (i, o) in array(v, "options")?.iter().enumerate() {
        option(&mut r, o).map_err(|e| format!(".options[{i}]: {e}"))?;
    }
    if r.options.len() > 512 {
        return Err("too many options".into());
    }
    for (key, req) in &r.requires {
        if req
            .iter()
            .any(|k| !r.spellings.contains_key(k) || r.spellings.get(k) == r.spellings.get(key))
        {
            return Err(format!("bad requires for {key}"));
        }
    }
    for group in array(v, "exclusive")? {
        let J::Arr(items) = group else {
            return Err("bad exclusive group".into());
        };
        let names = items
            .iter()
            .map(|x| {
                r.spellings
                    .get(&string(x)?)
                    .cloned()
                    .ok_or_else(|| "unknown exclusive option".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        if names.len() < 2 {
            return Err("exclusive needs two options".into());
        }
        unique(&names, "exclusive options")?;
        r.exclusive.push(names)
    }
    for (i, child) in array(v, "subcommands")?.iter().enumerate() {
        let key = label(child)?;
        if key.starts_with('-')
            || key.chars().any(char::is_whitespace)
            || r.children.contains_key(&key)
        {
            return Err(format!(".subcommands[{i}]: invalid or duplicate name"));
        }
        description(&mut r, child, &key)?;
        let base = Rule {
            files: r.files,
            directories: r.directories,
            ..Default::default()
        };
        let sub = node(child, base, depth + 1).map_err(|e| format!(".subcommands[{i}]{e}"))?;
        r.children.insert(key.clone(), sub);
        r.subcommands.push(key);
    }
    Ok(r)
}
pub(super) fn names(v: &J) -> Result<Vec<String>, String> {
    fields(v,"schema command aliases options files positions subcommands exclusive extends tests generator")?;
    if !matches!(field(v,"schema"),Some(J::Num(n,_)) if *n==1.0) {
        return Err("expected schema 1".into());
    }
    let mut names = vec![string(field(v, "command").ok_or("missing command")?)?];
    names.extend(strings(v, "aliases")?);
    unique(&names, "names")?;
    for k in &names {
        command(k)?
    }
    Ok(names)
}
pub(super) fn compile(v: &J, cmd: &str, base: Rule) -> Result<Rule, String> {
    let mut r = node(v, base, 0)?;
    r.command = cmd.into();
    r.source = "builtin".into();
    r.version = "1".into();
    r.enabled = true;
    Ok(r)
}
pub(super) fn parse(v: &J, cmd: &str) -> Result<Option<Rule>, String> {
    if !names(v)?.iter().any(|s| s == cmd) {
        return Ok(None);
    }
    compile(v, cmd, Rule::default()).map(Some)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_and_roundtrip() {
        let mut all = std::collections::BTreeSet::new();
        for (group, src) in [
            ("applets", include_str!("../../../completions/applets.json")),
            ("shell", include_str!("../../../completions/shell.json")),
            (
                "external",
                include_str!("../../../completions/external.json"),
            ),
        ] {
            let J::Arr(rows) = parse_fixture(src).unwrap() else {
                panic!()
            };
            let mut entries = Vec::new();
            for v in rows.iter() {
                for name in std::iter::once(label(field(v, "command").unwrap()).unwrap())
                    .chain(strings(v, "aliases").unwrap())
                {
                    assert!(all.insert(name.clone()));
                    assert_eq!(
                        parse(v, &name).unwrap().unwrap(),
                        builtin(&name).unwrap(),
                        "{name}"
                    );
                    entries.push(name);
                }
            }
            entries.sort();
            if group == "applets" {
                assert_eq!(entries.len(), 101);
            }
            if group == "external" {
                assert_eq!(entries.len(), 18);
            }
        }
        assert_eq!(all.len() * 4, INDEX.len());
        assert!(builtin("not-installed").is_none());
    }
}
