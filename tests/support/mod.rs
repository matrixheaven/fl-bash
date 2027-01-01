use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

pub const MODES: [&str; 3] = ["file", "-c", "standby"];

pub fn script(root: &Path, mode: &str, code: &str, subprocess: bool) -> Output {
    script_path(
        root,
        mode,
        code,
        subprocess,
        std::env::var("FSH_TEST_BIN").unwrap_or_default(),
    )
}

pub fn script_path(root: &Path, mode: &str, code: &str, subprocess: bool, path: String) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flash-sh"));
    cmd.current_dir(root).env_clear();
    let mut env = vec![("HOME", root.to_str().unwrap().to_owned()), ("PATH", path)];
    for key in ["SystemRoot", "WINDIR", "COMSPEC", "TEMP", "TMP", "PATHEXT"] {
        if let Ok(value) = std::env::var(key) {
            env.push((key, value));
        }
    }
    if subprocess {
        env.push(("FLASH_SH_NO_INPROC", "1".into()));
    }
    for (key, value) in &env {
        cmd.env(key, value);
    }
    if mode != "standby" {
        cmd.args(["--timeout", "10"]);
    }
    if mode == "-c" {
        return cmd.args(["-c", code]).output().unwrap();
    }
    if mode == "file" {
        let path = root.join("entry.sh");
        std::fs::write(&path, code).unwrap();
        let out = cmd.arg("entry.sh").output().unwrap();
        std::fs::remove_file(path).unwrap();
        return out;
    }
    assert_eq!(mode, "standby");
    let mut child = cmd
        .arg("--standby")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = [0; 4];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut ready)
        .unwrap();
    assert_eq!(&ready, b"FSHR");
    let mut frame = b"FSH1".to_vec();
    frame.extend(10000u64.to_le_bytes());
    fn field(buf: &mut Vec<u8>, s: &str) {
        buf.extend((s.len() as u32).to_le_bytes());
        buf.extend(s.as_bytes());
    }
    field(&mut frame, root.to_str().unwrap());
    field(&mut frame, code);
    frame.extend((env.len() as u32).to_le_bytes());
    for (k, v) in env {
        field(&mut frame, k);
        field(&mut frame, &v);
    }
    child.stdin.take().unwrap().write_all(&frame).unwrap();
    child.wait_with_output().unwrap()
}
