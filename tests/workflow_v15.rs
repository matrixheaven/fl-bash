use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(cwd: &Path, script: &str, subprocess: bool) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    child
        .current_dir(cwd)
        .env_remove("FLASH_SH_APPLET")
        .env_remove("FLASH_SH_NO_APPLETS")
        .env_remove("FLASH_SH_ENCODED")
        .env_remove("FLASH_SH_NO_INPROC")
        .env("PATH", std::env::var_os("FSH_TEST_BIN").unwrap_or_default())
        .arg("-c")
        .arg(script);
    if subprocess {
        child.env("FLASH_SH_NO_INPROC", "1");
    }
    child.output().unwrap()
}

#[cfg(windows)]
#[test]
fn clear_without_external_tools() {
    let cwd = std::env::temp_dir();
    let out = run(
        &cwd,
        "type -t clear; type -t cls; clear; cls; command clear -x",
        false,
    );
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        out.stdout,
        b"builtin\nbuiltin\n\x1b[H\x1b[2J\x1b[3J\x1b[H\x1b[2J\x1b[3J\x1b[H\x1b[2J"
    );
    let invalid = run(&cwd, "clear -z", false);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("usage: clear"));
    let closed = run(&cwd, "clear >&-", false);
    assert_eq!(closed.status.code(), Some(1));
}

#[test]
fn native_tools_and_explicit_permissions() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = Scratch(std::env::temp_dir().join(format!("fsh-v15-{}-{stamp}", std::process::id())));
    fs::create_dir(&tmp.0).unwrap();
    for subprocess in [false, true] {
        let cwd = tmp.0.join(if subprocess { "subprocess" } else { "inproc" });
        fs::create_dir(&cwd).unwrap();
        fs::write(cwd.join("src"), b"abc").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(cwd.join("src"), fs::Permissions::from_mode(0o600)).unwrap();
        }
        let mode = if cfg!(windows) {
            "install src dist"
        } else {
            "install -m 640 src dist"
        };
        let out = run(&cwd, &format!(
            "set -e; ln src link; stat -c '%n %s %F %h %%' src; install -d dist; stat -c %a link; {mode}; stat -c %a dist/src; cat dist/src"
        ), subprocess);
        assert!(out.status.success(), "{out:?}");
        let expected = if cfg!(windows) {
            "666\n666\n"
        } else {
            "600\n640\n"
        };
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("src 3 regular file 2 %\n{expected}abc")
        );
        assert!(out.stderr.is_empty(), "{out:?}");

        let out = run(&cwd, "stat -c %s src missing src", subprocess);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert_eq!(out.stdout, b"3\n3\n");
        assert!(String::from_utf8_lossy(&out.stderr).contains("missing"));

        let out = run(
            &cwd,
            "set -e -o pipefail; printf '中e\\u0301👩‍💻\\r\\nend' | rev | dos2unix | unix2dos",
            subprocess,
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, "👩‍💻é中\r\ndne".as_bytes());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(cwd.join("dist/src"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o640
            );
            let out = run(
                &cwd,
                "set -e; ln -s src symbol; stat -c %F symbol; stat -L -c '%F %s' symbol",
                subprocess,
            );
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, b"symbolic link\nregular file 3\n");
        }
    }
}

mod support;

fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn visit(base: &Path, dir: &Path, files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(base).unwrap().to_owned();
            if path.is_dir() {
                files.insert(relative, Vec::new());
                visit(base, &path, files);
            } else {
                files.insert(relative, fs::read(path).unwrap());
            }
        }
    }
    let mut files = Default::default();
    visit(root, root, &mut files);
    files
}

#[test]
fn s29_offline_entry_points() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp =
        Scratch(std::env::temp_dir().join(format!("fsh workflow {} {stamp}", std::process::id())));
    let fallback = format!("build tools/backup{}", std::env::consts::EXE_SUFFIX);
    let build = format!(
        r#"shopt -s execfail
exec './build tools/missing' 2>failure
rc=$?
rm failure
echo "fallback:$rc"
exec './{fallback}' -c 'echo built > artifact; cat artifact'
echo unexpected"#
    );
    for (case, code, stdout) in [
        ("build", build.as_str(), "fallback:127\nbuilt\n"),
        (
            "nul",
            r#"set -eo pipefail
printf '%s\0' '中文 甲' '乙 文件' | xargs -0 cat > joined
cat joined"#,
            "甲\n乙\n",
        ),
        (
            "crlf",
            "set -e; sed -i 's/^a/X/' config; cat config",
            "X\r\nb\r\n",
        ),
    ] {
        for mode in support::MODES {
            for subprocess in [false, true] {
                for preferred in [false, true] {
                    let dir = tmp
                        .0
                        .join(format!("{case}-{mode}-{subprocess}-{preferred}"));
                    fs::create_dir_all(&dir).unwrap();
                    match case {
                        "build" => {
                            fs::create_dir(dir.join("build tools")).unwrap();
                            fs::copy(env!("CARGO_BIN_EXE_flash-sh"), dir.join(&fallback)).unwrap();
                        }
                        "nul" => {
                            fs::write(dir.join("中文 甲"), "甲\n").unwrap();
                            fs::write(dir.join("乙 文件"), "乙\n").unwrap();
                        }
                        _ => fs::write(dir.join("config"), b"a\r\nb\r\n").unwrap(),
                    }
                    let mut expected = snapshot(&dir);
                    let (name, data) = match case {
                        "build" => ("artifact", "built\n"),
                        "nul" => ("joined", stdout),
                        _ => ("config", stdout),
                    };
                    expected.insert(PathBuf::from(name), data.as_bytes().to_vec());
                    let out = if preferred {
                        let tools =
                            std::env::var_os("FSH_TEST_BIN").expect("stage the tools fixture");
                        let user = tmp.0.join("user bin");
                        fs::create_dir_all(&user).unwrap();
                        let path = std::env::join_paths([user.as_os_str(), &tools]).unwrap();
                        support::script_path(
                            &dir,
                            mode,
                            code,
                            subprocess,
                            path.into_string().unwrap(),
                        )
                    } else {
                        support::script(&dir, mode, code, subprocess)
                    };
                    assert!(
                        out.status.success() && out.stderr.is_empty(),
                        "{dir:?} {out:?}"
                    );
                    assert_eq!(out.stdout, stdout.as_bytes(), "{dir:?} {out:?}");
                    let actual = snapshot(&dir);
                    assert_eq!(
                        actual.keys().collect::<Vec<_>>(),
                        expected.keys().collect::<Vec<_>>(),
                        "{dir:?}"
                    );
                    for (file, bytes) in expected {
                        assert!(actual[&file] == bytes, "{dir:?} {file:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn s222_core_only_without_any_search_path() {
    let dir = Scratch(std::env::temp_dir().join(format!("fsh core only {}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    for mode in support::MODES {
        let out = support::script_path(
            &dir.0,
            mode,
            "printf 'core\\n'; gzip --version 2>/dev/null",
            false,
            String::new(),
        );
        assert_eq!(out.status.code(), Some(127), "{out:?}");
        assert_eq!(out.stdout, b"core\n");
        assert!(out.stderr.is_empty() && snapshot(&dir.0).is_empty());
    }
}
