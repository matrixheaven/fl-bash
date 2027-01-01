"""Real Tab -> confirmation -> native argv. Pass --baseline for 2f462ba."""
import json
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from conpty import Console, Host
from interactive_v16 import environment, prompt, send, suggestion_cursor

CASES = [
    ("git sta", ["status"], ["stash", "status"]),
    ("git rem", [], ["remote"]),
    ("git stash p", [], ["pop", "push"]),
    ("cargo cl", ["clean"], ["clean", "clippy"]),
    ("gh pr ch", ["checkout", "checks"], ["checkout", "checks"]),
    ("curl --he", [], ["--head", "--header", "--help"]),
]


def verify(exe, root, baseline, host):
    env = environment(root, "menu")
    env.update(PATH=str(root), PATHEXT=".EXE", FSH_COMPLETIONS="static")
    probe = root / "probe.exe"
    subprocess.run(["rustc", str(Path(__file__).with_name("argv_v15.rs")), "-o", str(probe)],
                   cwd=root, check=True)
    for cmd in ("git", "gh", "cargo", "curl"):
        (root / (cmd + ".exe")).write_bytes(probe.read_bytes())
    for line, old, new in CASES:
        expected = old if baseline else new
        q = json.loads(subprocess.check_output([exe, "--completions", "query", "--line",
                       line, "--cursor", str(len(line.encode())), "--json"], env=env))
        assert q["candidates"] == expected and q["arguments"] == line.split(), q
        assert q["source"] == (None if baseline and line.startswith("curl") else "builtin"), q
        out = root / "chosen"
        out.unlink(missing_ok=True)
        start = time.perf_counter()
        with Console.open([exe, "--noprofile", "--norc"], root, env, columns=140, host=host) as c:
            prompt(c)
            ready = time.perf_counter()
            c.keys(line.encode())
            c.expect(re.escape(line.encode()), plain=True)
            tab = time.perf_counter()
            c.keys(b"\t")
            if len(expected) > 1:
                c.expect(b"> " + expected[0].encode(), plain=True)
            elif expected:
                c.expect(expected[0][len(line.split()[-1]):].encode(), plain=True)
            else:
                time.sleep(.12)  # No visible event, don't report as Tab latency.
            shown = time.perf_counter()
            if len(expected) > 1:
                # Consume the remainder of this menu before timing acceptance.
                c.expect(re.escape(expected[-1].encode()), plain=True)
                shown = time.perf_counter()
                c.keys(b"\r")
                c.expect(expected[0][len(line.split()[-1]):].encode(), plain=True)
            accepted = time.perf_counter()
            assert not out.exists()
            send(c, " >chosen; echo DONE25")
            c.expect(rb"\r?\nDONE25 *\r?\n", plain=True)
            argv = [bytes.fromhex(v).decode() for v in out.read_text().splitlines()[1:]]
            assert argv == line.split()[1:-1] + [expected[0] if expected else line.split()[-1]], argv
            print(line, round(1000*(ready-start)), round(1000*(shown-tab)) if expected else "-",
                  round(1000*(accepted-shown)) if len(expected)>1 else "-", argv)
            send(c, "exit 0")
            assert c.exit_code() == 0


    if not baseline:
        suggestion_cursor(exe, root, host)
        for action, result in [
            (b"\x1b", []), (b"\r\x1f", []), (b"\r", ["update"])
        ]:
            # Cycle through two pages, wrap to the start, then Shift+Tab.
            out.unlink(missing_ok=True)
            with Console.open([exe, "--norc"], root, env, columns=90, rows=12, host=host) as c:
                prompt(c)
                c.keys(b"cargo " + b"\t" * 20)
                c.expect(b"1-5 / 19", plain=True)
                c.keys(b"\x1b[Z")
                c.expect(b"> update", plain=True)
                c.keys(action)
                assert not out.exists()
                send(c, " >chosen; echo DONE25")
                c.expect(rb"\r?\nDONE25 *\r?\n", plain=True)
                argv = [bytes.fromhex(v).decode() for v in out.read_text().splitlines()[1:]]
                assert argv == result, (argv, result, c.raw_output()[-500:])
                send(c, "exit 0")
                assert c.exit_code() == 0


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--conpty-dll", type=Path)
    args = parser.parse_args()
    host = Host(args.conpty_dll.resolve(strict=True) if args.conpty_dll else None)
    with tempfile.TemporaryDirectory() as tmp:
        verify(str(args.exe.resolve(strict=True)), Path(tmp), args.baseline, host)
