//! Explicit local discovery only. An on-disk match is not a launch test.
use super::*;
use crate::{
    builtins,
    discovery::{hit, local, path_dirs, spelling, tool},
};

fn known() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        dirs.push(exe.with_file_name("bin"));
    }
    #[cfg(windows)]
    {
        for (key, sub) in [("ProgramFiles", "Git"), ("LOCALAPPDATA", "Programs/Git")] {
            if let Some(base) = std::env::var_os(key) {
                let root = PathBuf::from(base).join(sub);
                dirs.extend(["usr/bin", "mingw64/bin", "cmd"].map(|d| root.join(d)));
            }
        }
        dirs.push(PathBuf::from(r"C:\msys64\usr\bin"));
    }
    #[cfg(unix)]
    dirs.extend(["/usr/local/bin", "/usr/bin", "/bin"].map(PathBuf::from));
    dirs
}

fn hint(name: &str) -> &'static str {
    match name {
        "base32"|"cksum"|"sha1sum"|"sha512sum"|"numfmt"|"unexpand"|"csplit"|"truncate"|"column"|"xxd"|"iconv"|"file"|"xz"|"unxz"|"xzcat"|"lzma"|"unlzma"|"lzcat"|"bzip2"|"bunzip2"|"bzcat"|"zcat"|"zstd"|"unzstd"|"zstdcat"|"lz4"|"brotli"|"patch"|"rg"|"fd"|"bat"|"tar"|"zip"|"unzip"|"7z" => tr(
            "重新运行 setup.exe 勾选此命令，或将自己的程序目录加入 PATH。",
            "Select this command in setup.exe or add your own program directory to PATH."),
        "rsync" if cfg!(windows) => tr("在 setup.exe 勾选 rsync，或使用 PATH 中的现有安装。","Select rsync in setup.exe or use an existing installation on PATH."),
        "ps"|"df"|"free"|"less" if cfg!(windows) => tr(
            "在 setup.exe 勾选系统工具或 less，或将自己的程序目录加入 PATH。",
            "Select system tools or less in setup.exe, or add your program directory to PATH."),
        "edit" => tr("请检查 Windows 系统目录或从 Microsoft Edit 官方发行页选装。","Check System32 or install Microsoft Edit from its official releases."),
        "less"|"diff3"|"perl"|"openssl"|"rsync" => tr(
            "检查 Git 或 MSYS2 的完整安装，保留相邻 DLL。可用 --dir 指定其 bin 目录。",
            "Check a complete Git or MSYS2 installation with its DLLs. Pass its bin directory with --dir."),
        _ => tr("检查安装器选项或把可信程序的目录放到 PATH 前面，再运行 hash -r。",
                "Check setup choices or put a trusted directory first on PATH, then run hash -r."),
    }
}

fn runtime(p: &Path) -> &'static str {
    #[cfg(windows)]
    if let Some(name) = p.file_stem().and_then(|n|n.to_str()) {
        use sha2::{Digest,Sha256};
        let pinned = match name.to_ascii_lowercase().as_str() {
            "rg" => Some(("a140ac0ec5346e6aa59e13bdb09f001237632bafcede54c13b885e08efcecf64", "upstream-rg-16.0.0")),
            "fd" => Some(("2fe8ed92c57e0d1b3a84b66cf69ec8fac15330d0012147a64b4be521bbddfa83", "upstream-fd-v10.5.2")),
            "bat" => Some(("2bbc1d075854847671e92646fa3b8df65265683d82a4e0011dfbcd87e94b40f4", "upstream-bat-v0.27.0")),
            _ => None,
        };
        if let Some((expected,label))=pinned {
            use std::io::Read;
            let mut bytes=Vec::new();
            if local(p).is_some() && std::fs::File::open(p).and_then(|f|f.take(16<<20).read_to_end(&mut bytes)).is_ok()
                && Sha256::digest(&bytes).iter().map(|b|format!("{b:02x}")).collect::<String>()==expected {
                return label;
            }
        }
    }
    if tool(p) {
        return "fsh-tools";
    }
    #[cfg(windows)]
    if p.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe")) {
        use std::io::Read;
        // A bounded import-name hint, never a loader. No attempt to resolve or load DLLs.
        let dll = p.with_file_name("msys-2.0.dll");
        let mut buf = Vec::new();
        if local(&dll).is_none()
            && std::fs::File::open(p)
                .and_then(|f| f.take(4 * 1024 * 1024).read_to_end(&mut buf))
                .is_ok()
            && buf.starts_with(b"MZ")
            && memchr::memmem::find(&buf, b"msys-2.0.dll\0").is_some()
        {
            return "missing-adjacent-msys";
        }
    }
    "unknown"
}

fn label(kind: &str) -> &str {
    match kind {
        "builtin" => tr("Shell 内建", "Shell builtin"),
        "first" => tr("PATH 首选", "First on PATH"),
        "other" => tr("其他位置", "Other location"),
        "missing" => tr("未找到", "Missing"),
        "missing-adjacent-msys" => tr(
            "未找到相邻的 msys-2.0.dll，检查完整安装",
            "No adjacent msys-2.0.dll, check the full installation",
        ),
        "fsh-tools" => "fsh-tools",
        s if s.starts_with("upstream-") => s,
        _ => tr("版本及运行时未验证", "Version and runtime unverified"),
    }
}

fn json(s: &str) -> String {
    let mut out = String::new();
    push_json_str(&mut out, s);
    out
}

pub(crate) fn run(args: Vec<String>) -> io::Result<i32> {
    let cwd = std::env::current_dir()?;
    let value = std::env::var("PATH").unwrap_or_default();
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let mut as_json = false;
    let mut names = Vec::new();
    let mut extra = Vec::new();
    let mut it = args.into_iter();
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: fsh --doctor --find NAME... [--dir DIR] [--json]",
        )
    };
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" if !as_json => as_json = true,
            "--dir" => {
                let dir = it.next().ok_or_else(usage)?;
                if dir.is_empty() || dir.starts_with("//") || dir.starts_with(r"\\") {
                    return Err(usage());
                }
                extra.push(path::resolve(&cwd, &dir));
            }
            s if !s.is_empty()
                && !s.starts_with('-')
                && !s.ends_with('.')
                && s.chars().all(|c| c.is_alphanumeric() || "._+-".contains(c)) =>
            {
                names.push(arg)
            }
            _ => return Err(usage()),
        }
    }
    if names.is_empty() {
        return Err(usage());
    }
    let mut dirs = Vec::new();
    let mut skipped = 0;
    for dir in path_dirs(&cwd, &value) {
        if let Some(p) = dir {
            dirs.push((p, true))
        } else {
            skipped += 1
        }
    }
    for d in extra.into_iter().chain(known()) {
        if let Some(p) = local(&d).filter(|p| p.is_dir()) {
            dirs.push((p, false))
        }
    }
    let mut out = String::new();
    let mut missing = false;
    let mut rows = Vec::new();
    for name in names {
        let builtin = builtins::is_builtin(&name);
        let self_shell = shell::self_shell(&name);
        if self_shell {
            let _ = writeln!(
                out,
                "{name}  {}",
                tr(
                    "直接调用优先使用当前 fsh",
                    "Bare command uses this fsh first"
                )
            );
        }
        let mut seen = Vec::new();
        let mut entries = Vec::new();
        let mut first = true;
        if builtin {
            let _ = writeln!(out, "{name}  {}", label("builtin"));
        }
        for (dir, on_path) in &dirs {
            let Some(p) = hit(dir, &name, &extensions).and_then(|p| local(&p)) else {
                continue;
            };
            let p = spelling(p);
            if seen.contains(&p) {
                continue;
            }
            let kind = if *on_path && first { "first" } else { "other" };
            let status = runtime(&p);
            let version = if status == "fsh-tools" && cfg!(windows) {
                Some(env!("CARGO_PKG_VERSION"))
            } else if status.starts_with("upstream-") {
                status.rsplit('-').next().map(|v| v.trim_start_matches('v'))
            } else {
                None
            };
            let _ = writeln!(
                out,
                "{name}  {}  {}  {} {}",
                label(kind),
                p.display(),
                label(status),
                version.unwrap_or("")
            );
            entries.push(format!(
                r#"{{"source":"{kind}","path":{},"runtime":"{status}","version":{}}}"#,
                json(&p.to_string_lossy()),
                version.map(json).as_deref().unwrap_or("null")
            ));
            seen.push(p);
            first = false;
        }
        if seen.is_empty() && !builtin && !self_shell {
            missing = true;
            let _ = writeln!(out, "{name}  {}  {}", label("missing"), hint(&name));
        } else if !builtin && !seen.is_empty() {
            let _ = writeln!(
                out,
                "  {}",
                tr(
                    "确认可信后用绝对路径试跑。调整 PATH 后执行 hash -r。",
                    "After checking trust, try the absolute path. Run hash -r after changing PATH."
                )
            );
        }
        rows.push(format!(
            r#"{{"name":{},"builtin":{builtin},"self_shell":{self_shell},"matches":[{}]}}"#,
            json(&name),
            entries.join(",")
        ));
    }
    if as_json {
        out = format!(
            r#"{{"schema":1,"commands":[{}],"skipped":{skipped}}}"#,
            rows.join(",")
        );
        out.push('\n');
    } else if skipped != 0 {
        let _=writeln!(out,"{} {skipped}",tr("已跳过不可用、链接或非本地目录，顺序仅涵盖已检查的位置。数量","Unavailable, linked or nonlocal directories skipped. Order covers checked locations only. Count"));
    }
    io::stdout().lock().write_all(out.as_bytes())?;
    Ok(i32::from(missing))
}
