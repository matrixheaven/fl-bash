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
        .env("PATH", "")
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
    let out = run(&cwd, "type -t clear; type -t cls; clear; cls; command clear -x", false);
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
        let mode = if cfg!(windows) {
            "chmod 444 src; stat -c %a link; chmod 666 link; stat -c %a src; install src dist"
        } else {
            "chmod 600 src; stat -c %a link; chmod 640 link; stat -c %a src; install -m 640 src dist"
        };
        let out = run(&cwd, &format!(
            "set -e; printf abc > src; ln src link; stat -c '%n %s %F %h %%' src; install -d dist; {mode}; cat dist/src"
        ), subprocess);
        assert!(out.status.success(), "{out:?}");
        let expected = if cfg!(windows) {
            "444\n666\n"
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
