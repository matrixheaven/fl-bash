//! These routes depend solely on literal arguments, never on package metadata.
use super::*;
use std::{io::Write, process::Command};

pub(super) fn route(d: &Decision) -> Option<&'static str> {
    match (d.command.as_str(), d.raw.as_slice()) {
        ("ssh", []) => Some("ssh"),
        ("wsl", [arg]) if matches!(arg.as_str(), "-d" | "--distribution") => Some("wsl"),
        ("docker", [arg])
            if matches!(
                arg.as_str(),
                "start" | "stop" | "restart" | "logs" | "exec" | "inspect"
            ) =>
        {
            Some("docker")
        }
        _ => None,
    }
}
pub(super) fn epoch(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(local(path)?).ok()?.modified().ok()
}
fn settings(name: &str) -> Option<PathBuf> {
    if !matches!(name, "ssh" | "wsl" | "docker" | "git") {
        return None;
    }
    Some(git::settings()?.with_file_name(format!(".fsh-completion-{name}")))
}
pub(in super::super) fn provider(args: Vec<String>) -> Result<String, String> {
    let [action, name, rest @ ..] = args.as_slice() else {
        return Err("expected provider name".into());
    };
    let file = settings(name).ok_or("expected ssh, wsl, docker or git and local HOME")?;
    let io = |e: std::io::Error| e.to_string();
    let data = match (action.as_str(), rest) {
        ("disable", []) => {
            if present(&file).ok_or("cannot inspect settings")? {
                fs::remove_file(file).map_err(io)?
            }
            return Ok(format!("{name} disabled"));
        }
        ("clear", []) => read(&file, 32768).ok_or("provider disabled")?,
        ("enable", []) if name == "ssh" => "literal-hosts".to_string(),
        ("enable", [flag, path])
            if flag == "--exe" && matches!(name.as_str(), "git" | "wsl" | "docker") =>
        {
            git::identity(Path::new(&crate::path::to_native(path)))
                .ok_or("expected local absolute executable")?
        }
        _ => {
            return Err("enable ssh | enable git|wsl|docker --exe FILE | disable|clear NAME".into())
        }
    };
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    let mut f = fs::File::create_new(&tmp).map_err(io)?;
    let result = f.write_all(data.as_bytes()).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = result.and_then(|_| fs::rename(&tmp, file)) {
        let _ = fs::remove_file(tmp);
        return Err(io(e));
    }
    Ok(format!(
        "{name} {}",
        if action == "clear" {
            "cleared"
        } else {
            "enabled"
        }
    ))
}

fn hosts(text: &str, stop: &AtomicBool) -> Option<Items> {
    let start = Instant::now();
    let mut items = Items::new();
    for line in text.lines() {
        if stop.load(Relaxed) || start.elapsed() > Duration::from_millis(100) {
            return None;
        }
        let mut tokens = line.split('#').next()?.split_ascii_whitespace();
        if !tokens
            .next()
            .is_some_and(|k| k.eq_ignore_ascii_case("host"))
        {
            continue;
        }
        for s in tokens {
            if s.chars().all(|c| c.is_alphanumeric() || "._-".contains(c)) {
                items.push((s.to_string(), "host"))
            }
        }
    }
    Some(items)
}

pub(super) fn lookup(
    name: &str,
    key: String,
    cache: &Cache,
    stop: &AtomicBool,
) -> Option<(bool, Option<Arc<Items>>)> {
    let file = settings(name)?;
    let data = read(&file, 32768)?;
    let generation = epoch(&file)?;
    let key = format!("{key}/{generation:?}/{data}");
    let home = file.parent()?;
    let answer = if name == "ssh" {
        if data != "literal-hosts" {
            return None;
        }
        let path = home.join(".ssh/config");
        let s = read(&path, 65536)?;
        let answer = cache.fetch(
            format!("{key}/{}", digest(s.as_bytes())),
            false,
            stop,
            || hosts(&s, stop),
        );
        if read(&path, 65536)? != s {
            return None;
        }
        answer
    } else {
        let exe = Path::new(data.split_once('\n')?.1);
        if git::identity(exe)? != data {
            return None;
        }
        let mut cmd = Command::new(exe);
        cmd.current_dir(home).env_clear();
        #[cfg(windows)]
        for k in ["SystemRoot", "USERPROFILE", "LOCALAPPDATA"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        if name == "docker" {
            if [
                "DOCKER_HOST",
                "DOCKER_CONTEXT",
                "DOCKER_CONFIG",
                "DOCKER_TLS_VERIFY",
            ]
            .iter()
            .any(|k| std::env::var_os(k).is_some())
            {
                return None;
            }
            let config = home.join(".docker");
            if present(&config)? {
                local(&config)?;
                let path = config.join("config.json");
                if present(&path)? {
                    let J::Obj(obj) = parse_fixture(&read(&path, 65536)?).ok()? else {
                        return None;
                    };
                    if obj.iter().any(|(k, v)| {
                        &**k == "currentContext"
                            && !matches!(v,J::Str(s) if &**s=="default"||s.is_empty())
                    }) {
                        return None;
                    }
                }
            }
            let endpoint = if cfg!(windows) {
                "npipe:////./pipe/docker_engine"
            } else {
                "unix:///var/run/docker.sock"
            };
            cmd.env("HOME", home).env("USERPROFILE", home);
            cmd.args(["--host", endpoint, "ps", "-a", "--format", "{{.Names}}"]);
        } else {
            cmd.args(["--list", "--quiet"]);
        }
        cache.fetch(key, true, stop, || {
            let bytes = git::run_bytes(cmd, stop)?;
            let s = if name == "wsl" && (bytes.starts_with(&[255, 254]) || bytes.contains(&0)) {
                if bytes.len() % 2 != 0 {
                    return None;
                }
                String::from_utf16(
                    &bytes
                        .chunks_exact(2)
                        .map(|p| u16::from_le_bytes([p[0], p[1]]))
                        .collect::<Vec<_>>(),
                )
                .ok()?
            } else {
                String::from_utf8(bytes).ok()?
            };
            Some(
                s.trim_start_matches('\u{feff}')
                    .lines()
                    .map(|s| {
                        (
                            s.into(),
                            if name == "wsl" {
                                "distribution"
                            } else {
                                "container"
                            },
                        )
                    })
                    .collect(),
            )
        })
    };
    (read(&file, 32768)? == data && epoch(&file)? == generation).then_some(answer)
}
