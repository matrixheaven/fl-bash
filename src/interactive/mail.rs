//! Metadata snapshots are taken only before a primary prompt.
use crate::shell::{Io, Shell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

#[derive(Default)]
pub(super) struct Monitor {
    previous: HashMap<PathBuf, Option<Stamp>>,
    config: Option<String>,
    last: Option<Instant>,
}

struct Stamp {
    id: (u64, u64),
    bytes: u64,
    written: SystemTime,
    accessed: Option<SystemTime>,
}

impl Stamp {
    fn read(path: &Path) -> Option<Self> {
        if !path.is_file() {
            return None;
        }
        // Check readability but never consume mailbox contents or change atime.
        let file = std::fs::File::open(path).ok()?;
        let m = file.metadata().ok()?;
        Some(Self {
            id: crate::runtime::files::file_id_of_file(&file)?,
            bytes: m.len(),
            written: m.modified().ok()?,
            accessed: m.accessed().ok(),
        })
    }
}

impl Monitor {
    pub(super) fn check(&mut self, sh: &Shell, io: &Io) {
        let config = sh.get_str("MAILPATH").or_else(|| sh.get_str("MAIL"));
        let Some(paths) = config.filter(|s| !s.is_empty()) else {
            if self.config.is_some() {
                *self = Self::default();
            }
            return;
        };
        let Some(seconds) = sh.get_str("MAILCHECK").and_then(|s| s.parse::<u64>().ok()) else {
            return;
        };
        if self.config.as_ref() == Some(&paths)
            && self.last.is_some_and(|t| t.elapsed().as_secs() < seconds)
        {
            return;
        }
        self.last = Some(Instant::now());
        let mut next = HashMap::new();
        let warn = sh.opts.shopt_enabled("mailwarn");
        for item in crate::shell::split_path_list(&paths) {
            let name = item.split(['?', '%']).next().unwrap_or_default();
            if name.is_empty() || name.chars().any(char::is_control) {
                continue;
            }
            let path = crate::path::resolve(&sh.cwd, name);
            if next.contains_key(&path) {
                continue;
            }
            let stamp = Stamp::read(&path);
            // A sharing violation or unreadable mailbox is not a deletion.
            if stamp.is_none() && !matches!(path.try_exists(), Ok(false)) {
                if let Some(old) = self.previous.remove(&path) {
                    next.insert(path, old);
                }
                continue;
            }
            if let (Some(old), Some(now)) = (self.previous.get(&path), &stamp) {
                if now.bytes != 0 {
                    match old {
                        Some(prev) if prev.id == now.id => {
                            if now.bytes > prev.bytes
                                || now.written > prev.written && now.bytes == prev.bytes
                            {
                                io.errf(format_args!("You have new mail in {name}\n"));
                            } else if warn
                                && now.bytes == prev.bytes
                                && now.written == prev.written
                                && now
                                    .accessed
                                    .zip(prev.accessed)
                                    .is_some_and(|(a, b)| a > b && a > now.written)
                            {
                                io.errf(format_args!("The mail in {name} has been read\n"));
                            }
                        }
                        _ => io.errf(format_args!("You have new mail in {name}\n")),
                    }
                }
            }
            next.insert(path, stamp);
        }
        self.previous = next;
        self.config = Some(paths);
    }
}
