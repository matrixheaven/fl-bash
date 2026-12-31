"""Replay identical drafts, count real edit keys and verify one native launch per task."""
import math
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile
import time

from conpty import Console
from interactive_v16 import environment, prompt, send

# kind, draft, intended last argument. An undo or miss must keep the draft.
TASKS = """exact git status status
exact cargo build build
exact git remote remote
exact cargo check check
exact git switch switch
exact git worktree worktree
choice git sta status
choice cargo cl clippy
choice git ch cherry-pick
choice git stash p pop
choice gh pr ch checks
choice curl --he --header
choice cargo c clean
choice git co commit
short cargo bld build
short git chp cherry-pick
short cargo clp clippy
short git wrk worktree
short git rmt remote
short cargo mtd metadata
short git sbm submodule
short git rvr revert
short git stt status
short git swt switch
short git ckt checkout
short cargo bnc bench
typo git chekc checkout
typo cargo biuld build
undo git sta sta
undo cargo cl cl
miss git zzz zzz
miss cargo zzz zzz""".splitlines()


def run(exe, root, env, mode):
    keys, short, exact = [], [], []
    first = top3 = targets = 0
    env.update(FSH_COMPLETION_MATCH=mode, FSH_COMPLETION_RANK="stable")
    out = root / "calls"
    with Console.open([exe, "--noprofile", "--norc"], root, env, columns=140) as c:
        prompt(c)
        for index, task in enumerate(TASKS):
            kind, _, rest = task.partition(" ")
            draft, _, wanted = rest.rpartition(" ")
            prefix = draft.split()[-1]
            labels = subprocess.check_output([exe, "--completions", "query", "--match", mode,
                                               "--line", draft], env=env, cwd=root).decode().splitlines()
            if kind not in ("miss", "undo"):
                targets += 1
                first += wanted in labels[:1]
                top3 += wanted in labels[:3]
            out.unlink(missing_ok=True)
            c.keys(draft.encode() + b"\t")
            count = len(draft) + 1
            if len(labels) > 1 or labels and not labels[0].startswith(prefix):
                c.expect(b"> " + re.escape(labels[0].encode()), plain=True)
                steps = 0 if kind == "undo" else labels.index(wanted)
                c.keys(b"\t"*steps + b"\r")
                count += steps + 1
                if kind == "undo":
                    c.keys(b"\x1f")
                    count += 1
            elif not labels and wanted != prefix:
                # After the miss, keep the common stem and retype the differing tail.
                same = next(i for i, (a, b) in enumerate(zip(prefix, wanted)) if a != b)
                change = b"\x7f"*(len(prefix)-same) + wanted[same:].encode()
                time.sleep(.06)
                c.keys(change)
                count += len(change)
            else:
                assert (not labels and kind == "miss") or labels == [wanted], task
            time.sleep(.06)
            assert not out.exists(), ("premature launch", task)
            marker = f"OK25_{index}"
            send(c, "; echo " + marker)
            c.expect(rb"\r?\n" + marker.encode() + rb" *\r?\n", plain=True)
            prompt(c)
            assert out.read_text().splitlines() == [" ".join(draft.split()[1:-1]+[wanted])], task
            keys.append(count)
            if kind == "short":
                short.append(count)
            if kind == "exact":
                exact.append(count)
        send(c, "exit 0")
        assert c.exit_code() == 0
    print(mode, targets, first, top3, statistics.median(keys), sorted(keys)[math.ceil(len(keys)*.95)-1],
          "short", statistics.median(short), "unintended launches/accepts 0")
    return exact, statistics.median(short)


def preferences(exe, root, env, mode):
    env.update(FSH_COMPLETION_MATCH="fallback", FSH_COMPLETION_RANK=mode, NO_COLOR="1", FSH_MODERN="menu,async-output")
    out = root / "calls"

    def manage(op):
        return subprocess.check_output([exe, "--completions", "rank", op], env=env).decode().strip()

    with Console.open([exe, "--norc", "--noprofile"], root, env, columns=120) as c:
        prompt(c)
        for i, (label, keys, wanted) in enumerate([
            ("stash", b"\x1b", "sta"), ("stash", b"\r\x1f", "sta"),
            ("stash", b"\t\r", "status"), ("status", b"\x1b", "sta"),
        ]):
            out.unlink(missing_ok=True)
            c.keys(b"git sta\t")
            c.expect(b"> " + label.encode(), plain=True)
            c.keys(keys)
            send(c, " private-host; echo RANK" + str(i))
            c.expect(rb"\r?\nRANK" + str(i).encode() + rb" *\r?\n", plain=True)
            prompt(c)
            assert out.read_text().splitlines() == [wanted+" private-host"]
            if mode == "history":
                assert manage("show") == ("builtin:git:1:::subcommand:status\t1" if i >= 2 else ""), (i, manage("show"), list(root.rglob("completion-*")))
        gate = root / "release-output"
        gate.unlink(missing_ok=True)
        send(c, "{ until test -f release-output; do sleep .05; done; echo BACKGROUND25; } &")
        prompt(c)
        c.keys(b"git ch\t")
        c.expect(b"> checkout", plain=True)
        c.keys(b"p")
        c.expect(b"> cherry-pick", plain=True)
        gate.touch()
        c.expect(rb"(?:^|[\r\n])BACKGROUND25 *\r?\n", plain=True)
        c.expect(b"> cherry-pick", plain=True)
        c.keys(b"\x7f")
        c.expect(b"checkout", plain=True)
        c.interrupt()
        prompt(c)
        send(c, "wait; exit 0")
        assert c.exit_code() == 0
    if mode == "session":
        assert not (root/".fsh/completion-rank").exists()
    else:
        assert manage("show") == "builtin:git:1:::subcommand:status\t1"
        with Console.open([exe, "--norc"], root, env) as c:
            prompt(c)
            c.keys(b"git sta\t")
            c.expect(b"> status", plain=True)
            c.interrupt()
            prompt(c)
            send(c, "exit 0")
            assert c.exit_code() == 0
        manage("clear")
        assert not manage("show")
    print(mode, "preference scope, cancellation, undo, privacy passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        exe = str(Path(sys.argv[1]).resolve())
        env = environment(root, "menu")
        env.update(PATH=tmp, PATHEXT=".EXE", FSH_COMPLETIONS="static")
        src = root/"probe.rs"
        src.write_text('use std::io::Write; fn main(){let mut f=std::fs::OpenOptions::new()'
                       '.create(true).append(true).open("calls").unwrap();'
                       'writeln!(f,"{}",std::env::args().skip(1).collect::<Vec<_>>().join(" ")).unwrap();}')
        subprocess.run(["rustc", src, "-o", root/"git.exe"], cwd=root, check=True)
        for name in ("cargo", "curl", "gh"):
            (root/(name+".exe")).write_bytes((root/"git.exe").read_bytes())
        a, before = run(exe, root, env, "prefix")
        b, after = run(exe, root, env, "fallback")
        assert a == b and after <= before*.8
        for mode in ("session", "history"):
            preferences(exe, root, env, mode)
