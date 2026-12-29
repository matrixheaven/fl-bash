"""Check a detached launcher and terminal disconnect with the outer test job still open."""
import argparse
from contextlib import ExitStack
import os
from pathlib import Path
import shlex
import sys
import tempfile

from classic_console import until
from conpty import Console, win
from job_control import handle_count, sentinel


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    args = parser.parse_args()
    exe = args.flash.resolve(strict=True)

    with tempfile.TemporaryDirectory(prefix="fsh-host-lifetime-") as directory:
        root = Path(directory)
        env = dict(os.environ, HOME=directory, USERPROFILE=directory, TMPDIR=directory,
                   TEMP=directory, TMP=directory, HISTFILE="", PS1="lifetime> ")
        launcher = root / "launcher.py"
        launcher.write_text(
            "import subprocess, sys\n"
            "sys.exit(subprocess.Popen([sys.argv[1], '--norc']).wait())\n",
            encoding="utf-8",
        )
        linger = root / "linger.py"
        linger.write_text(
            "import os, pathlib, subprocess, sys, time\n"
            "leaf = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "pathlib.Path('leaf.pid').write_text(str(leaf.pid))\n"
            "marker = pathlib.Path('child.pid')\n"
            "marker.with_suffix('.tmp').write_text(str(os.getpid()), encoding='ascii')\n"
            "marker.with_suffix('.tmp').replace(marker)\n"
            "time.sleep(60)\n",
            encoding="utf-8",
        )
        command = shlex.join([Path(sys.executable).as_posix(), linger.name])

        # Start an ordinary parent process inside the pseudoconsole. Losing it must not
        # masquerade as a disconnect while the pseudoconsole still owns the session.
        with sentinel() as peer, Console.open([sys.executable, str(launcher), str(exe)], root, env) as console, ExitStack() as handles:
            console.expect(rb"lifetime>")
            console.keys(f'x=42; echo "$$" > shell.pid; {command} &\r'.encode())
            console.expect(rb"lifetime>")
            until((root / "child.pid").exists, "background process never started")
            for name in ("shell", "child", "leaf"):
                pid = int((root / f"{name}.pid").read_text(encoding="ascii"))
                handle = win.OpenProcess(0x00100400, False, pid)  # SYNCHRONIZE | QUERY_INFORMATION
                handles.callback(win.CloseHandle, handle)
                if name == "shell":
                    shell = handle
                elif name == "child":
                    child = handle
                else:
                    leaf = handle

            win.TerminateProcess(console.process, 23)
            assert console.exit_code() == 23
            assert win.WaitForSingleObject(shell, 0) == win.WAIT_TIMEOUT
            console.keys(b"""printf '%s%s\\n' REJOINED- "$x"\r""")
            console.expect(rb"\r?\nREJOINED-42\r?\n", plain=True)
            console.expect(rb"lifetime>")
            console.keys(b'''PS1='nested> ' "$BASH" --norc\r''')
            console.expect(rb"\r?\nnested>", plain=True)
            console.keys(b"exit 7\r")
            console.expect(rb"lifetime>")
            console.keys(b'echo nested-status=$?\r')
            console.expect(rb"\r?\nnested-status=7\r?\n", plain=True)
            console.expect(rb"lifetime>")
            before = handle_count(shell)
            for n in range(2):
                console.keys(f"touch active{n}; sleep 30\r".encode())
                until((root / f"active{n}").exists, "foreground command did not start")
                console.interrupt()
                console.expect(rb"lifetime>")
                console.keys(b'echo interrupted=$?\r')
                console.expect(rb"\r?\ninterrupted=130\r?\n", plain=True)
                console.expect(rb"lifetime>")
                assert all(win.WaitForSingleObject(h, 0) == win.WAIT_TIMEOUT for h in (child, leaf))
                assert peer.poll() is None
            after = handle_count(shell)
            assert after <= before + 2, (before, after)
            console.keys(b"""holder() { printf '%s-%s\\n' HOLD READY; sleep 60; }; holder <(printf ready)\r""")
            console.expect(rb"\r?\nHOLD-READY\r?\n", plain=True)
            assert list(root.glob("flash-sh-*.ps")), "expected a retained process-substitution file"

            console.close_host()
            assert win.WaitForSingleObject(shell, 8000) == win.WAIT_OBJECT_0, "shell survived host close"
            assert win.WaitForSingleObject(child, 8000) == win.WAIT_OBJECT_0, "background process survived host close"
            assert win.WaitForSingleObject(leaf, 8000) == win.WAIT_OBJECT_0, "grandchild survived host close"
            assert not list(root.glob("flash-sh-*.ps")), "temporary file survived host close"
            assert peer.poll() is None
            print(f"handles {before} -> {after}, survivors=0, temporary files=0, sentinel={peer.pid}")
    print("Console disconnect and launcher exit passed")


if __name__ == "__main__":
    main()
