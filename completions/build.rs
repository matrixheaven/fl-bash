//! Deterministic, data-only compiler. All offsets are checked before narrowing.
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

fn text(v: &Value) -> &str {
    let s = v.as_str().expect("expected string");
    assert!(
        !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control),
        "invalid string {s:?}"
    );
    s
}
fn list<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .map_or(&[], |a| a.as_array().expect("expected array"))
}
fn unique(v: &Value, k: &str) {
    let mut seen = BTreeSet::new();
    for a in list(v, k) {
        assert!(seen.insert(text(a)), "duplicate {a}");
    }
}
fn fields(v: &Value, allowed: &str) {
    for k in v.as_object().expect("expected object").keys() {
        assert!(
            allowed.split_whitespace().any(|x| x == k),
            "unknown field {k}"
        );
    }
}
fn validate(v: &Value, depth: usize) {
    assert!(depth <= 8, "subcommands exceed depth 8");
    fields(
        v,
        if depth == 0 {
            "schema command aliases files options positions subcommands exclusive"
        } else {
            "name description options positions exclusive subcommands files"
        },
    );
    if let Some(files) = v.get("files") {
        assert!(matches!(text(files), "never" | "paths" | "directories"));
    }
    unique(v, "positions");
    let mut names = BTreeSet::new();
    for o in list(v, "options") {
        let key = if o.is_string() {
            text(o)
        } else {
            fields(o, "name description takes values repeatable attached");
            if let Some(d) = o.get("description") {
                text(d);
            }
            if let Some(t) = o.get("takes") {
                assert!(
                    matches!(text(t), "file" | "directory" | "text") && o.get("values").is_none()
                );
            }
            if let Some(r) = o.get("repeatable") {
                assert!(r.is_boolean());
            }
            if let Some(a) = o.get("attached") {
                assert!(a == true && o.get("values").is_some());
            }
            unique(o, "values");
            if o.get("values").is_some() {
                assert!(!list(o, "values").is_empty());
            }
            text(&o["name"])
        };
        assert!(
            key.starts_with(['-', '/'])
                && key.len() > 1
                && !key.contains([' ', '='])
                && names.insert(key),
            "bad option {key}"
        );
    }
    for g in list(v, "exclusive") {
        let group = g.as_array().unwrap();
        let mut seen = BTreeSet::new();
        assert!(
            group.len() > 1
                && group
                    .iter()
                    .all(|x| names.contains(text(x)) && seen.insert(text(x))),
            "invalid exclusive group {g}"
        );
    }
    let mut subs = BTreeSet::new();
    for child in list(v, "subcommands") {
        assert!(subs.insert(text(&child["name"])));
        if let Some(d) = child.get("description") {
            text(d);
        }
        validate(child, depth + 1);
    }
}

fn offset(n: usize) -> u16 {
    n.try_into()
        .expect("completion segment exceeds 65535 bytes")
}

#[derive(Default)]
struct Pool {
    strings: BTreeMap<String, u16>,
    bytes: Vec<u8>,
}
impl Pool {
    fn intern(&mut self, s: &str) -> u16 {
        *self.strings.entry(s.into()).or_insert_with(|| {
            let at = offset(self.bytes.len());
            self.bytes.extend(s.as_bytes());
            self.bytes.push(0);
            at
        })
    }
    // JSON punctuation and scalar literals are ASCII. Replace each complete
    // JSON string token (including quotes) with a tag and a pool offset.
    fn encode(&mut self, json: &str, body: &mut Vec<u8>) {
        let mut it = json.bytes().enumerate();
        while let Some((start, c)) = it.next() {
            if c != b'"' {
                body.push(c);
                continue;
            }
            while let Some((end, b)) = it.next() {
                if b == b'\\' {
                    it.next();
                    continue;
                }
                if b == b'"' {
                    body.push(0xff);
                    body.extend(self.intern(&json[start..=end]).to_le_bytes());
                    break;
                }
            }
        }
        body.push(0);
    }
}
pub fn compile(out: &Path) {
    let mut pool = Pool::default();
    let mut body = Vec::new();
    let mut index = BTreeMap::new();
    for group in ["applets", "shell", "external"] {
        let file = format!("completions/{group}.json");
        println!("cargo:rerun-if-changed={file}");
        let rows: Vec<Value> = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        for row in rows {
            assert_eq!(row["schema"], 1);
            assert!(matches!(
                text(&row["files"]),
                "never" | "paths" | "directories"
            ));
            validate(&row, 0);
            for key in std::iter::once(&row["command"]).chain(list(&row, "aliases")) {
                let name = text(key);
                assert!(name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'));
                assert!(
                    index.insert(name.to_string(), offset(body.len())).is_none(),
                    "duplicate {name}"
                );
            }
            pool.encode(&row.to_string(), &mut body);
        }
        if group == "applets" {
            fs::write(
                out.join("completion.tools-end"),
                offset(body.len()).to_le_bytes(),
            )
            .unwrap();
        }
    }
    let mut keys = Vec::new();
    for (name, at) in index {
        keys.extend(pool.intern(&name).to_le_bytes());
        keys.extend(at.to_le_bytes());
    }
    offset(body.len());
    offset(pool.bytes.len());
    for (name, data) in [("index", keys), ("pool", pool.bytes), ("rules", body)] {
        fs::write(out.join(format!("completion.{name}")), data).unwrap();
    }
}
