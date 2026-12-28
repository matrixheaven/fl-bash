"""Verify ConPTY input, output, resizing, interrupt and the current -i behavior."""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import sys
import tempfile

from conpty import Console


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--expect-interactive", action="store_true")
    parser.add_argument("--failure-log", type=Path, default=Path("target/conpty-failure.txt"))
    args = parser.parse_args()
    candidate = str(args.flash.resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="fsh-conpty-") as directory:
        work = Path(directory) / "work"
        home = Path(directory) / "home"
        work.mkdir()
        home.mkdir()
        env = {key: os.environ[key] for key in ("SystemRoot", "COMSPEC", "WINDIR", "PATHEXT")
               if key in os.environ}
        root = Path(env["SystemRoot"])
        env.update(HOME=str(home), USERPROFILE=str(home), TEMP=str(home), TMP=str(home),
                   TMPDIR=str(home), PATH=str(root / "System32") + os.pathsep + str(root))
        (work / "echo.py").write_text(
            "import os\n"
            "print('ECHO-READY', flush=True)\n"
            "print(f'WIDTH={os.get_terminal_size().columns}', flush=True)\n"
            "print('VALUE=' + input(), flush=True)\n"
            "print(f'RESIZED={os.get_terminal_size().columns}', flush=True)\n"
            "print('INTERRUPT-READY', flush=True)\n"
            "try:\n"
            "    input()\n"
            "except KeyboardInterrupt:\n"
            "    print('INTERRUPTED', flush=True)\n",
            encoding="utf-8",
        )

        @contextmanager
        def session(name, argv):
            with Console.open(argv, work, env) as console:
                try:
                    yield console
                except BaseException:
                    trace = console.transcript()
                    for path in (directory, candidate, sys.executable, str(Path.cwd())):
                        trace = trace.replace(path, "<path>").replace(Path(path).as_posix(), "<path>")
                    args.failure_log.parent.mkdir(parents=True, exist_ok=True)
                    args.failure_log.write_text(name + "\n" + trace, encoding="utf-8")
                    raise

        with session("echo fixture", [sys.executable, "-I", "-S", "echo.py"]) as console:
            console.expect(rb"ECHO-READY")
            console.expect(rb"WIDTH=100")
            console.resize(72, 20)
            console.keys(b"conpty-input\r")
            console.expect(rb"VALUE=conpty-input")
            console.expect(rb"RESIZED=72")
            console.expect(rb"INTERRUPT-READY")
            console.interrupt()
            console.expect(rb"INTERRUPTED")
            assert console.exit_code() == 0

        for options in ([], ["-i"]):
            with session(f"flash-sh {options}", [candidate, "--norc", "--noprofile", *options]) as console:
                console.keys(b"printf 'FSH-MODE=%s\\n' \"$-\"\r")
                flags = console.expect(rb"FSH-MODE=([A-Za-z]+)\r?\n").group(1)
                assert (b"i" in flags) == args.expect_interactive, flags
                if not args.expect_interactive:
                    # The producer enters a foreground builtin after creating a
                    # temp file. Ctrl+C must also delete it without parsing the next line.
                    (home / "flash-sh-sentinel.ps").write_bytes(b"keep")
                    console.keys(b"head -n1 <(echo first; printf '%s%s\\n' FSH- WAIT >&2; sleep 30)\r")
                    console.expect(rb"FSH-WAIT")
                    console.interrupt()
                    assert console.exit_code() == 130
                    assert {p.name for p in home.glob("flash-sh-*.ps")} == {"flash-sh-sentinel.ps"}
                    assert (home / "flash-sh-sentinel.ps").read_bytes() == b"keep"
                else:
                    console.keys(b"exit\r")
                    assert console.exit_code() == 0

    print("ConPTY input, resize, Ctrl+C and shell-mode checks passed")


if __name__ == "__main__":
    main()
