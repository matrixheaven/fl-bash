"""Compare ConPTY screen-buffer updates with delivery to its output pipe."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from time import perf_counter as now

from interactive_windows import Console, Host, metrics

# interactive_windows first adds tests/windows to the Python path.
from conpty import Coord


KEYS = b"ABCDEFGHIJKLMNOP"


def observe(exe):
    k = c.WinDLL("kernel32", use_last_error=True)
    k.GetStdHandle.argtypes = [w.DWORD]
    k.GetStdHandle.restype = w.HANDLE
    k.ReadConsoleOutputCharacterW.argtypes = [w.HANDLE, w.LPWSTR, w.DWORD, Coord, c.POINTER(w.DWORD)]
    out = k.GetStdHandle(-11)
    buf, n = c.create_unicode_buffer(8), w.DWORD()

    def seen(column, text):
        deadline = now() + 5
        while now() < deadline:
            if not k.ReadConsoleOutputCharacterW(out, buf, len(text), Coord(column, 0), c.byref(n)):
                raise c.WinError(c.get_last_error())
            if buf[:n.value] == text:
                return now()
        raise TimeoutError(text)

    start = now()
    with subprocess.Popen([exe]) as child:
        try:
            stamps = [start, seen(0, "ready>")]
            for i, key in enumerate(KEYS):
                stamps.append(seen(7 + i, chr(key)))
            Path("times").write_text(json.dumps(stamps))
            return child.wait(timeout=5)
        finally:
            if child.poll() is None:
                child.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--conpty-dll", type=Path, help="trusted standalone Microsoft conpty.dll")
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--json", type=Path, required=True)
    args = parser.parse_args()
    if args.runs < 1:
        parser.error("--runs must be positive")
    argv = [sys.executable, str(Path(__file__).resolve()), "--observe", str(args.exe.resolve(strict=True))]
    host = Host(args.conpty_dll.resolve(strict=True) if args.conpty_dll else None)
    samples = {k: [] for k in ("prompt_buffer", "prompt_pipe", "key_buffer", "key_pipe")}
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, PS1="ready> ", HOME=tmp, USERPROFILE=tmp, HISTFILE="", FSH_MODERN="")
        for run in range(args.runs + 3):
            with Console.open(argv, Path(tmp), env, host=host) as s:
                s.expect(b"ready>", plain=True)
                received = [now()]
                sent = []
                for key in KEYS:
                    sent.append(now())
                    s.keys(bytes([key]))
                    s.expect(bytes([key]), plain=True)
                    received.append(now())
                s.interrupt()
                s.expect(b"ready>", plain=True)
                s.keys(b"exit 0\r")
                assert s.exit_code() == 0
            start, *seen = json.loads((Path(tmp) / "times").read_text())
            if run >= 3:
                for kind, times in (("buffer", seen), ("pipe", received)):
                    samples["prompt_" + kind].append((times[0] - start) * 1000)
                    samples["key_" + kind].extend((t - t0) * 1000 for t, t0 in zip(times[1:], sent, strict=True))
    result = {key + "_ms": metrics(values) for key, values in samples.items()}
    result["sha256"] = hashlib.sha256(args.exe.read_bytes()).hexdigest()
    if args.conpty_dll:
        result["conpty_dll_sha256"] = hashlib.sha256(args.conpty_dll.read_bytes()).hexdigest()
    args.json.write_text(json.dumps(result, indent=2) + "\n")
    for k, v in result.items():
        if isinstance(v, dict):
            print(k, v["median"], v["p95"])


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--observe":
        sys.exit(observe(sys.argv[2]))
    main()
