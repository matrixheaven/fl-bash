use crate::{check::push_json_str, messages::tr, path, shell};
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

fn same_file(a: &Path, b: &Path) -> bool {
    let (a, b) = (a.canonicalize(), b.canonicalize());
    match (a, b) {
        (Ok(a), Ok(b)) if cfg!(windows) => a.as_os_str().eq_ignore_ascii_case(b.as_os_str()),
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(windows)]
fn wsl_launchers() -> Vec<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0; 32768];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let mut launchers = Vec::new();
    if n > 0 && n < buf.len() {
        let system = PathBuf::from(OsString::from_wide(&buf[..n]));
        launchers.extend(
            ["bash.exe", "wsl.exe"]
                .map(|n| system.join(n))
                .into_iter()
                .filter(|p| p.is_file()),
        );
    }
    if let Some(appdata) = std::env::var_os("LOCALAPPDATA") {
        let aliases = PathBuf::from(appdata).join(r"Microsoft\WindowsApps");
        launchers.extend(
            ["bash.exe", "wsl.exe"]
                .map(|n| aliases.join(n))
                .into_iter()
                .filter(|p| std::fs::symlink_metadata(p).is_ok()),
        );
    }
    launchers
}

#[cfg(not(windows))]
fn wsl_launchers() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
fn vt_output() -> bool {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_OUTPUT_HANDLE,
    };
    let mut mode = 0;
    (unsafe { GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mut mode) } != 0)
        && (mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0)
}

#[cfg(not(windows))]
fn vt_output() -> bool {
    io::stdout().is_terminal() && std::env::var("TERM").is_ok_and(|t| t != "dumb")
}

pub fn tools() -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let sh = shell::Shell::new("fsh", vec![]);
    for name in ["gzip", "gunzip", "nohup", "envsubst", "openssl", "perl", "bzip2",
                 "xz", "patch", "jq", "python", "node", "npm", "cmd.exe"] {
        match sh.resolve_command(name) {
            shell::Resolved::Applet => writeln!(out, "{name}\tbuiltin")?,
            shell::Resolved::Path(p) => writeln!(out, "{name}\texternal\t{}", p.display())?,
            _ => writeln!(out, "{name}\tmissing\tadd its trusted bin directory to PATH or FLASH_SH_TOOLS")?,
        }
    }
    out.flush()
}

pub fn run(json: bool) -> io::Result<i32> {
    let program = std::env::current_exe()?;
    let cwd = std::env::current_dir()?;
    let pathv = std::env::var("PATH").unwrap_or_default();
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let names: &[&str] = if path::IS_WIN {
        &["fsh", "sh", "bash", "bash.exe", "git.exe", "pwsh.exe", "powershell.exe"]
    } else {
        &["fsh", "sh", "bash", "git", "pwsh"]
    };
    let commands: Vec<_> = names
        .iter()
        .map(|&name| {
            let mut matches: Vec<PathBuf> = Vec::new();
            for hit in shell::find_on_path(&cwd, &pathv, name, &extensions) {
                if !matches.iter().any(|p| p == &hit || same_file(p, &hit)) {
                    matches.push(hit);
                }
            }
            (name, matches)
        })
        .collect();
    let launchers = wsl_launchers();
    let fsh_shadowed = commands[0]
        .1
        .first()
        .is_some_and(|p| !same_file(p, &program));
    let fsh_conflict = fsh_shadowed || commands[0].1.len() > 1;
    let (stdin, stdout, stderr) = (
        io::stdin().is_terminal(),
        io::stdout().is_terminal(),
        io::stderr().is_terminal(),
    );
    let vt = vt_output();
    let self_sh = shell::self_shell("sh");
    let version = env!("CARGO_PKG_VERSION");
    let (arch, os) = (std::env::consts::ARCH, std::env::consts::OS);
    let mut out = String::new();
    if json {
        fn paths(out: &mut String, paths: &[PathBuf]) {
            out.push('[');
            for (i, p) in paths.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_json_str(out, &p.to_string_lossy());
            }
            out.push(']');
        }
        let _ = write!(out, "{{\"schema\":1,\"version\":\"{version}\",\"arch\":\"{arch}\",\"os\":\"{os}\",\"executable\":");
        push_json_str(&mut out, &program.to_string_lossy());
        let _ = write!(out, ",\"terminal\":{{\"stdin\":{stdin},\"stdout\":{stdout},\"stderr\":{stderr},\"vt_output\":{vt}}},\"fsh_shadowed\":{fsh_shadowed},\"fsh_conflict\":{fsh_conflict},\"self_sh\":{self_sh},\"path_hits\":{{");
        for (i, (name, hits)) in commands.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_json_str(&mut out, name);
            out.push(':');
            paths(&mut out, hits);
        }
        out.push_str("},\"wsl_launchers\":");
        paths(&mut out, &launchers);
        out.push_str("}\n");
    } else {
        let _ = writeln!(
            out,
            "flash-sh {version} ({os}/{arch})\n{}: {}",
            tr("可执行文件", "Executable"), program.display()
        );
        let _ = writeln!(
            out,
            "{}: stdin={stdin} stdout={stdout} stderr={stderr} vt_output={vt}", tr("终端", "Terminal")
        );
        let _ = writeln!(out, "{}: {self_sh}", tr("调用 sh 或 bash 时优先使用本程序", "Prefer this shell for bare sh and bash"));
        for (name, hits) in commands {
            let _ = writeln!(out, "{name} {}:", tr("在 PATH 中的位置", "on PATH"));
            if hits.is_empty() {
                out.push_str(tr("  (未找到)\n", "  (not found)\n"));
            }
            for hit in hits {
                let _ = writeln!(out, "  {}", hit.display());
            }
        }
        if fsh_conflict {
            out.push_str(tr("警告：PATH 中存在冲突的 fsh 安装。\n", "Warning: PATH has a conflicting fsh installation.\n"));
        }
        if path::IS_WIN {
            out.push_str(
                tr("WSL 启动器或别名文件（文件存在不代表发行版可用）\n", "WSL launcher or alias files (presence does not imply a working distribution):\n"),
            );
            if launchers.is_empty() {
                out.push_str(tr("  (标准位置未找到)\n", "  (none found in standard locations)\n"));
            }
            for p in launchers {
                let _ = writeln!(out, "  {}", p.display());
            }
            out.push_str(tr("PowerShell 仅检查路径，未验证启动。.ps1 优先使用 pwsh.exe，兼容脚本可回退到 powershell.exe。\n", "PowerShell discovery only, launch not verified. .ps1 prefers pwsh.exe, with powershell.exe fallback for compatible scripts.\n"));
        }
    }
    io::stdout().lock().write_all(out.as_bytes())?;
    Ok(i32::from(fsh_conflict))
}
