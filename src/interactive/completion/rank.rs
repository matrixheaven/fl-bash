//! Only shipped subcommand and flag IDs can enter the preference store.
//! Do not serialize a line, an argument, a provider label or a timestamp.
use super::{author, catalog, project};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
};

type Counts = BTreeMap<String, u32>;

fn allowed(id: &str) -> bool {
    let fields: Vec<_> = id.splitn(7, ':').collect();
    let ["builtin", command, "1", path, "", kind, label] = fields.as_slice() else {
        return false;
    };
    let Some(rule) = catalog::builtin(command) else {
        return false;
    };
    let Some(scope) = path
        .split_whitespace()
        .try_fold(&rule, |r, k| r.children.get(k))
    else {
        return false;
    };
    if path.split_whitespace().collect::<Vec<_>>().join(" ") != *path {
        return false;
    }
    match *kind {
        "subcommand" => scope.children.contains_key(*label),
        "option" => scope.options.iter().any(|s| s == label),
        _ => false,
    }
}

fn store(update: Option<&[String]>) -> io::Result<Counts> {
    let unsafe_path = || io::Error::other("expected local HOME and ordinary rank files");
    let dir = author::home().ok_or_else(unsafe_path)?.join(".fsh");
    if !dir.try_exists()? {
        if update.is_none_or(|ids| ids.is_empty()) {
            return Ok(Counts::new());
        }
        fs::create_dir(&dir)?;
    }
    project::local(&dir).ok_or_else(unsafe_path)?;
    let file = dir.join("completion-rank");
    let lock = dir.join("completion-rank.lock");
    let _guard = if update.is_some() {
        if fs::symlink_metadata(&lock).is_ok() {
            project::local(&lock).ok_or_else(unsafe_path)?;
        }
        let guard = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock)?;
        guard.try_lock()?;
        Some(guard)
    } else {
        None
    };
    let mut counts = Counts::new();
    if let Ok(meta) = fs::symlink_metadata(&file) {
        if !meta.is_file() || project::local(&file).is_none() {
            return Err(unsafe_path());
        }
        if update != Some(&[]) {
            let mut data = String::new();
            fs::File::open(&file)?
                .take(131073)
                .read_to_string(&mut data)?;
            if data.len() > 131072 {
                return Err(io::Error::other("rank file too large"));
            }
            for line in data.lines() {
                if let Some((id, count)) = line.split_once('\t') {
                    if let Ok(n) = count.parse::<u32>() {
                        if n != 0 {
                            counts.insert(id.to_owned(), n);
                        }
                    }
                }
            }
        }
    }
    if let Some(ids) = update {
        if ids.is_empty() {
            if file.try_exists()? {
                fs::remove_file(file)?;
            }
            return Ok(counts);
        }
        for id in ids {
            let n = counts.entry(id.clone()).or_default();
            *n = n.saturating_add(1);
        }
        counts.retain(|k, _| allowed(k));
        let temp = dir.join(format!("completion-rank.{}.tmp", std::process::id()));
        let mut out = fs::File::create_new(&temp)?;
        let result = (|| {
            for (k, n) in &counts {
                writeln!(out, "{k}\t{n}")?;
            }
            drop(out);
            fs::rename(&temp, file)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result?;
    }
    Ok(counts)
}

pub(super) fn manage(action: &str) -> Result<String, String> {
    let update = match action {
        "clear" => Some(&[][..]),
        "show" => None,
        _ => return Err("expected rank show|clear".into()),
    };
    Ok(store(update)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|(k, _)| allowed(k))
        .map(|(k, n)| format!("{k}\t{n}"))
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(windows)]
#[derive(Default)]
pub(crate) struct Preferences {
    session: Counts,
    recent: Counts,
    serial: u32,
}

#[cfg(windows)]
impl Preferences {
    pub fn order(&self, mode: &str, candidates: &mut [super::Candidate]) {
        let history;
        let counts = match mode {
            "session" => &self.session,
            "history" => {
                history = store(None).unwrap_or_default();
                &history
            }
            _ => return,
        };
        candidates.sort_by_key(|c| {
            let count = counts.get(&c.id).copied().unwrap_or(0);
            let last = if count == 0 {
                0
            } else {
                self.recent.get(&c.id).copied().unwrap_or(0)
            };
            std::cmp::Reverse((count, last))
        });
    }

    pub fn commit(&mut self, mode: &str, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        match mode {
            "history" => {
                if store(Some(ids)).is_err() {
                    return;
                }
            }
            "session" => {
                for id in ids {
                    let n = self.session.entry(id.clone()).or_default();
                    *n = n.saturating_add(1);
                }
            }
            _ => return,
        }
        for id in ids {
            self.serial = self.serial.saturating_add(1);
            self.recent.insert(id.clone(), self.serial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_catalog_actions() {
        assert!(allowed("builtin:git:1:stash::subcommand:push"));
        assert!(allowed("builtin:cargo:1:build::option:--release"));
        for id in [
            "project:git:1:checkout::branch:private",
            "builtin:git:1:::subcommand:foo",
            "builtin:git:1:stash:--message:value:private",
            "user:git:1:::subcommand:stash",
        ] {
            assert!(!allowed(id));
        }
    }
}
