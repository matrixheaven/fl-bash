use super::*;

fn snapshot(dir: &Path, raw: &str) -> Result<String> {
    let sig = tests::key().sk.sign(raw.as_bytes(), None);
    let proof = sig.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let root = dir.parent().unwrap();
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("fixture.json"), raw).unwrap();
    fs::write(root.join("fixture.sig"), proof).unwrap();
    refresh(
        dir,
        &Index::load(dir)?,
        &[
            "--file".into(),
            root.join("fixture.json").display().to_string(),
            root.join("fixture.sig").display().to_string(),
        ],
    )
}

#[test]
fn recommendation_and_capacity() {
    let root = std::env::temp_dir().join(format!("fsh-s115-{}-{}", std::process::id(), now()));
    let bin = root.join("工具 A");
    fs::create_dir_all(&bin).unwrap();
    let dir = root.join(DIR);
    let path = std::env::join_paths([
        bin.as_path(),
        &bin,
        Path::new(""),
        Path::new("relative"),
        Path::new("//no-share/path"),
        &root.join("missing"),
    ])
    .unwrap();
    let (dirs, skip) = recommend::directories(&path);
    assert_eq!(dirs.len(), 1);
    assert_eq!(skip.len(), 4);
    let file = bin.join("demo.cmd");
    fs::write(&file, "echo called > marker").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(recommend::found(&dirs, &[".cmd".into()], "demo"));
    assert!(!recommend::found(&dirs, &[".exe".into()], "demo"));
    assert!(recommend::run(&root, &dir, Index::default(), &[])
        .unwrap_err()
        .contains("catalog refresh"));
    let mut rows = vec![];
    let mut idx = Index::default();
    for i in 0..500 {
        let name = format!("sample-{i}");
        let hash = digest(name.as_bytes());
        let r = Ref {
            hash: hash.clone(),
            ver: "1.0.0".into(),
            src: "official".into(),
        };
        idx.rows.insert(
            name.clone(),
            Entry {
                active: r.clone(),
                enabled: true,
                pin: false,
                prev: Some(r),
            },
        );
        rows.push(format!(r#"{{"manifest":{{"id":"{name}","command":"{name}","format":1,"group":"windows-dev","version":"1.0.0","min_fsh":"2.4.0","platform":"all","license":"MIT","author":"fixture","tool":"1","description":"demo","example":"{name} x","limits":"static"}},"sha256":"{hash}","bytes":500,"tag":"catalog-2","commit":"{}"}}"#,"a".repeat(40)));
    }
    let raw = format!(
        r#"{{"schema":1,"sequence":2,"issued":1,"expires":{},"packages":[{}],"revoked":[]}}"#,
        now() + 3600,
        rows.join(",")
    );
    let encoded = idx.encode(false);
    assert!(Index::decode(&encoded).unwrap().encode(false) == encoded);
    println!(
        "500 packages catalog {} B index {} B",
        raw.len(),
        encoded.len()
    );
    assert!(raw.len() < MAX && encoded.len() < MAX);
    snapshot(&dir, &raw).unwrap();
    let saved = fs::read(dir.join("index.json")).unwrap();
    let load = || Index::load(&dir).unwrap();
    let mut c = load().catalog(&dir).unwrap();
    assert_eq!(c.items.len(), 500);
    let i = &mut c.items[0];
    assert_eq!(recommend::state(&root, &idx, i), "installed");
    idx.rows.get_mut(&i.m.name).unwrap().pin = true;
    assert_eq!(recommend::state(&root, &idx, i), "pinned");
    idx.rows.get_mut(&i.m.name).unwrap().enabled = false;
    assert_eq!(recommend::state(&root, &idx, i), "disabled");
    i.m.name = "git".into();
    assert_eq!(recommend::state(&root, &idx, i), "builtin");
    i.m.platform = "incompatible".into();
    assert_eq!(recommend::state(&root, &idx, i), "incompatible");
    c.expires = 1;
    assert!(c.current().is_err());
    let result = recommend::run(&root, &dir, load(), &["--json".into()]).unwrap();
    assert!(!result.contains("工具") && !bin.join("marker").exists());
    assert_eq!(saved, fs::read(dir.join("index.json")).unwrap());
    fs::write(dir.join(format!("catalog-{}", load().snapshot)), "broken").unwrap();
    assert!(recommend::run(&root, &dir, load(), &[])
        .unwrap_err()
        .contains("catalog refresh"));
    fs::remove_dir_all(root).unwrap();
}

// Optional release rehearsal. Only test builds accept this ephemeral fixture root.
#[test]
fn offline_groups() {
    let Some(path) = std::env::var_os("FSH_TEST_CATALOG") else {
        return;
    };
    let path = PathBuf::from(path);
    let raw = fs::read_to_string(path.join("catalog.json")).unwrap();
    let tmp = std::env::temp_dir().join(format!("fsh-s122-{}-{}", std::process::id(), now()));
    fs::create_dir(&tmp).unwrap();
    let dir = tmp.join(DIR);
    snapshot(&dir, &raw).unwrap();
    let catalog = Index::load(&dir).unwrap().catalog(&dir).unwrap();
    let groups = catalog
        .items
        .iter()
        .map(|i| &i.m.group)
        .collect::<BTreeSet<_>>();
    for g in groups {
        let items = catalog
            .items
            .iter()
            .filter(|i| &i.m.group == g && i.m.compatible())
            .collect::<Vec<_>>();
        if items.is_empty() {
            continue;
        }
        let k = &items[0].m.name;
        let root = tmp.join(g);
        fs::create_dir(&root).unwrap();
        let dir = root.join(DIR);
        let load = || Index::load(&dir).unwrap();
        let apply = |op: &str, args: &str| {
            let mut o = Options::parse(
                &args
                    .split_whitespace()
                    .map(String::from)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            o.offline = Some(path.clone());
            o.yes = true;
            install(&root, &dir, load(), op, o).unwrap()
        };
        snapshot(&dir, &raw).unwrap();
        apply("install", &format!("@{g} --exclude {k}"));
        assert_eq!(load().rows.len(), items.len() - 1);
        apply("install", k);
        apply("install", &format!("@{g}"));
        assert_eq!(load().rows.len(), items.len());
        change(&dir, load(), "disable", k).unwrap();
        change(&dir, load(), "pin", k).unwrap();
        assert!(apply("update", k).contains("skip"));
        change(&dir, load(), "unpin", k).unwrap();
        let mut next = load();
        let body = read(&path.join(format!("{k}.json")), LIMIT).unwrap();
        let old = body.replacen(
            &format!("\"version\": \"{}\"", items[0].m.ver),
            "\"version\": \"0.0.1\"",
            1,
        );
        assert_ne!(old, body);
        let hash = digest(old.as_bytes());
        next.rows.get_mut(k).unwrap().active = Ref {
            hash: hash.clone(),
            src: "official".into(),
            ver: "0.0.1".into(),
        };
        next.commit(&dir, &load(), &BTreeMap::from([(hash, old)]))
            .unwrap();
        apply("update", k);
        assert!(!load().rows[k].enabled);
        change(&dir, load(), "rollback", k).unwrap();
        assert_eq!(load().rows[k].active.ver, "0.0.1");
        change(&dir, load(), "enable", k).unwrap();
        let bundle = root.join("bundle");
        load().export(&dir, &bundle, true).unwrap();
        change(&dir, load(), "remove", k).unwrap();
        install(
            &root,
            &dir,
            load(),
            "restore",
            Options {
                offline: Some(bundle),
                yes: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(load().rows.len(), items.len());
        println!("@{g} {} packages OK", items.len());
    }
    fs::remove_dir_all(tmp).unwrap();
}
