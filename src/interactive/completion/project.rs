//! Only the built-in routing table may request local project data.
use super::rules::{Decision, Policy};
use crate::applets::jq::{parse_fixture, J};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
mod git;
pub(super) use git::provider;

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}
pub(super) fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
const LIMIT: usize = 1 << 20;
type Items = Vec<(String, &'static str)>;
#[derive(Clone, Default)]
pub(in crate::interactive) struct Cache {
    entries: Arc<Mutex<VecDeque<Entry>>>,
    pub(in crate::interactive) local_rules: super::author::Local,
}
struct Entry {
    key: String,
    time: Instant,
    size: usize,
    items: Option<Arc<Items>>,
}

impl Cache {
    fn fetch(
        &self,
        key: String,
        git: bool,
        stop: &AtomicBool,
        load: impl FnOnce() -> Option<Items>,
    ) -> (bool, Option<Arc<Items>>) {
        let mut queue = self.entries.lock().unwrap();
        if let Some(i) = queue.iter().position(|e| e.key == key) {
            let entry = queue.remove(i).unwrap();
            let ttl = if entry.items.is_none() {
                Duration::from_millis(400)
            } else if git {
                Duration::from_secs(2)
            } else {
                Duration::MAX
            };
            if entry.time.elapsed() < ttl {
                let answer = entry.items.clone();
                queue.push_back(entry);
                return (true, answer);
            }
        }
        drop(queue);
        if stop.load(Relaxed) {
            return (false, None);
        }
        let items = load().map(Arc::new);
        let size = key.capacity()
            + std::mem::size_of::<Entry>()
            + 64
            + items.as_ref().map_or(0, |v| {
                v.capacity() * std::mem::size_of::<(String, &str)>()
                    + v.iter().map(|(s, _)| s.capacity() + 16).sum::<usize>()
            });
        if size <= LIMIT && !stop.load(Relaxed) {
            let mut queue = self.entries.lock().unwrap();
            let mut total = size + queue.iter().map(|e| e.size).sum::<usize>();
            while total > LIMIT {
                total -= queue.pop_front().unwrap().size
            }
            queue.push_back(Entry {
                key,
                time: Instant::now(),
                size,
                items: items.clone(),
            });
        }
        (false, items)
    }
}

// Reject shares before probing a path, then check every component, including
// intermediate junctions. Do not canonicalize through a link first.
pub(super) fn local(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute() || path.to_str()?.starts_with("//") {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let Component::Prefix(p) = path.components().next()? else {
            return None;
        };
        let (Prefix::Disk(d) | Prefix::VerbatimDisk(d)) = p.kind() else {
            return None;
        };
        let drive = [d as u16, 58, 92, 0];
        if !matches!(
            unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) },
            2 | 3 | 6
        ) {
            return None;
        }
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(s) => {
                #[cfg(windows)]
                if s.to_str()?.contains(':') || s.to_str()?.ends_with(['.', ' ']) {
                    return None;
                }
                out.push(s);
                let m = fs::symlink_metadata(&out).ok()?;
                if m.is_symlink() {
                    return None;
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if m.file_attributes() & 0x400 != 0 {
                        return None;
                    }
                }
            }
            _ => out.push(part),
        }
    }
    Some(out)
}
fn read(path: &Path, limit: usize) -> Option<String> {
    let path = local(path)?;
    let m = fs::metadata(&path).ok()?;
    if !m.is_file() || m.len() > limit as u64 {
        return None;
    }
    let mut buf = String::new();
    fs::File::open(path)
        .ok()?
        .take(limit as u64 + 1)
        .read_to_string(&mut buf)
        .ok()?;
    (buf.len() <= limit).then_some(buf)
}
fn present(p: &Path) -> Option<bool> {
    match fs::symlink_metadata(p) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        _ => None,
    }
}
fn nearest(base: &Path, name: &str, exact: bool) -> Option<PathBuf> {
    for dir in base.ancestors().take(9) {
        let file = dir.join(name);
        if present(&file)? {
            return local(&file);
        }
        if exact
            || present(&dir.join(".git"))?
            || present(&dir.join(".hg"))?
            || present(&dir.join(".svn"))?
        {
            break;
        }
    }
    None
}
fn manifest(s: &str, kind: &'static str) -> Option<Items> {
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    if kind == "script" {
        let J::Obj(root) = parse_fixture(s).ok()? else {
            return None;
        };
        let J::Obj(scripts) = &root.iter().find(|(k, _)| &**k == "scripts")?.1 else {
            return None;
        };
        return scripts
            .iter()
            .map(|(k, v)| matches!(v, J::Str(_)).then(|| (k.to_string(), kind)))
            .collect();
    }
    let root = s.parse::<toml::Table>().ok()?;
    let mut names = std::collections::BTreeSet::new();
    for t in root.get(kind)?.as_array()? {
        let Some(name) = t.get("name") else { continue };
        let name = name.as_str()?;
        if !names.insert(name) {
            return None;
        }
    }
    Some(names.into_iter().map(|s| (s.into(), kind)).collect())
}

#[derive(Debug)]
pub(super) enum Request {
    Manifest(&'static str),
    Git(git::Refs),
}
pub(super) fn request(d: &Decision, p: &Policy, prefix: &str, users: bool) -> Option<Request> {
    if p.mode != "auto" || d.source != "builtin" || d.kind == "option" || d.end_options {
        return None;
    }
    match (
        d.command.as_str(),
        d.subcommand.as_deref()?,
        d.pending.as_deref(),
    ) {
        ("npm" | "pnpm", "run", None)
            if d.positional.is_empty()
                && !d.used.iter().any(|s| {
                    matches!(
                        s.as_str(),
                        "--filter" | "--workspace" | "--workspaces" | "-w" | "--recursive"
                    )
                }) =>
        {
            Some(Request::Manifest("script"))
        }
        ("cargo", sub, Some(flag))
            if !d
                .used
                .iter()
                .any(|s| matches!(s.as_str(), "-p" | "--package" | "--workspace")) =>
        {
            match (sub, flag) {
                ("run", "--bin") => Some(Request::Manifest("bin")),
                ("test", "--test") => Some(Request::Manifest("test")),
                _ => None,
            }
        }
        ("git", sub, pending) if users => git::route(d, sub, pending, prefix).map(Request::Git),
        _ => None,
    }
}

pub(super) fn directory(d: &Decision, cwd: &Path) -> Option<PathBuf> {
    let mut dir = cwd.to_owned();
    for (k, v) in &d.values {
        if matches!(
            (d.command.as_str(), k.as_str()),
            ("git", "-C")
                | ("npm", "--prefix")
                | ("pnpm", "--dir" | "-C")
                | ("cargo", "--manifest-path")
        ) {
            if v.is_empty()
                || v.contains(['$', '\x60', '\0'])
                || v.starts_with(['~'])
                || v.starts_with("//")
                || v.starts_with(r"\\")
            {
                return None;
            }
            dir = crate::path::resolve(&dir, v);
        }
    }
    Some(dir)
}

impl Request {
    // A cold result warms the ordinary editor only. Even on cache hits the
    // worker verifies identity and manifest bytes before allowing an edit.
    pub fn apply(
        &self,
        d: &mut Decision,
        prefix: &str,
        cwd: &Path,
        policy: &Policy,
        cache: &Cache,
        stop: &AtomicBool,
    ) -> bool {
        d.reason = "empty";
        let Some((hit, items)) = self.load(d, cwd, policy, cache, stop) else {
            return false;
        };
        let Some(items) = items else { return hit };
        if let Self::Git(git::Refs::Destination(_)) = self {
            d.consumed = prefix.find(':').unwrap() + 1
        }
        let filter = &prefix[d.consumed..];
        d.source = "project".into();
        for (name, kind) in items.iter() {
            if stop.load(Relaxed) {
                return false;
            }
            if name.len() > 4096
                || !name.starts_with(filter)
                || name.is_empty()
                || name.starts_with('-')
                || name.starts_with("~/")
                || name.chars().any(char::is_control)
            {
                continue;
            }
            d.kinds.insert(name.clone(), kind);
            d.candidates.push(name.clone());
        }
        d.candidates.sort();
        d.candidates.dedup();
        d.candidates
            .sort_by_key(|v| match d.kinds.get(v).copied().unwrap_or("") {
                "branch" => 0,
                "tag" => 1,
                _ => 2,
            });
        if !d.candidates.is_empty() {
            d.reason = "matched"
        }
        hit
    }
    fn load(
        &self,
        d: &Decision,
        cwd: &Path,
        p: &Policy,
        cache: &Cache,
        stop: &AtomicBool,
    ) -> Option<(bool, Option<Arc<Items>>)> {
        if stop.load(Relaxed) {
            return None;
        }
        let cwd = local(cwd)?;
        let base = local(&directory(d, &cwd)?)?;
        let key = format!(
            "{cwd:?}/{base:?}/{self:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}/{:?}",
            d.command, d.subcommand, d.used, d.values, d.positional, d.version, p.mode, p.disabled
        );
        match self {
            Self::Manifest(kind) => {
                let file = if *kind == "script" {
                    nearest(
                        &base,
                        "package.json",
                        d.values
                            .iter()
                            .any(|(k, _)| k == "--prefix" || k == "--dir" || k == "-C"),
                    )?
                } else if d.values.iter().any(|(k, _)| k == "--manifest-path") {
                    if base.file_name()? != "Cargo.toml" {
                        return None;
                    }
                    base
                } else {
                    nearest(&base, "Cargo.toml", false)?
                };
                let s = read(&file, LIMIT)?;
                let key = format!("{key}/{file:?}/{}", digest(s.as_bytes()));
                Some(cache.fetch(key, false, stop, || manifest(&s, kind)))
            }
            Self::Git(refs) => git::lookup(refs, &base, key, cache, stop),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_lru() {
        let c = Cache::default();
        let stop = AtomicBool::new(false);
        for (i, expected) in [(1, false), (2, false), (1, true), (3, false), (2, false)] {
            let (hit, _) = c.fetch(i.to_string(), false, &stop, || {
                Some(vec![("x".repeat(450000), "script")])
            });
            assert_eq!(hit, expected);
        }
        let q = c.entries.lock().unwrap();
        assert_eq!(q.len(), 2);
        assert!(q.iter().map(|e| e.size).sum::<usize>() <= LIMIT);
    }
}
