"""Use real external programs in isolated Windows ConPTY sessions."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import subprocess
import tempfile

from conpty import Console


def locate(name, directory=None):
    path = shutil.which(name) if not directory else directory / name
    return Path(path).resolve() if path and Path(path).is_file() else None


def executable(path, *args):
    return shlex.join([path.as_posix(), *args])


def related(git, tool):
    return (locate(tool) or (locate(tool, git.parent.parent / "usr" / "bin") if git else None))


def send(session, line):
    session.keys(line.encode("utf-8") + b"\r")


def python_repl(session, path, _root, _env):
    send(session, executable(path, "-s", "-q"))
    session.expect(rb">>>", seconds=12, plain=True)
    send(session, "if True:")
    session.expect(rb"\.\.\.", plain=True)
    send(session, "    print('external-' + 'python')")
    session.expect(rb"\.\.\.", plain=True)
    send(session, "")
    session.expect(rb"external-python\r*\n", plain=True)
    session.expect(rb">>>", plain=True)
    send(session, "raise SystemExit(23)")
    session.expect(rb"release-ready>", plain=True)
    send(session, r"""printf 'PYTHON-EXIT=%s\n' "$?" """)
    session.expect(rb"PYTHON-EXIT=23\r*\n", plain=True)
    return 0


def python_interrupt(session, path, _root, _env):
    send(session, executable(path, "-s", "-q"))
    session.expect(rb">>>", seconds=12, plain=True)
    send(session, "import os,time; saved=37; print('BEFORE',os.getpid(),flush=True); time.sleep(30)")
    pid = session.expect(rb"BEFORE (\d+)\r*\n", plain=True).group(1)
    session.interrupt()
    session.expect(rb"KeyboardInterrupt", plain=True)
    session.expect(rb">>>", plain=True)
    send(session, "print('AFTER',os.getpid(),saved)")
    session.expect(rb"AFTER " + pid + rb" 37\r*\n", plain=True)
    session.expect(rb">>>", plain=True)
    send(session, "raise SystemExit(19)")
    return 19


def python_once(session, path, _root, _env):
    send(session, executable(path, "-c", "import time; print('ONCE-'+'READY',flush=True); time.sleep(30)"))
    session.expect(rb"ONCE-READY\r*\n", seconds=12, plain=True)
    session.interrupt()
    return 130


def node_repl(session, path, _root, _env):
    send(session, executable(path, "-i"))
    session.expect(rb"Welcome to Node\.js", seconds=12, plain=True)
    send(session, ".editor")
    session.expect(rb"Entering editor mode", plain=True)
    send(session, "const x = 'external-'")
    send(session, "console.log(x + 'node')")
    session.keys(b"\x04")
    session.expect(rb"external-node\r*\n", plain=True)
    session.interrupt()
    session.expect(rb"press Ctrl\+C again|\.exit", plain=True)
    send(session, "process.exit(24)")
    return 24


def powershell(session, path, root, _env):
    (root / "child.ps1").write_text(
        'param([string]$Value)\nfunction global:prompt { "rc-pwsh> " }\n'
        '[Console]::WriteLine("Argument=<$Value>")\n', encoding="utf-8")
    send(session, executable(path, "-NoLogo", "-NoProfile", "-NoExit", "-File", "./child.ps1", "hello world"))
    session.expect(rb"Argument=<hello world>\r*\n", seconds=15, plain=True)
    session.expect(rb"rc-pwsh>", plain=True)
    send(session, "exit 25")
    return 25


def cmd(session, path, root, _env):
    (root / "child.cmd").write_bytes(b"@echo Argument=[%~1]\r\n@prompt rc-cmd$G$S\r\n")
    send(session, executable(path, "/d"))
    session.expect(rb"Microsoft Windows", plain=True)
    session.expect(rb"[^\n]+>", plain=True)
    send(session, 'child.cmd "hello world"')
    # ConPTY may position the next row with a cursor move instead of CRLF.
    session.expect(rb"Argument=\[hello world\]", plain=True)
    session.expect(rb"rc-cmd>", plain=True)
    send(session, "exit 26")
    return 26


def git_pager(session, path, root, env):
    def git(*args):
        return subprocess.run([str(path), *args], env=env, cwd=root, check=True,
                              capture_output=True, timeout=15)

    git("init", "-q")
    history = bytearray(b"feature done\n")
    for i in range(1, 61):
        subject = b"find-me-in-pager\n" if i == 12 else f"subject {i:02d}\n".encode()
        history.extend(f"commit refs/heads/test\nmark :{i}\n".encode())
        history.extend(b"committer Test <release@example.invalid> 1735689600 +0000\n")
        history.extend(f"data {len(subject)}\n".encode() + subject)
        if i > 1:
            history.extend(f"from :{i-1}\n".encode())
    git_process = [str(path), "fast-import", "--quiet"]
    subprocess.run(git_process, input=history + b"done\n", env=env, cwd=root, check=True,
                   capture_output=True, timeout=15)
    git("symbolic-ref", "HEAD", "refs/heads/test")
    send(session, executable(path, "--paginate", "log", "--oneline"))
    session.expect(rb"subject 60", plain=True)
    send(session, "/find-me-in-pager")
    # The search input itself can echo the term. Require Git's commit prefix too.
    session.expect(rb"[a-f0-9]{7,} +find-me-in-pager", plain=True)
    session.keys(b"q")
    return 0


def vim(session, path, root, _env):
    send(session, executable(path, "-N", "-u", "NONE", "-i", "NONE", "-n", "fixture.txt"))
    session.expect(rb"\[New(?: File)?\]", plain=True)
    session.keys("i中文 é".encode())
    session.resize(61, 17)
    session.keys(b"\x1b:wq\r")
    # File and prompt are both checked after vim exits.
    return 0


def run_case(name, callback, path, exe, root, base):
    folder = root / name
    folder.mkdir()
    env = dict(base, HOME=str(folder), USERPROFILE=str(folder), TEMP=str(folder), TMP=str(folder))
    with Console.open([str(exe), "--norc"], folder, env, columns=90, rows=22) as session:
        try:
            session.expect(rb"release-ready>", plain=True)
            status = callback(session, path, folder, env)
            session.expect(rb"release-ready>", seconds=15, plain=True)
            send(session, r"""printf 'CHILD-STATUS=%s\n' "$?"; touch interrupt.ready; sleep 30""")
            session.expect(rb"CHILD-STATUS=" + str(status).encode() + rb"\r*\n", plain=True)
            from classic_console import until
            until((folder / "interrupt.ready").exists, "interrupt target did not start")
            session.interrupt()
            session.expect(rb"release-ready>", plain=True)
            send(session, r"""printf 'INT-STATUS=%s\n' "$?"; exit 0""")
            session.expect(rb"INT-STATUS=130\r*\n", plain=True)
            assert session.exit_code(seconds=8) == 0
            if name == "vim":
                data = (folder / "fixture.txt").read_bytes()
                assert data == "中文 é\n".encode(), data
        except Exception as exc:
            return dict(status="failed", error=repr(exc), transcript=session.transcript()[-4000:])
    return dict(status="passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--json", type=Path, required=True)
    parser.add_argument("--python-only", action="store_true")
    args = parser.parse_args()
    exe = args.flash.resolve(strict=True)
    system = Path(os.environ["SystemRoot"]) / "System32"
    git = locate("git.exe")
    less = related(git, "less.exe")
    vim_path = related(git, "vim.exe")
    tools = {
        "python": (locate("python.exe"), python_repl, ["--version"]),
        "python_interrupt": (locate("python.exe"), python_interrupt, ["--version"]),
        "python_once": (locate("python.exe"), python_once, ["--version"]),
        "node": (locate("node.exe"), node_repl, ["--version"]),
        "git_pager": (git if less else None, git_pager, ["--version"]),
        "vim": (vim_path, vim, ["--version"]),
        "pwsh": (locate("pwsh.exe"), powershell, ["--version"]),
        "cmd": (locate("cmd.exe", system), cmd, ["/d", "/c", "ver"]),
    }
    base = {key: os.environ[key] for key in ("SystemRoot", "WINDIR", "COMSPEC", "PATHEXT")
            if key in os.environ}
    base.update(PATH=os.pathsep.join(map(str, [system, *([less.parent] if less else [])])),
                HISTFILE="", PS1="release-ready> ", TERM="xterm-256color",
                GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_PAGER="less -+F -+X -R",
                PYTHON_BASIC_REPL="1", TERM_PROGRAM="")
    report = dict(sha256=hashlib.sha256(exe.read_bytes()).hexdigest(), host=platform.platform(),
                  terminal="ConPTY with native process console input", cases={})
    with tempfile.TemporaryDirectory(prefix="fsh-programs-") as directory:
        for name, (path, callback, flags) in tools.items():
            if args.python_only and not name.startswith("python"):
                continue
            if not path:
                report["cases"][name] = dict(status="untested", reason="required executable unavailable")
                continue
            version = subprocess.check_output([str(path), *flags], cwd=directory, env=base,
                                              timeout=15, stderr=subprocess.STDOUT).decode("utf-8", "replace").strip()
            result = run_case(name, callback, path, exe, Path(directory), base)
            result.update(version=version.splitlines()[0], executable=str(path))
            if name == "python_interrupt":
                result["requirement"] = "KeyboardInterrupt, same Python PID and saved variable"
            if name == "python_once":
                result["requirement"] = "fsh prompt with status 130"
            if name == "git_pager":
                output = subprocess.check_output([str(less), "--version"], env=base, timeout=10)
                result["pager_version"] = output.decode("utf-8", "replace").splitlines()[0]
            report["cases"][name] = result
            print(name, result["status"], flush=True)
    args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return int(any(case["status"] == "failed" for case in report["cases"].values()))


if __name__ == "__main__":
    raise SystemExit(main())
