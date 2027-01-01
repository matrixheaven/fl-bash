"""S186–187. Exercise both sides of the PATH contract, optionally across upgrades."""

import argparse
import os
import shutil
import subprocess as sp
import tempfile
import time
from pathlib import Path


def check(shell, image):
    with tempfile.TemporaryDirectory(prefix="fsh 路径 ") as tmp:
        root = Path(tmp)
        exe = root / "fsh.exe"
        shutil.copyfile(shell, exe)
        folder = root / "bin"
        folder.mkdir()
        tool = folder / "fsh-tools.exe"
        shutil.copyfile(image, tool)
        for name in [
            "date",
            "sort",
            "tail",
            "awk",
            "sed",
            "env",
            "timeout",
            "find",
            "xargs",
        ]:
            (folder / (name + ".exe")).hardlink_to(tool)
        env = dict(
            os.environ, HOME=tmp, PATH=str(folder), BASH_ENV="", ENV="", LC_ALL="C"
        )

        def verify(command, expected):
            p = sp.run(
                [exe, "--noprofile", "--norc", "-c", command],
                check=False,
                env=env,
                cwd=root,
                capture_output=True,
                timeout=8,
            )
            assert (p.returncode, p.stdout, p.stderr) == (0, expected, b""), (
                command,
                p,
            )

        verify(
            r"""TZ=America/New_York; export TZ
for n in 1710053999 1710054000; do
    printf "%(%F %T %z)T\n" "$n"
    date -d "@$n" "+%F %T %z"
done""",
            b"2024-03-10 01:59:59 -0500\n" * 2 + b"2024-03-10 03:00:00 -0400\n" * 2,
        )
        verify(
            r"""LC_ALL=de_DE.UTF-8 printf "%.2f\n" 1,5
printf "1,5\n1,2\n" | LC_ALL=de_DE.UTF-8 sort -sn
printf "1,5\n1,2\n" | LC_ALL=C sort -sn
LC_ALL=C printf "%.2f\n" 1.5""",
            b"1,50\n1,2\n1,5\n1,5\n1,2\n1.50\n",
        )
        verify(
            r"""env TEST=ok bash -c 'echo "$TEST"'
timeout 3 bash -c "echo yes"
printf 'abc\n' | awk '{print $1}' | sed s/c/d/
printf 'arg\n' | xargs echo""",
            b"ok\nyes\nabd\narg\n",
        )
        log = root / "log"
        log.write_bytes(b"old\n")
        alias = root / "alias"
        alias.hardlink_to(log)
        verify("[[ log -ef alias ]] && echo same", b"same\n")
        out = root / "followed"

        def wait(expected):
            deadline = time.monotonic() + 5
            while out.read_bytes() != expected:
                assert time.monotonic() < deadline, (out.read_bytes(), expected)
                time.sleep(0.02)

        with (
            out.open("wb") as stream,
            sp.Popen(
                [folder / "tail.exe", "-F", "--sleep-interval=0.03", "log"],
                stdout=stream,
                cwd=root,
                env=env,
            ) as tail,
        ):
            try:
                wait(b"old\n")
                new = root / "next"
                new.write_bytes(b"new\n")
                stamp = log.stat().st_mtime_ns
                os.utime(new, ns=(stamp, stamp))
                log.rename(root / "log.1")
                new.rename(log)
                wait(b"old\nnew\n")
                verify("[[ ! log -ef alias ]] && echo changed", b"changed\n")
                with log.open("ab") as f:
                    f.write(b"more\n")
                wait(b"old\nnew\nmore\n")
            finally:
                tail.kill()
                tail.wait(timeout=5)
        print("PASS", shell, image)


parser = argparse.ArgumentParser()
parser.add_argument("shell", type=Path)
parser.add_argument("image", type=Path)
parser.add_argument("--baseline", type=Path)
args = parser.parse_args()
check(args.shell, args.image)
if args.baseline:
    check(args.shell, args.baseline / "fsh-tools.exe")
    check(args.baseline / "flash-sh.exe", args.image)
