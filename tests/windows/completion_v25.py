"""Real Tab -> confirmation -> native argv. Pass --baseline for 2f462ba."""
import json
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from conpty import Console
from interactive_v16 import environment, prompt, send

CASES = [
    ("git sta", ["status"], ["stash", "status"]),
    ("git rem", [], ["remote"]),
    ("git stash p", [], ["pop", "push"]),
    ("cargo cl", ["clean"], ["clean", "clippy"]),
    ("gh pr ch", ["checkout", "checks"], ["checkout", "checks"]),
    ("curl --he", [], ["--head", "--header", "--help"]),
]


def verify(exe, root, baseline):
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
        with Console.open([exe, "--noprofile", "--norc"], root, env, columns=140) as c:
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


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(str(Path(sys.argv[1]).resolve()), Path(tmp), "--baseline" in sys.argv)
