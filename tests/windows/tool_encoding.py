"""Compare actual Windows console output to UTF-8 pipes for installed PATH tools."""

import argparse
import csv
import ctypes
import gzip
import json
import os
import re
import subprocess
import sys
import tempfile
from ctypes import wintypes
from pathlib import Path

from conpty import Console


def worker(cp, interactive=None):
    # This process lives inside its own ConPTY. Never change the invoking terminal.
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    clients = (wintypes.DWORD * 2)()
    assert kernel.GetConsoleProcessList(clients, 2) == 1 and clients[0] == os.getpid()
    original = kernel.GetConsoleOutputCP()
    stdin_cp = kernel.GetConsoleCP()
    assert original and stdin_cp
    try:
        assert kernel.SetConsoleOutputCP(cp), ctypes.WinError(ctypes.get_last_error())
        if interactive:
            subprocess.run(
                [interactive, "--noprofile", "--norc", "-i"], check=True, timeout=30
            )
            assert (kernel.GetConsoleCP(), kernel.GetConsoleOutputCP()) == (
                stdin_cp,
                cp,
            )
            return
        for i, argv in enumerate(json.loads(Path("cases.json").read_bytes())):
            rc = subprocess.run(argv, check=False, timeout=8).returncode
            assert (kernel.GetConsoleCP(), kernel.GetConsoleOutputCP()) == (
                stdin_cp,
                cp,
            ), argv
            # Wait for the reader before rendering another command. ConPTY can
            # otherwise drop intermediate frames when its viewport scrolls.
            print(f"\n__FSH_END_{i}_{rc}__", flush=True)
            assert sys.stdin.readline() == "\n"
    finally:
        assert kernel.SetConsoleOutputCP(original), ctypes.WinError(
            ctypes.get_last_error()
        )
        assert kernel.GetConsoleOutputCP() == original


def cases(exe, tools, root, env, language, all_tools):
    shell = [str(exe), "--noprofile", "--norc", "-c"]
    checks = []

    def help_page(name, option):
        argv = [str(tools / (name + ".exe")), option]
        p = subprocess.run(
            argv, cwd=root, env=env, capture_output=True, check=True, timeout=8
        )
        page = p.stdout.decode("utf-8")
        assert not p.stderr and page.split()[:2] == ["Usage:", name], (name, p)
        for label in (
            ("示例", "退出码") if language == "zh" else ("Examples", "Exit status")
        ):
            assert label in page, (name, label, page)
        return argv, page

    if language == "zh":
        for name in ("jq", "diff"):
            argv, page = help_page(name, "-h")
            assert "[选项]" in page
            checks.append((shell + [name + " -h"], 0, page))
            checks.append((argv, 0, page))
        checks.extend(
            [
                (shell + ["jq -nr --arg s 中文测试 '$s'"], 0, "中文测试"),
                (shell + ["printf '标准输出\\n'"], 0, "标准输出"),
                (shell + ["printf '错误文本\\n' >&2"], 0, "错误文本"),
                (shell + ["cat 缺少文件"], 1, "缺少文件"),
                (shell + ["cat large"], 0, "跨界中文"),
                (shell + ["gunzip -c long.gz"], 0, "跨界中文"),
                (shell + ["envsubst < 中文样本"], 0, "b 旧版\na 路径"),
                (shell + ["printf '你好\\n' | jq -Rr ."], 0, "你好"),
                (shell + ["printf '中文\\n' | uniq"], 0, "中文"),
                (shell + ["printf '你好\\n' | head -1"], 0, "你好"),
                (shell + ["printf '你好\\n' | tail -1"], 0, "你好"),
                (shell + ["printf '你好\\n' | cut -c1-2"], 0, "你好"),
                (shell + ["cat binary | cat > copied"], 0, ""),
                (shell + ["sed 's/旧/新/' 中文样本"], 0, "b 新版\na 路径"),
                (shell + ["awk '{print $2}' 中文样本"], 0, "旧版\n路径"),
                (shell + ["grep 旧 中文样本"], 0, "b 旧版"),
                (shell + ["tee duplicate < 中文样本"], 0, "b 旧版\na 路径"),
                (shell + ["sort 中文样本"], 0, "a 路径\nb 旧版"),
                (shell + ["find 中文样本 -type f"], 0, "中文样本"),
            ]
        )
    if all_tools:
        index = (
            Path(__file__).resolve().parents[2] / "docs/compat/applet-v2.6-options.csv"
        )
        with index.open(encoding="utf-8", newline="") as stream:
            names = {row["entry"] for row in csv.DictReader(stream)}
        installed = {p.stem for p in tools.glob("*.exe") if not p.stem.startswith("fsh-")}
        assert len(names) == 71 and names <= installed, names - installed
        listing = tools.parent / "commands.txt"
        if listing.exists():
            names = set(listing.read_text("ascii").split())
        assert names == installed, names ^ installed
        for name in sorted(names):
            if name in {"rg","fd","bat","rsync"}:
                page = subprocess.check_output([tools / (name+".exe"), "--version"], env=env).decode()
                assert page.startswith(("ripgrep " if name=="rg" else name+" "))
                checks.append((shell + [name+" --version"], 0, page))
                continue
            if name == "less":
                # Upstream --help opens an interactive pager on a terminal.
                page = subprocess.check_output([tools / "less.exe", "--version"], env=env).decode()
                assert page.startswith("less 710 ")
                checks.append((shell + ["less --version"], 0, page))
                continue
            _, page = help_page(name, "--help")
            checks.append((shell + [name + " --help"], 0, page))
    return checks


def exercise(exe, tools, all_tools):
    failures = []
    for language in ["zh", "en"] if all_tools else ["zh"]:
        with tempfile.TemporaryDirectory(prefix="fsh 输出 ") as tmp:
            root = Path(tmp)
            locale = "zh_CN.UTF-8" if language == "zh" else "en_US.UTF-8"
            env = {
                key: os.environ[key]
                for key in ("SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT")
                if key in os.environ
            }
            env.update(
                PATH=str(tools),
                LANG=locale,
                LC_ALL=locale,
                HOME=tmp,
                TEMP=tmp,
                TMP=tmp,
                USERPROFILE=tmp,
                NO_COLOR="1",
            )
            # The first cat_plain read ends after byte one of a UTF-8 scalar.
            (root / "long.gz").write_bytes(
                gzip.compress(b"x" * 8191 + b"\xe8")
                + gzip.compress(b"\xb7\xa8" + "界中文\n".encode())
            )
            (root / "large").write_bytes(b"x" * 4095 + "跨界中文\n".encode())
            (root / "中文样本").write_bytes("b 旧版\na 路径\n".encode())
            raw = bytes(range(256)) * 1024 + b"\x00\xfe\xff\r\n"
            (root / "binary").write_bytes(raw)
            checks = cases(exe, tools, root, env, language, all_tools)
            (root / "cases.json").write_text(
                json.dumps([cmd for cmd, _, _ in checks]), encoding="utf-8"
            )
            for cp in (936, 65001):
                (root / "copied").unlink(missing_ok=True)
                (root / "duplicate").unlink(missing_ok=True)
                start = len(failures)
                cmd = [
                    sys.executable,
                    "-B",
                    "-X",
                    "utf8",
                    str(Path(__file__).resolve()),
                    "--worker",
                    str(cp),
                ]
                with Console.open(cmd, root, env, columns=240, rows=50) as tty:
                    for i, (argv, status, expected) in enumerate(checks):
                        try:
                            frame = tty.expect(
                                rb"(?s)^(.*?)__FSH_END_"
                                + str(i).encode()
                                + rb"_(\d+)__",
                                seconds=10,
                                plain=True,
                            )
                        except AssertionError as exc:
                            raise AssertionError(
                                (cp, argv, tty.transcript()[-500:])
                            ) from exc
                        # ConPTY can express spacing with cursor movement. Compare
                        # every non-whitespace character of every help page.
                        text = frame[1].decode("utf-8")
                        actual = re.sub(r"\s+", "", text)
                        want = re.sub(r"\s+", "", expected)
                        ok = (
                            want in actual
                            if argv[-1]
                            in ("cat large", "gunzip -c long.gz", "cat 缺少文件")
                            else actual == want
                        )
                        if not ok or int(frame[2]) != status:
                            label = argv[-1] if "-c" in argv else Path(argv[0]).name
                            failures.append(
                                (cp, language, label, frame[2], want[:75], actual[:75])
                            )
                        tty.discard_consumed()
                        tty.keys(b"\r")
                    assert tty.exit_code() == 0, tty.transcript()
                if language == "zh":
                    assert (root / "copied").read_bytes() == raw, cp
                    with Console.open(
                        [*cmd, str(exe)],
                        root,
                        dict(env, PS1="encoding> "),
                        columns=160,
                        rows=50,
                    ) as tty:
                        tty.expect(b"encoding>", plain=True)
                        for query, phrase in [
                            ("jq -h", "过滤器"),
                            ("diff -h", "逐行比较"),
                            ("cat 中文样本", "旧版"),
                        ]:
                            tty.keys(query.encode("utf-8") + b"\r")
                            tty.expect(re.escape(phrase.encode()), plain=True)
                            tty.expect(b"encoding>", plain=True)
                        tty.keys(b"exit 0\r")
                        assert tty.exit_code() == 0
                    assert (root / "duplicate").read_bytes() == (
                        root / "中文样本"
                    ).read_bytes(), cp
                print(
                    f"CP{cp} {language}: {len(checks)} cases, {len(failures) - start} mismatches"
                )
    assert not failures, failures[:8]


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Assertions required")
    if sys.argv[1:2] == ["--worker"]:
        worker(int(sys.argv[2]), *sys.argv[3:])
    else:
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("shell", type=Path)
        parser.add_argument("--bin", type=Path, default=os.environ.get("FSH_TEST_BIN"))
        parser.add_argument(
            "--all-tools",
            action="store_true",
            help="check all installed help pages in both languages",
        )
        args = parser.parse_args()
        shell = args.shell.resolve(strict=True)
        exercise(
            shell,
            (args.bin or shell.parent / "bin").resolve(strict=True),
            args.all_tools,
        )
