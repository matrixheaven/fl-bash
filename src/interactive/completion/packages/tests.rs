use super::*;
use ed25519_compact::{KeyPair, Seed};

pub(super) fn key() -> KeyPair {
    KeyPair::from_seed(Seed::new([39; 32]))
}

#[test]
fn signed_catalog_lifecycle() {
    let root = std::env::temp_dir().join(format!("fsh-s93-{}-{}", std::process::id(), now()));
    fs::create_dir(&root).unwrap();
    let dir = root.join(DIR);
    let load = || Index::load(&dir).unwrap();
    let mut rows = vec![];
    for name in ["ship", "tool"] {
        let manifest = format!(
            r#"{{"id":"{name}","command":"{name}","format":1,"group":"tools","version":"1.0.0","min_fsh":"2.4.0","platform":"all","license":"MIT","author":"demo","tool":"1","description":"demo","example":"{name} x","limits":"static"}}"#
        );
        let body = format!(
            r#"{{"manifest":{manifest},"rule":{{"command":"{name}","schema":1,"positions":["xyz"],"tests":[{{"line":"{name} x","candidates":["xyz"]}}]}}}}"#
        );
        let hash = digest(body.as_bytes());
        fs::write(root.join(format!("{name}.json")), &body).unwrap();
        rows.push(format!(r#"{{"manifest":{manifest},"sha256":"{hash}","bytes":{},"tag":"catalog-2","commit":"{}"}}"#,body.len(),"a".repeat(40)));
    }
    let sync = |seq: u32, start: u64, end: u64, revoked: &str, tamper: bool| {
        let body = format!(
            r#"{{"schema":1,"sequence":{seq},"issued":{start},"expires":{end},"packages":[{}],"revoked":[{revoked}]}}"#,
            rows.join(",")
        );
        let sig = key().sk.sign(body.as_bytes(), None);
        let sig = sig.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let file = root.join("catalog.json");
        let proof = root.join("catalog.sig");
        fs::write(&file, if tamper { body + " " } else { body }).unwrap();
        fs::write(&proof, sig).unwrap();
        refresh(
            &dir,
            &load(),
            &[
                "--file".into(),
                file.display().to_string(),
                proof.display().to_string(),
            ],
        )
    };
    let end = now() + 3600;
    sync(2, 1, end, "", false).unwrap();
    for (seq, start, expires, tamper) in [
        (1, 1, end, false),
        (2, 2, end, false),
        (3, 1, 2, false),
        (3, end, end + 1, false),
        (3, 1, end, true),
    ] {
        assert!(sync(seq, start, expires, "", tamper).is_err());
        assert_eq!(load().seq, 2);
    }
    let run = |op: &str, args: &str| {
        let mut options = Options::parse(
            &args
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        options.offline = Some(root.clone());
        install(&root, &dir, load(), op, options)
    };
    assert!(run("install", "ship@9.0.0").is_err());
    let tool = root.join("tool.json");
    let good = fs::read(&tool).unwrap();
    fs::write(&tool, b"invalid").unwrap();
    assert!(run("install", "@tools --yes").is_err());
    assert!(load().rows.is_empty());
    fs::write(&tool, good).unwrap();
    run("install", "@tools --exclude tool --yes").unwrap();
    assert_eq!(load().rows.len(), 1);
    let mut community = load();
    community.rows.get_mut("ship").unwrap().active.src = "owner/community".into();
    community.commit(&dir, &load(), &BTreeMap::new()).unwrap();
    assert!(run("install", "ship")
        .unwrap_err()
        .contains("--switch-source"));
    assert!(run("install", "ship --switch-source")
        .unwrap()
        .contains("download 0"));
    assert_eq!(load().rows["ship"].active.src, "official");
    assert!(run("install", "ship").unwrap().contains("skip"));
    change(&dir, load(), "pin", "ship").unwrap();
    assert!(run("update", "ship").unwrap().contains("skip"));
    let h = load().rows["ship"].active.hash.clone();
    let cache = Lookup::default();
    assert!(cache.installed(&root, "ship").unwrap().is_some());
    let object = dir.join(&h);
    let good = fs::read(&object).unwrap();
    fs::write(&object, vec![b'x'; good.len()]).unwrap();
    assert!(cache.installed(&root, "ship").is_err());
    fs::write(&object, good).unwrap();
    assert!(cache.installed(&root, "ship").unwrap().is_some());
    sync(3, 1, end, &json(&h), false).unwrap();
    assert!(cache.installed(&root, "ship").is_err());
    sync(4, 1, end, "", false).unwrap();
    assert!(run("install", "ship").is_err());
    fs::remove_dir_all(root).unwrap();
}
