"""S57: measure fresh ConPTY processes and idle resources after each option's first use."""
import argparse
from contextlib import ExitStack
import ctypes
from ctypes import wintypes
import hashlib
import json
import os
from pathlib import Path
import platform
import tempfile
import time

from interactive_windows import Console, metrics, resource_functions
from soak_v20 import checked, handle_count, process_id, processes


def measure(exe, root, starts, seconds):
    system = Path(os.environ["SystemRoot"]) / "System32"
    env = {k: os.environ[k] for k in ("SystemRoot", "WINDIR", "COMSPEC", "PATHEXT")}
    env.update(HOME=str(root), USERPROFILE=str(root), HISTFILE="", PS1="ready> ", PATH=str(system))
    (root / "hosts").write_bytes(b"127.0.0.1 example.local\n")
    (root / "mail").touch()
    profiles = {
        "baseline": (":", b"echo ok\r"),
        "completion": ("HOSTFILE=hosts; FIGNORE=.tmp", b"echo @exa\t\r"),
        "mail": ("MAIL=mail; MAILCHECK=0; shopt -s mailwarn", b"echo ok\r"),
        "locale": ("LC_ALL=en_US.UTF-8; shopt -u globasciiranges", b"[[ m == [a-z] ]] && echo ok\r"),
        "terminal": ("LINES=1; COLUMNS=1; shopt -s checkwinsize", b"cmd.exe /d /c exit 0; echo $LINES-$COLUMNS\r"),
    }
    for name, disabled in {
        "completion": "shopt -u hostcomplete",
        "mail": "unset MAIL MAILPATH",
        "locale": "shopt -s globasciiranges",
        "terminal": "shopt -u checkwinsize",
    }.items():
        config, action = profiles[name]
        profiles[name + "_control"] = (config + "; " + disabled, action)
    for name, (config, _) in profiles.items():
        (root / name).write_bytes((config + "\n").encode())

    def launch(stack, name):
        argv = [str(exe), "--noprofile", "--rcfile", name]
        shell = stack.enter_context(Console.open(argv, root, env, columns=100, rows=25))
        shell.expect(rb"ready>", plain=True)
        prompt = (time.perf_counter() - shell.started_at) * 1000
        start = time.perf_counter()
        shell.keys(profiles[name][1])
        expected = {
            "completion": rb"@example\.local", "completion_control": b"@exa",
            "terminal": b"25-100", "terminal_control": b"1-1",
        }.get(name, b"ok")
        shell.expect(rb"\r*\n" + expected + rb"\r*\n", plain=True)
        shell.expect(rb"ready>", plain=True)
        return shell, prompt, (time.perf_counter() - start) * 1000

    def finish(shell):
        shell.keys(b"exit 0\r")
        assert shell.exit_code() == 0

    rows = {name: dict(prompt_ms=[], first_action_ms=[], working=[], private=[]) for name in profiles}
    names = list(profiles)
    for i in range(starts):
        for name in names[i % len(names):] + names[:i % len(names)]:
            with ExitStack() as stack:
                shell, prompt, action = launch(stack, name)
                rows[name]["prompt_ms"].append(prompt)
                rows[name]["first_action_ms"].append(action)
                finish(shell)

    cpu, memory = resource_functions()
    with ExitStack() as stack:
        sessions = {name: launch(stack, name)[0] for name in names}
        time.sleep(2)
        before = {name: cpu(shell.process) for name, shell in sessions.items()}
        for _ in range(seconds):
            time.sleep(1)
            for name, shell in sessions.items():
                for key, value in memory(shell.process).items():
                    rows[name][key].append(value)
        for name, shell in sessions.items():
            row = rows[name]
            for key in list(row):
                row[key] = metrics(row[key])
            count = wintypes.DWORD()
            checked(handle_count(shell.process, ctypes.byref(count)))
            threads, children = processes(process_id(shell.process))
            assert not children, children
            row.update(idle_cpu_ms=cpu(shell.process) - before[name], handles=count.value,
                       threads=threads, children=children)
            finish(shell)
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--starts", type=int, default=15)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--json", required=True, type=Path)
    args = parser.parse_args()
    if min(args.starts, args.seconds) < 1:
        parser.error("positive sample counts required")
    exe = args.flash.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="fsh-s57-") as tmp:
        data = measure(exe, Path(tmp), args.starts, args.seconds)
    report = dict(host=platform.platform(), sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                  starts=args.starts, seconds=args.seconds, profiles=data)
    args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf8")
    for name, row in data.items():
        print(name, *(round(row[k]["median"], 3) for k in ("prompt_ms", "first_action_ms", "working", "private")),
              row["idle_cpu_ms"], row["handles"], row["threads"])
