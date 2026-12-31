use super::*;
use std::process::Command;

pub(super) fn settings() -> Option<PathBuf> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()?;
    let home = PathBuf::from(crate::path::to_native(&home));
    Some(local(&home)?.join(".fsh-completion-git"))
}
pub(super) fn identity(exe: &Path) -> Option<String> {
    let exe = local(exe)?;
    #[cfg(windows)]
    if !exe.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    if !exe.is_file() {
        return None;
    }
    let mut file = fs::File::open(&exe).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 128 * 1024 * 1024 {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    let mut hash = Sha256::new();
    let mut buf = [0; 16384];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    let name = exe.to_str()?;
    if name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("{}\n{name}", hex(&hash.finalize())))
}

#[derive(Debug)]
pub(in super::super) enum Refs {
    Modified,
    Stash,
    Branches,
    RemoteBranches,
    Revisions,
    Remotes,
    Destination(String),
}
pub(super) fn route(d: &Decision, sub: &str, pending: Option<&str>, prefix: &str) -> Option<Refs> {
    use Refs::*;
    let has = |k: &str| d.used.iter().any(|s| s == k);
    if has("--git-dir") || has("--work-tree") || has("--config-env") || has("-c") && sub != "switch"
    {
        return None;
    }
    match (sub, pending, d.positional.len()) {
        ("restore", Some("--source" | "-s"), _) => Some(Revisions),
        ("checkout", None, 0) if !has("--ours") && !has("--theirs") && !prefix.starts_with('.') => {
            Some(Revisions)
        }
        ("switch", None, 0) if has("--detach") => Some(Revisions),
        ("switch", None, 0) => Some(Branches),
        ("branch", None, _) if has("-r") => Some(RemoteBranches),
        ("branch", None, _) if d.positional.is_empty() || has("-d") || has("--delete") => {
            Some(Branches)
        }
        (
            "remote get-url" | "remote set-url" | "remote rename" | "remote remove" | "remote show"
            | "remote prune",
            None,
            0,
        ) => Some(Remotes),
        ("stash pop" | "stash apply", None, 0) => Some(Stash),
        ("add", None, _) if !has("--pathspec-from-file") => Some(Modified),
        ("push", None, 0) => Some(Remotes),
        ("push", None, _) if prefix.contains(':') => Some(Destination(d.positional[0].clone())),
        ("push", None, _) => Some(Branches),
        _ => None,
    }
}

// Reject indirection and repository-local settings that can redirect reads.
// Worktree pointers must form the usual reciprocal gitdir link.
fn repository(base: &Path) -> Option<(PathBuf, PathBuf, PathBuf, String)> {
    let marker = nearest(base, ".git", false)?;
    let root = marker.parent()?.to_owned();
    let (dir, common) = if marker.is_dir() {
        (marker.clone(), marker)
    } else {
        let s = read(&marker, 4096)?;
        let dir = local(&root.join(s.trim().strip_prefix("gitdir: ")?))?;
        let common = local(&dir.join(read(&dir.join("commondir"), 4096)?.trim()))?;
        if dir.parent()? != common.join("worktrees")
            || local(&dir.join(read(&dir.join("gitdir"), 4096)?.trim()))? != marker
        {
            return None;
        }
        (dir, common)
    };
    for p in [
        dir.join("HEAD"),
        common.join("objects"),
        common.join("refs"),
        common.join("config"),
    ] {
        local(&p)?;
    }
    let info = common.join("objects/info");
    if present(&info)? {
        local(&info)?;
    }
    for p in [
        common.join("objects/info/alternates"),
        dir.join("config.worktree"),
        common.join("packed-refs"),
        common.join("refs/heads"),
        common.join("refs/tags"),
        common.join("refs/remotes"),
    ] {
        if present(&p)? {
            local(&p)?;
            if p.ends_with("alternates") || p.ends_with("config.worktree") {
                return None;
            }
        }
    }
    let cfg = read(&common.join("config"), LIMIT)?;
    let lower = cfg.trim_start_matches('\u{feff}').to_ascii_lowercase();
    for line in lower.lines().map(str::trim) {
        if line.starts_with('[') && line[1..].trim_start().starts_with("include")
            || line.ends_with('\\')
            || [
                "worktree",
                "fsmonitor",
                "partialclone",
                "promisor",
                "sshcommand",
                "hookspath",
                "alternaterefscommand",
                "attributesfile",
                "excludesfile",
            ]
            .iter()
            .any(|key| line.starts_with(key))
        {
            return None;
        }
    }
    Some((root, dir, common, digest(cfg.as_bytes())))
}
pub(super) fn lookup(
    refs: &Refs,
    base: &Path,
    key: String,
    cache: &Cache,
    stop: &AtomicBool,
) -> Option<(bool, Option<Arc<Items>>)> {
    let config = settings()?;
    let data = read(&config, 32768)?;
    let exe = Path::new(data.split_once('\n')?.1);
    if identity(exe)? != data || stop.load(Relaxed) {
        return None;
    }
    let (root, dir, common, stamp) = repository(base)?;
    let head = read(&dir.join("HEAD"), 4096)?;
    let generation = sources::epoch(&config)?;
    let key = format!("{key}/{root:?}/{dir:?}/{common:?}/{stamp}/{data}/{head}/{generation:?}");
    if matches!(refs, Refs::Modified) {
        let cfg = read(&common.join("config"), LIMIT)?;
        if cfg.to_ascii_lowercase().contains("filter") || cfg.contains('\u{feff}') {
            return None;
        }
        if present(&dir.join("index"))? {
            local(&dir.join("index"))?;
        }
    }
    if matches!(refs, Refs::Stash) {
        let path = common.join("logs/refs/stash");
        let log = read(&path, LIMIT)?;
        let answer = cache.fetch(
            format!("{key}/{}", digest(log.as_bytes())),
            false,
            stop,
            || {
                Some(
                    log.lines()
                        .rev()
                        .take(256)
                        .enumerate()
                        .map(|(i, _)| (format!("stash@{{{i}}}"), "stash"))
                        .collect(),
                )
            },
        );
        return (read(&path, LIMIT)? == log
            && read(&config, 32768)? == data
            && sources::epoch(&config)? == generation
            && read(&dir.join("HEAD"), 4096)? == head)
            .then_some(answer);
    }
    let load = || {
        let mut cmd = Command::new(exe);
        cmd.current_dir(base).env_clear();
        #[cfg(windows)]
        if let Some(system) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", system);
        }
        cmd.env("GIT_DIR", &dir)
            .env("GIT_WORK_TREE", &root)
            .env("GIT_COMMON_DIR", &common)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_PAGER", "")
            .env("LC_ALL", "C")
            .args([
                "--no-pager",
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "protocol.allow=never",
            ]);
        match refs {
            Refs::Modified => cmd.args(["ls-files", "--modified", "-z", "--", "."]),
            Refs::Remotes => cmd.arg("remote"),
            _ => cmd.args([
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
                "refs/tags",
                "refs/remotes",
            ]),
        };
        parse(refs, &run(cmd, stop)?)
    };
    let result = if matches!(refs, Refs::Modified) {
        (true, load().map(Arc::new))
    } else {
        cache.fetch(key, true, stop, load)
    };
    (read(&config, 32768)? == data
        && sources::epoch(&config)? == generation
        && read(&dir.join("HEAD"), 4096)? == head
        && repository(base)?.3 == stamp)
        .then_some(result)
}

fn parse(refs: &Refs, output: &str) -> Option<Items> {
    use Refs::*;
    if matches!(refs, Modified) {
        if !output.is_empty() && !output.ends_with('\0') {
            return None;
        }
        return Some(
            output
                .split_terminator('\0')
                .map(|s| (s.to_owned(), "modified"))
                .collect(),
        );
    }
    let mut items = Vec::new();
    let heads: std::collections::BTreeSet<_> = output
        .lines()
        .filter_map(|v| v.strip_prefix("refs/heads/"))
        .collect();
    for line in output.lines() {
        let (label, kind) = if matches!(refs, Remotes) {
            (line.to_owned(), "remote")
        } else if let Some(name) = line.strip_prefix("refs/heads/") {
            if !matches!(refs, Branches | Revisions) {
                continue;
            }
            (name.to_owned(), "branch")
        } else if let Some(name) = line.strip_prefix("refs/tags/") {
            if !matches!(refs, Revisions) {
                continue;
            }
            (
                if heads.contains(name) {
                    format!("refs/tags/{name}")
                } else {
                    name.into()
                },
                "tag",
            )
        } else if let Some(name) = line.strip_prefix("refs/remotes/") {
            if name.ends_with("/HEAD") {
                continue;
            }
            match refs {
                Destination(remote) => {
                    let Some(v) = name.strip_prefix(remote).and_then(|s| s.strip_prefix('/'))
                    else {
                        continue;
                    };
                    (v.into(), "remote-branch")
                }
                RemoteBranches | Revisions => (
                    if heads.contains(name) {
                        line.into()
                    } else {
                        name.into()
                    },
                    "remote-branch",
                ),
                _ => continue,
            }
        } else {
            return None;
        };
        items.push((label, kind));
    }
    Some(items)
}

// Drain both pipes without a reader thread. A descendant holding a write
// handle cannot postpone cancellation or the deadline.
fn available(file: &fs::File) -> Option<usize> {
    #[cfg(windows)]
    let mut n = 0u32;
    #[cfg(unix)]
    let mut n = 0i32;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::ptr::null_mut;
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        if unsafe {
            PeekNamedPipe(
                file.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut n,
                null_mut(),
            )
        } == 0
        {
            return (std::io::Error::last_os_error().raw_os_error() == Some(109)).then_some(0);
        }
    }
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::ioctl(file.as_raw_fd(), libc::FIONREAD, &mut n) } < 0 {
            return None;
        }
    }
    Some(n as usize)
}

fn run(cmd: Command, stop: &AtomicBool) -> Option<String> {
    String::from_utf8(run_bytes(cmd, stop)?).ok()
}
pub(super) fn run_bytes(cmd: Command, stop: &AtomicBool) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(300);
    let (mut out, w) = crate::shell::make_pipe_sized(8192).ok()?;
    let (mut err, e) = crate::shell::make_pipe_sized(8192).ok()?;
    if stop.load(Relaxed) {
        return None;
    }
    #[cfg(windows)]
    let mut child = {
        let mut io = crate::shell::Io {
            fds: Default::default(),
            extra: None,
        };
        io.set_fd(1, Some(Arc::new(w)));
        io.set_fd(2, Some(Arc::new(e)));
        crate::proc::spawn(&cmd, &io, crate::proc::CommandKind::Timeout, Some(false)).ok()?
    };
    #[cfg(unix)]
    let mut child = {
        use std::{os::unix::process::CommandExt, process::Stdio};
        let mut cmd = cmd;
        cmd.process_group(0)
            .stdin(Stdio::null())
            .stdout(w)
            .stderr(e)
            .spawn()
            .ok()?
    };
    let mut bytes = Vec::new();
    let mut total = 0;
    let mut exit = None;
    let result = (|| {
        let mut block = [0; 8192];
        while !stop.load(Relaxed) && Instant::now() < deadline {
            let prev = total;
            for (file, stdout) in [(&mut out, true), (&mut err, false)] {
                let len = available(file)?.min(block.len());
                if len > 0 {
                    let n = file.read(&mut block[..len]).ok()?;
                    total += n;
                    if total > 65536 {
                        return None;
                    }
                    if stdout {
                        bytes.extend_from_slice(&block[..n])
                    }
                }
            }
            if total != prev {
                continue;
            }
            if let Some(ok) = exit {
                return if ok { Some(bytes) } else { None };
            }
            if let Some(status) = child.try_wait().ok()? {
                exit = Some(status.success());
            } else {
                std::thread::sleep(Duration::from_millis(4))
            }
        }
        None
    })();
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    if exit.is_none() {
        #[cfg(windows)]
        {
            crate::proc::signal(&child, 9);
            let _ = child.wait_bg();
        }
        #[cfg(unix)]
        {
            let _ = child.wait();
        }
    }
    result
}
