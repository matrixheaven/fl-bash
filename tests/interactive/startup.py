"""Exercise the invocation matrix without a terminal or user startup files."""
import argparse
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time


def native_hangup(exe, work):
    """Observe real HUP delivery on Linux, including a stopped process group."""
    worker = work / "worker.py"
    worker.write_text("""import os, signal, sys, time
from pathlib import Path
def hup(*_):
    Path("hup").write_text("received")
    sys.exit(0)
signal.signal(signal.SIGHUP, hup)
Path("pid").write_text(str(os.getpid()))
if sys.argv[1] == "stop":
    os.kill(os.getpid(), signal.SIGSTOP)
time.sleep(5)
""")
    for state in ("run", "stop"):
        for name in ("pid", "go", "hup"):
            (work / name).unlink(missing_ok=True)
        code = f"""shopt -s huponexit
python3 worker.py {state} </dev/null >/dev/null 2>&1 &
while [[ ! -f go ]]; do sleep .01; done
exit 17"""
        proc = subprocess.Popen([exe, "--noprofile", "--norc", "-lic", code], cwd=work,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        pid = None
        try:
            end = time.monotonic() + 5
            while time.monotonic() < end:
                marker = work / "pid"
                if marker.exists() and marker.stat().st_size:
                    pid = int(marker.read_text())
                    if state == "run" or "\nState:\tT" in Path(f"/proc/{pid}/status").read_text():
                        break
                time.sleep(.01)
            else:
                raise AssertionError(f"job did not reach {state}")
            (work / "go").touch()
            out, err = proc.communicate(timeout=5)
            assert proc.returncode == 17 and (work / "hup").read_text() == "received", (out, err)
        finally:
            if pid and Path(f"/proc/{pid}/cwd").resolve() == work and Path(f"/proc/{pid}/cmdline").exists():
                if b"worker.py\0" in Path(f"/proc/{pid}/cmdline").read_bytes():
                    os.kill(pid, signal.SIGCONT)
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    args = parser.parse_args()
    exe = args.flash.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="fsh-startup-") as directory:
        work = Path(directory)
        home = work / "带空格的 home"
        home.mkdir()
        configs = {
            ".fshrc": "origin=fshrc\nprintf 'loaded=%s\\n' \"$origin\"\nalias greeting='echo hello'\n",
            ".bashrc": "echo loaded=bashrc\n",
            ".bash_profile": "echo loaded=profile\n",
            ".bash_login": "echo loaded=login\n",
            ".profile": "echo loaded=dot-profile\n",
            ".bash_logout": "echo loaded=logout\n",
            "explicit rc": "echo loaded=custom\n",
            "batch-env": "echo loaded=batch\n",
        }
        for name, contents in configs.items():
            (home / name).write_text(contents, encoding="utf-8", newline="\n")
        env = dict(os.environ, HOME=str(home), USERPROFILE=str(home), BASH_ENV=str(home / "batch-env"))
        for key in ("ENV", "SHELLOPTS", "BASHOPTS", "FLASH_SH_SELF_SH", "FLASH_SH_NO_INPROC"):
            env.pop(key, None)

        def run(options, data=None):
            return subprocess.run(
                [str(exe), *options], cwd=work, env=env, input=data or "",
                text=True, encoding="utf-8", capture_output=True, timeout=8,
            )

        def exact(options, expected, code=0, data=None):
            result = run(options, data)
            assert (result.returncode, result.stdout, result.stderr) == (code, expected, ""), result

        exact(["-c", "case $- in *i*) exit 88;; esac; echo command"], "loaded=batch\ncommand\n")
        exact(["-lc", "shopt -q login_shell; echo login=$?"], "loaded=batch\nlogin=0\n")
        exact(["--noprofile", "-lic", "shopt -q login_shell; echo login=$?"], "login=0\n")
        exact(["-lic", "shopt -q login_shell; echo login=$?"], "loaded=profile\nlogin=0\nloaded=logout\n")
        (home / ".bash_profile").unlink()
        exact(["--login", "-ic", "echo once"], "loaded=login\nonce\nloaded=logout\n")
        (home / ".bash_profile").mkdir()
        result = run(["-lic", "echo once"])
        assert (result.returncode, result.stdout) == (0, "loaded=login\nonce\nloaded=logout\n"), result
        assert ".bash_profile" in result.stderr, result
        (home / ".bash_profile").rmdir()
        (home / ".bash_login").unlink()
        exact(["-lic", "exit 7"], "loaded=dot-profile\nloaded=logout\n", code=7)
        exact(["-ic", "case $- in *i*) greeting;; *) exit 88;; esac"], "loaded=fshrc\nhello\n")
        exact(["--bashrc", "-ic", "echo once"], "loaded=bashrc\nonce\n")
        exact(["--rcfile", str(home / "explicit rc"), "-ic", "echo once"], "loaded=custom\nonce\n")
        exact(["--norc", "--rcfile", str(home / "explicit rc"), "-ic", "echo once"], "once\n")
        exact(["-nic", "echo never"], "")
        for option in ("--check=read-only", "--inspect"):
            result = run([option, "-ic", "echo static"])
            assert result.returncode == 0 and "loaded=" not in result.stdout + result.stderr, result
        result = run(["--rcfile", "absent", "-ic", "echo once"])
        assert (result.returncode, result.stdout) == (0, "once\n") and "absent" in result.stderr, result
        exact(["-s", "argument"], "loaded=batch\nargument:value\n", data='read -r x\nvalue\nprintf "%s:%s\\n" "$1" "$x"\n')
        exact(["--norc", "-is", "argument"], "argument:value\n",
              data='read -r x\nvalue\ncase $- in *i*) printf "%s:%s\\n" "$1" "$x";; *) exit 88;; esac\n')
        exact(["--norc", "-i"], "trap=7\n", code=7, data='trap \'printf "trap=%s\\n" "$?"\' EXIT\nexit 7\n')
        exact(["--norc", "-i"], "trap=1\n", code=1, data='trap \'printf "trap=%s\\n" "$?"\' EXIT\nfalse\n')
        result = run(["--norc", "-i"], "set -e\nfalse\necho never\n")
        assert (result.returncode, result.stdout, result.stderr) == (1, "", ""), result
        script = work / "example.sh"
        script.write_text('case $- in *i*) exit 88;; esac\necho file\n', encoding="utf-8", newline="\n")
        exact([str(script)], "loaded=batch\nfile\n")
        assert not (home / ".fsh_history").exists()
        if sys.platform == "linux":
            native_hangup(exe, work)
    print("Interactive invocation, startup files, and script isolation passed")


if __name__ == "__main__":
    main()
