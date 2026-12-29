"""Small offline fsh context baseline. Optional --tokens needs tiktoken and its encoding."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def sample(exe, cwd, env, cmd, encoding):
    result = subprocess.run(
        [str(exe), "-c", cmd], cwd=cwd, env=env, stdin=subprocess.DEVNULL,
        capture_output=True, timeout=5, check=False,
    )
    out, err = result.stdout.decode(), result.stderr.decode()
    payload = json.dumps(dict(cmd=cmd, exit=result.returncode, out=out, err=err),
                         ensure_ascii=False, separators=(",", ":"))
    stats = dict(cmd=cmd, exit=result.returncode, bytes=len(payload.encode()))
    if encoding:
        stats["tokens"] = len(encoding.encode_ordinary(payload))
    if err:
        raise ValueError(f"unexpected stderr from {cmd}: {err[:160]}")
    return stats, out


def measure(exe, cwd, encoding):
    env = {k: v for k, v in os.environ.items()
           if not k.upper().startswith(("FLASH_SH_", "FSH_", "BASH_FUNC_"))
           and k.upper() not in ("BASH_ENV", "ENV", "SHELLOPTS", "BASHOPTS")}
    env.update(PATH="", HOME=str(cwd), LC_ALL="C")
    (cwd / "src").mkdir()
    source = (ROOT / "src/main.rs").read_bytes()
    (cwd / "src/main.rs").write_bytes(source)
    limits = [(n, line) for n, line in enumerate(source.decode().splitlines(), 1)
              if line.strip().startswith(("const MAX_FRAME_BYTES:", "const MAX_ENV_BYTES:"))]
    if len(limits) != 2:
        raise ValueError("standby limits moved, review the source fixture")
    log = [f"test case_{i:04d} ... ok" for i in range(1000)]
    failures = ["error: src/a.rs:17:5 expected 42, got 41", "error: src/中文.rs:9:2 missing field"]
    log[213], log[706] = failures
    (cwd / "run.log").write_bytes(("\r\n".join(log) + "\r\n").encode())
    rows = []

    def check(task, cmd, required, status=0, expect_hit=True):
        stats, out = sample(exe, cwd, env, cmd, encoding)
        lines = out.splitlines()
        matches = [line in lines for line in required]
        if (matches != [expect_hit] * len(required) or (not required and out)
                or stats["exit"] != status):
            raise ValueError(f"unexpected evidence or status: {stats}, matches={matches}")
        rows.append(dict(task=task, evidence=all(matches), **stats))

    check("limits", "cat src/main.rs", [line for _, line in limits])
    for cmd in ("grep -n MAX_ src/main.rs", "grep -n 'const MAX_' src/main.rs"):
        check("limits", cmd, [f"{n}:{line}" for n, line in limits])
    check("errors", "cat run.log", failures)
    check("errors", "tail -n 20 run.log", failures, expect_hit=False)
    check("errors", "grep -n '^error:' run.log", [f"214:{failures[0]}", f"707:{failures[1]}"])
    check("short", "type pwd", ["pwd is a shell builtin"])
    check("short", "type -t pwd", ["builtin"])
    check("no-match", "grep -n '^warning:' run.log", [], status=1)
    return dict(exe_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                main_rs_sha256=hashlib.sha256(source).hexdigest(), rows=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--tokens", action="store_true", help="count o200k_base tokens")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    encoding = None
    if args.tokens:
        try:
            import tiktoken
        except ImportError:
            parser.error("--tokens needs tiktoken (baseline: 0.12.0), omit for byte counts")
        encoding = tiktoken.get_encoding("o200k_base")
    with tempfile.TemporaryDirectory(prefix="fsh-context-") as directory:
        report = measure(args.exe.resolve(strict=True), Path(directory), encoding)
    if encoding:
        report.update(encoding=encoding.name, tiktoken=tiktoken.__version__)
    for row in report["rows"]:
        print(f"{row['bytes']:6} B  {row.get('tokens', '-'):>6} tok  exit={row['exit']}  "
              f"{'ok' if row['evidence'] else 'MISS':4}  {row['cmd']}")
    if args.json:
        args.json.parent.mkdir(parents=True, exist_ok=True)
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
