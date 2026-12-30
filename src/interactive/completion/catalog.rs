//! Decode only the selected record. The index and pool are trusted build
//! outputs. Explicit JSON input never supplies offsets or compressed bytes.
use super::{cli::string, rules::Rule};
use crate::applets::jq::{parse_fixture, J};

const INDEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.index"));
const POOL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.pool"));
const DATA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/completion.rules"));

fn offset(b: &[u8]) -> usize {
    u16::from_le_bytes([b[0], b[1]]) as usize
}
fn token(b: &[u8]) -> &'static [u8] {
    let tail = &POOL[offset(b)..];
    &tail[..tail.iter().position(|&c| c == 0).unwrap()]
}

#[inline(never)]
fn decode(command: &str) -> Option<String> {
    let mut lo = 0;
    let mut hi = INDEX.len() / 4;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let entry = &INDEX[mid * 4..];
        match token(entry).cmp(command.as_bytes()) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                let mut src = &DATA[offset(&entry[2..])..];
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
        }
    }
    None
}

pub(super) fn builtin(command: &str) -> Option<Rule> {
    let input = decode(command)?;
    let obj = parse_fixture(&input).ok()?;
    parse(&obj, command).ok().flatten()
}

fn field<'a>(v: &'a J, k: &str) -> Option<&'a J> {
    let J::Obj(obj) = v else { return None };
    obj.iter().find(|(name, _)| &**name == k).map(|(_, v)| v)
}
fn array<'a>(v: &'a J, k: &str) -> Result<&'a [J], String> {
    match field(v, k) {
        Some(J::Arr(a)) => Ok(a),
        None => Ok(&[]),
        _ => Err(format!("expected array {k}")),
    }
}
fn strings(v: &J, k: &str) -> Result<Vec<String>, String> {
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
fn node(v: &J) -> Result<Rule, String> {
    let mut r = Rule {
        positions: strings(v, "positions")?,
        ..Rule::default()
    };
    for o in array(v, "options")? {
        let key = label(o)?;
        if !key.starts_with('-') || r.options.contains(&key) {
            return Err("bad option".into());
        }
        description(&mut r, o, &key)?;
        if matches!(field(o, "repeatable"), Some(J::Bool(true))) {
            r.repeat.push(key.clone());
        }
        let values = strings(o, "values")?;
        if !values.is_empty() || field(o, "takes").is_some() {
            if !matches!(field(o, "attached"), Some(J::Bool(true))) {
                r.value_options.push(key.clone());
            }
            if let Some(t) = field(o, "takes") {
                match string(t)?.as_str() {
                    "file" => r.file_options.push(key.clone()),
                    "text" => {}
                    _ => return Err("bad value type".into()),
                }
            }
            if !values.is_empty() {
                r.enums.insert(key.clone(), values);
            }
        }
        r.options.push(key);
    }
    for group in array(v, "exclusive")? {
        let J::Arr(items) = group else {
            return Err("bad exclusive group".into());
        };
        r.exclusive
            .push(items.iter().map(string).collect::<Result<_, _>>()?);
    }
    Ok(r)
}
pub(super) fn parse(v: &J, command: &str) -> Result<Option<Rule>, String> {
    if !matches!(field(v,"schema"),Some(J::Num(n,_)) if *n==1.0) {
        return Err("expected schema 1".into());
    }
    let primary = string(field(v, "command").ok_or("missing command")?)?;
    if primary != command && !strings(v, "aliases")?.iter().any(|s| s == command) {
        return Ok(None);
    }
    let mut r = node(v)?;
    r.command = command.into();
    r.source = "builtin".into();
    r.version = "1".into();
    r.enabled = true;
    match string(field(v, "files").ok_or("missing files")?)?.as_str() {
        "paths" => r.files = true,
        "directories" => {
            r.files = true;
            r.directories = true;
        }
        "never" => {}
        _ => return Err("bad files policy".into()),
    }
    for child in array(v, "subcommands")? {
        let k = label(child)?;
        description(&mut r, child, &k)?;
        r.children.insert(k.clone(), node(child)?);
        r.subcommands.push(k);
    }
    Ok(Some(r))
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
                assert_eq!(entries.join(" "), crate::applets::names());
            }
            if group == "external" {
                assert_eq!(entries.len(), 10);
            }
        }
        assert_eq!(all.len() * 4, INDEX.len());
        assert!(builtin("not-installed").is_none());
    }
}
