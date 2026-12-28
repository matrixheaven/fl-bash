"""Check strict conformance and the scope of known compatibility gaps."""

import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

from run import KNOWN_CASES, classify, run


def verify_known_differences():
    for (platform, name), (_, bash, flash) in KNOWN_CASES.items():
        status, output, error = flash
        assert classify(name, bash, flash, False, platform)[0] == "known-difference", name
        assert classify(name, bash, bash, True, platform)[0] == "match", name
        for changed in ((status + 1, output, error), (status, output + "new\n", error), (status, output, error + "error\n")):
            assert classify(name, bash, changed, False, platform)[0] == "behavior-difference", name
        assert classify(name, bash, flash, False, "linux")[0] == "behavior-difference", name
        assert classify(name, (bash[0], bash[1], "changed reference\n"), flash, False, platform)[0] == "behavior-difference", name


def main():
    verify_known_differences()
    flash, reference = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
    runner = Path(__file__).with_name("run.py")
    with tempfile.TemporaryDirectory(prefix="fsh-runner-") as directory:
        cases = Path(directory) / "cases.txt"
        cases.write_text('### injected-exit-status\n'
                         'case "$BASH_VERSION" in *-flash*) exit 17;; *) exit 0;; esac\n',
                         encoding="utf-8", newline="\n")
        report = Path(directory) / "result.json"
        result = subprocess.run(
            [sys.executable, str(runner), str(flash), "--ref", str(reference),
             "--cases", str(cases), "--strict", "--json", str(report)],
            capture_output=True, text=True, timeout=30,
        )
        if result.returncode != 1 or not report.is_file():
            raise SystemExit(result.stdout + result.stderr)
        rows = json.loads(report.read_text(encoding="utf-8"))["results"]
        if len(rows) != 1 or (rows[0]["category"], rows[0]["bash"][0], rows[0]["flash"][0]) != (
            "behavior-difference", 0, 17,
        ):
            raise SystemExit(f"unexpected strict result: {rows!r}")
        cases.write_text("### double-timeout\nwhile :; do :; done\n", encoding="utf-8")
        report.unlink()
        result = subprocess.run(
            [sys.executable, str(runner), str(flash), "--ref", str(reference),
             "--cases", str(cases), "--timeout", "0.5", "--strict", "--json", str(report)],
            capture_output=True, text=True, timeout=30,
        )
        if result.returncode != 1 or not report.is_file():
            raise SystemExit(result.stdout + result.stderr)
        rows = json.loads(report.read_text(encoding="utf-8"))["results"]
        if len(rows) != 1 or (rows[0]["category"], rows[0]["bash"][0], rows[0]["flash"][0]) != (
            "timeout", "TIMEOUT", "TIMEOUT",
        ):
            raise SystemExit(f"unexpected timeout result: {result.stdout} {result.stderr} {rows!r}")

        if os.name == "nt":
            verify_windows_descendants(reference, Path(directory))
    print("Strict conformance detects changed exit status, changed known results and simultaneous timeouts.")


def verify_windows_descendants(reference, directory):
    import _winapi as win

    helper = directory / "case-child.py"
    helper.write_text('from pathlib import Path\nimport os, time\n'
                      'Path("child.pid").write_text(str(os.getpid()), encoding="ascii")\n'
                      'time.sleep(60)\n', encoding="utf-8")
    cmd = shlex.join([Path(sys.executable).as_posix(), helper.as_posix()])
    for name, tail, timeout, expected in (
        ("timeout", "wait", 3, "TIMEOUT"),
        ("normal-exit", "until [ -s child.pid ]; do sleep 0.05; done\nexit 12", 8, 12),
    ):
        root = directory / name
        root.mkdir()
        _, result = run(reference, f"{cmd} &\n{tail}", root, "file", timeout)
        assert result[0] == expected, (name, result)
        pid = int((root / "work" / "child.pid").read_text(encoding="ascii"))
        try:
            handle = win.OpenProcess(win.SYNCHRONIZE, False, pid)
        except OSError as exc:
            if exc.winerror != 87:  # ERROR_INVALID_PARAMETER for a PID that has exited
                raise
        else:
            try:
                assert win.WaitForSingleObject(handle, 1000) == win.WAIT_OBJECT_0, (name, pid)
            finally:
                win.CloseHandle(handle)
    print("Windows Git Bash descendants exit after both timeout and normal parent exit.")


if __name__ == "__main__":
    main()
