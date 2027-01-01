"""Time editor phases on an instrumented temporary build, never a release image."""

import argparse
import gzip
import json
import shutil
import subprocess
import tempfile
import time
from collections import defaultdict
from pathlib import Path

from interactive_matrix import Host, environment, install, sha, shell, stats

# Keep all samples in memory until normal process exit. No key text or paths
# are recorded. Overlapping scopes are inclusive and must not be summed.
PROBE = r"""
mod timing {
    use std::{io::Write, sync::Mutex, time::Instant};
    static LOG: Mutex<Vec<(&'static str, u128)>> = Mutex::new(Vec::new());
    pub struct Timer(&'static str, Instant);
    pub fn start(name: &'static str) -> Timer { Timer(name, Instant::now()) }
    impl Drop for Timer {
        fn drop(&mut self) {
            let ns = self.1.elapsed().as_nanos();
            LOG.lock().unwrap().push((self.0, ns));
        }
    }
    pub fn exit(code: i32) -> ! {
        if let Some(path) = std::env::var_os("TIMING_LOG") {
            let mut out = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
            for (name, ns) in LOG.lock().unwrap().iter() {
                writeln!(&mut out, "{name} {ns}").unwrap();
            }
        }
        std::process::exit(code)
    }
}
"""


def instrument(path, marker, phase):
    source = path.read_text(encoding="utf-8")
    if source.count(marker) != 1:
        raise ValueError(f"review timing point {marker} in {path.name}")
    code = f'let _timer = crate::timing::start("{phase}");'
    path.write_text(
        source.replace(marker, marker + "\n" + code + "\n"), encoding="utf-8"
    )


def build(root):
    project = Path(__file__).resolve().parents[1]
    for name in ("Cargo.toml", "Cargo.lock", "build.rs", "version.rs"):
        shutil.copyfile(project / name, root / name)
    for name in ("src", "runtime", "completions"):
        shutil.copytree(
            project / name, root / name, ignore=shutil.ignore_patterns("target")
        )
    main = root / "src/main.rs"
    source = main.read_text(encoding="utf-8")
    main.write_text(
        source.replace("std::process::exit(", "timing::exit(") + PROBE, encoding="utf-8"
    )
    code = root / "src/interactive"
    instrument(code / "terminal.rs", "pub fn write(&self, text: &str) {", "write")
    instrument(
        code / "terminal.rs", "pub fn geometry(&self) -> Option<Geometry> {", "geometry"
    )
    instrument(code / "editor.rs", "let previous_edit = last_edit.take();", "dispatch")
    instrument(
        code / "completion.rs",
        "session: Option<&mut super::modern::Session>, cache: Option<&project::Cache>,\n"
        ") -> Option<Matches> {",
        "find",
    )
    subprocess.run(
        [
            "cargo",
            "build",
            "--release",
            "--locked",
            "--offline",
            "-j",
            "2",
            "--target-dir",
            root / "target",
        ],
        cwd=root,
        check=True,
    )
    return root / "target/release/flash-sh.exe"


def collect(exe, host, home, mode, count, assets):
    home.mkdir()
    install(home, assets, int(mode) if mode.isnumeric() else 0)
    log = home / "events.txt"
    env = dict(environment(home, mode), TIMING_LOG=str(log))
    draft, suffix = b"cargo bui", b"ld"
    if mode == "off":
        draft, suffix = b"echo file", b"found"
        (home / "filefound").touch()
    elif mode == "500":
        draft, suffix = b"sample-499 lau", b"nch"
    elif mode.isnumeric():
        draft, suffix = b"accelerate lau", b"nch"
    elif mode in ("empty", "invalid"):
        draft, suffix = b"npm run absent", None
        (home / "package.json").write_text("{}" if mode == "empty" else "{broken")
    with shell(exe, home, env, host) as s:
        for _ in range(count):
            s.keys(b"\x15" + draft)
            s.expect(draft.split()[-1], plain=True)
            s.keys(b"\t")
            if suffix is None:
                time.sleep(0.1)
            else:
                s.expect(suffix, plain=True)
    rows = defaultdict(list)
    for line in log.read_text().splitlines():
        key, ns = line.split()
        rows[key].append(int(ns))
    assert len(rows["find"]) == count, (mode, len(rows["find"]))
    print(mode, {k: stats(v)["p95"] for k, v in rows.items()}, flush=True)
    return {k: stats(v) for k, v in rows.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--conpty-dll", type=Path, required=True)
    parser.add_argument("--assets", type=Path, required=True)
    parser.add_argument("--json-gz", type=Path, required=True)
    parser.add_argument("--count", type=int, default=100)
    args = parser.parse_args()
    dll = args.conpty_dll.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        exe = build(root)
        result = {
            "instrumented": sha(exe.read_bytes()),
            "conpty_dll": sha(dll.read_bytes()),
            "unit": "ns",
        }
        for name, host in [("system", Host(None)), ("standalone", Host(dll))]:
            result[name] = {}
            for mode in (
                "off",
                "builtin",
                "10",
                "40",
                "200",
                "500",
                "empty",
                "invalid",
            ):
                result[name][mode] = collect(
                    exe, host, root / (name + mode), mode, args.count, args.assets
                )
                args.json_gz.write_bytes(
                    gzip.compress(json.dumps(result).encode(), mtime=0)
                )


if __name__ == "__main__":
    main()
