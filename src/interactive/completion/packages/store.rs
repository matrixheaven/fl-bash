use super::*;
pub(super) const DIR: &str = ".fsh/completions-store";
pub(super) fn read(path: &Path, limit: usize) -> Result<String> {
    let p = local(path).ok_or("missing or unsafe local file")?;
    if !p.is_file() {
        return Err("expected regular file".into());
    }
    let mut s = String::new();
    File::open(p)
        .map_err(io)?
        .take(limit as u64 + 1)
        .read_to_string(&mut s)
        .map_err(io)?;
    if s.len() > limit {
        return Err("file exceeds size limit".into());
    }
    Ok(s)
}
pub(super) fn path(s: &str) -> Result<PathBuf> {
    let p = std::path::absolute(crate::path::to_native(s)).map_err(io)?;
    if p.components().any(|c| c == std::path::Component::ParentDir) {
        return Err("use a normalized local path".into());
    }
    Ok(p)
}
fn create(p: &Path, s: &str) -> Result<()> {
    let mut f = File::create_new(p).map_err(io)?;
    f.write_all(s.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(io)
}
fn replace(dir: &Path, name: &str, s: &str) -> Result<()> {
    let tmp = dir.join(".fsh-store.pending");
    if tmp.try_exists().map_err(io)? {
        local(&tmp)
            .filter(|p| p.is_file())
            .ok_or("unsafe staging file")?;
        fs::remove_file(&tmp).map_err(io)?
    }
    create(&tmp, s)?;
    fs::rename(tmp, dir.join(name)).map_err(io)?;
    #[cfg(unix)]
    File::open(dir).and_then(|f| f.sync_all()).map_err(io)?;
    Ok(())
}
pub(super) fn lock(dir: &Path, write: bool) -> Result<Option<File>> {
    if write {
        for p in [dir.parent().unwrap(), dir] {
            if let Err(e) = fs::create_dir(p) {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(io(e));
                }
            }
            local(p).ok_or("unsafe store directory")?;
        }
    } else if local(dir).is_none() {
        return Ok(None);
    }
    let p = dir.join("write.lock");
    let f = if p.try_exists().map_err(io)? {
        local(&p).ok_or("unsafe store lock")?;
        File::options()
            .read(true)
            .write(write)
            .open(p)
            .map_err(io)?
    } else if write {
        File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(p)
            .map_err(io)?
    } else {
        return Ok(None);
    };
    if write {
        f.lock().map_err(io)?
    } else {
        f.lock_shared().map_err(io)?
    }
    Ok(Some(f))
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Ref {
    pub hash: String,
    pub ver: String,
    pub src: String,
}
impl Ref {
    fn encode(&self) -> String {
        format!(
            r#"{{"sha256":{},"version":{},"source":{}}}"#,
            json(&self.hash),
            json(&self.ver),
            json(&self.src)
        )
    }
    fn parse(v: &J) -> Result<Self> {
        fields(v, "sha256 version source")?;
        let hash = text(v, "sha256")?;
        let ver = text(v, "version")?;
        version(&ver)?;
        let src = text(v, "source")?;
        if !hex(&hash, 64) || !matches!(src.as_str(), "official" | "file") && !network::repo(&src) {
            return Err("invalid package reference".into());
        }
        Ok(Self { hash, ver, src })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub active: Ref,
    pub prev: Option<Ref>,
    pub enabled: bool,
    pub pin: bool,
}
#[derive(Default, Clone, PartialEq)]
pub(super) struct Index {
    pub rows: BTreeMap<String, Entry>,
    pub revoked: BTreeSet<String>,
    pub seq: u64,
    pub snapshot: String,
    pub synced: u64,
}
impl Index {
    pub fn load(dir: &Path) -> Result<Self> {
        let p = dir.join("index.json");
        if local(dir).is_none() || !p.try_exists().map_err(io)? {
            return Ok(Self::default());
        }
        Self::decode(&read(&p, MAX)?)
    }
    pub fn decode(s: &str) -> Result<Self> {
        let v = bounded(s)?;
        fields(&v, "schema packages revoked sequence snapshot synced")?;
        if num(&v, "schema")? != 1 {
            return Err("unsupported lock format".into());
        }
        let mut idx = Self {
            seq: num(&v, "sequence")?,
            snapshot: text(&v, "snapshot")?,
            synced: num(&v, "synced")?,
            ..Self::default()
        };
        if idx.seq > 0 && !hex(&idx.snapshot, 64) {
            return Err("invalid snapshot".into());
        }
        for h in strings(&v, "revoked")? {
            if !hex(&h, 64) {
                return Err("bad revocation".into());
            }
            idx.revoked.insert(h);
        }
        for row in array(&v, "packages")? {
            fields(row, "id active previous enabled pinned")?;
            let k = text(row, "id")?;
            id(&k)?;
            let flag = |k| match get(row, k)? {
                J::Bool(b) => Ok(*b),
                _ => Err("expected boolean".to_string()),
            };
            let active = Ref::parse(get(row, "active")?)?;
            let prev = match get(row, "previous")? {
                J::Null => None,
                v => Some(Ref::parse(v)?),
            };
            if idx
                .rows
                .insert(
                    k,
                    Entry {
                        active,
                        prev,
                        enabled: flag("enabled")?,
                        pin: flag("pinned")?,
                    },
                )
                .is_some()
            {
                return Err("duplicate lock entry".into());
            }
        }
        Ok(idx)
    }
    pub fn encode(&self, export: bool) -> String {
        let rows = self
            .rows
            .iter()
            .map(|(k, e)| {
                format!(
                    r#"{{"id":{},"active":{},"previous":{},"enabled":{},"pinned":{}}}"#,
                    json(k),
                    e.active.encode(),
                    if export { None } else { e.prev.as_ref() }
                        .map(Ref::encode)
                        .unwrap_or("null".into()),
                    e.enabled,
                    e.pin
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let revoked = self
            .revoked
            .iter()
            .map(|s| json(s))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            r#"{{"schema":1,"sequence":{},"snapshot":{},"synced":{},"revoked":[{}],"packages":[{}]}}"#,
            if export { 0 } else { self.seq },
            json(if export || self.seq == 0 {
                "-"
            } else {
                &self.snapshot
            }),
            if export { 0 } else { self.synced },
            revoked,
            rows
        )
    }
    pub fn catalog(&self, dir: &Path) -> Result<Catalog> {
        if self.seq == 0 {
            return Ok(Catalog::default());
        }
        let s = read(&dir.join(format!("catalog-{}", self.snapshot)), MAX + 129)?;
        if digest(s.as_bytes()) != self.snapshot {
            return Err("catalog cache damaged".into());
        }
        let (sig, body) = s.split_once('\n').ok_or("bad snapshot")?;
        let mut c = Catalog::parse(body, sig)?;
        c.revoked.extend(self.revoked.iter().cloned());
        if c.seq != self.seq {
            return Err("wrong catalog sequence".into());
        }
        Ok(c)
    }
    pub fn check(&self, dir: &Path, k: &str, r: &Ref) -> Result<Rule> {
        if self.revoked.contains(&r.hash) {
            return Err("revoked package".into());
        }
        let body = read(&dir.join(&r.hash), LIMIT)?;
        if digest(body.as_bytes()) != r.hash {
            return Err("package digest mismatch".into());
        }
        let (m, rule) = package(&body, false)?;
        if m.name != k || m.ver != r.ver {
            return Err("package metadata mismatch".into());
        }
        Ok(rule)
    }
    pub fn commit(
        &self,
        dir: &Path,
        old: &Index,
        objects: &BTreeMap<String, String>,
    ) -> Result<()> {
        let data = self.encode(false);
        if data.len() > MAX {
            return Err("index exceeds 2 MiB".into());
        }
        let _guard = lock(dir, true)?;
        if Index::load(dir)?.encode(false) != old.encode(false) {
            return Err("store changed, retry".into());
        }
        for (key, body) in objects {
            replace(dir, key, body)?
        }
        replace(dir, "index.json", &data)
    }
    pub fn export(&self, dir: &Path, out: &Path, bundle: bool) -> Result<()> {
        let _guard = lock(dir, false)?;
        local(out.parent().ok_or("missing parent")?).ok_or("unsafe export directory")?;
        let lock = if bundle {
            fs::create_dir(out).map_err(io)?;
            for (k, e) in &self.rows {
                self.check(dir, k, &e.active)?;
                let h = &e.active.hash;
                create(&out.join(h), &read(&dir.join(h), LIMIT)?)?;
            }
            out.join("lock.json")
        } else {
            out.to_owned()
        };
        create(&lock, &self.encode(true))
    }
    pub fn clean(&self, dir: &Path, dry: bool, only: Option<&Entry>) -> Result<String> {
        let _guard = lock(dir, !dry)?;
        if local(dir).is_none() {
            return Ok("0 bytes".into());
        }
        if self.encode(false) != Index::load(dir)?.encode(false) {
            return Err("store changed, retry".into());
        }
        let mut bytes = 0;
        let refs: BTreeSet<_> = self
            .rows
            .values()
            .flat_map(|e| std::iter::once(&e.active.hash).chain(e.prev.as_ref().map(|r| &r.hash)))
            .collect();
        for item in fs::read_dir(dir).map_err(io)? {
            let item = item.map_err(io)?;
            let name = item.file_name().to_string_lossy().to_string();
            if only.is_some_and(|e| {
                name != e.active.hash && !e.prev.as_ref().is_some_and(|r| name == r.hash)
            }) {
                continue;
            }
            if !(hex(&name, 64) && !refs.contains(&name)
                || name
                    .strip_prefix("catalog-")
                    .is_some_and(|h| hex(h, 64) && h != self.snapshot)
                || name == ".fsh-store.pending")
            {
                continue;
            }
            if local(&item.path()).is_none() || !item.file_type().map_err(io)?.is_file() {
                continue;
            }
            bytes += item.metadata().map_err(io)?.len();
            if !dry {
                fs::remove_file(item.path()).map_err(io)?
            }
        }
        Ok(format!(
            "{} {bytes} bytes",
            if dry { "reclaimable" } else { "released" }
        ))
    }
}
// One decoded index per editor session. Compare the full bounded input,
// not timestamps. Never cache package contents or skip trust checks.
#[derive(Default)]
pub(in crate::interactive::completion) struct Lookup(
    std::sync::Mutex<Option<(String, std::sync::Arc<Index>)>>,
);

impl Lookup {
    fn decode(&self, raw: String) -> Result<std::sync::Arc<Index>> {
        let mut cached = self.0.lock().unwrap();
        if let Some((_, index)) = cached.as_ref().filter(|(text, _)| *text == raw) {
            return Ok(index.clone());
        }
        let index = std::sync::Arc::new(Index::decode(&raw)?);
        // Covers the 500-package fixture without retaining a multi-MiB index.
        *cached = (raw.len() <= 128 * 1024).then(|| (raw, index.clone()));
        Ok(index)
    }

    pub(in crate::interactive::completion) fn installed(
        &self,
        root: &Path,
        k: &str,
    ) -> Result<Option<Rule>> {
        let dir = root.join(DIR);
        if local(&dir).is_none() {
            return Ok(None);
        }
        let _guard = lock(&dir, false)?;
        let path = dir.join("index.json");
        if !path.try_exists().map_err(io)? {
            return Ok(None);
        }
        let idx = self.decode(read(&path, MAX)?)?;
        let Some(e) = idx.rows.get(k) else {
            return Ok(None);
        };
        if !e.enabled {
            return Ok(Some(Rule {
                source: "installed".into(),
                command: k.into(),
                ..Rule::default()
            }));
        }
        idx.check(&dir, k, &e.active).map(Some)
    }
}
