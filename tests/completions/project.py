"""Offline project completion. No package managers, remotes or user settings required."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

EXE = Path(sys.argv[1]).resolve()
GIT = Path(shutil.which("git")).resolve()
PROBE = Path(__file__).with_name("provider.rs").resolve()


def test(root):
    home = root / "home"
    home.mkdir()
    repo = root / "项目 A"
    repo.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("GIT_", "FSH_"))}
    env.update(HOME=str(home), USERPROFILE=str(home), GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull, GIT_SSH="never-execute")

    def git(*args, cwd=repo):
        subprocess.run([GIT, *args], cwd=cwd, env=env, check=True, capture_output=True)

    def cli(*args, cwd=repo, status=0):
        p = subprocess.run([EXE, "--completions", *args], cwd=cwd, env=dict(env, PATH=str(root)),
                           capture_output=True, timeout=5)
        assert p.returncode == status, (args, p)
        return p.stdout

    def query(line, cwd=repo, project=True):
        return json.loads(cli("query", "--line", line, "--json", *(["--project"] if project else []), cwd=cwd))

    def check(line, expected, cwd=repo):
        data = query(line, cwd)
        assert data["candidates"] == expected, (line, data)
        return data

    package = repo / "package.json"
    nested = repo / "sub"
    nested.mkdir()
    package.write_text('{"scripts":{"build:汉 字":"never show","x":"touch ran"}}', encoding="utf8")
    q = check("npm run build:", ["build:汉 字"], nested)
    assert q["inserts"] == ["build:汉\\ 字 "] and "never show" not in str(q)
    check('pnpm --dir "项目 A" run x', ["x"], root)
    check('npm run --prefix="../项目 A" x', ["x"])
    check('npm --prefix sub run x', [])
    check("npm run x ", [])
    assert not query("npm run x", project=False)["candidates"]
    for k, v in [("FSH_COMPLETIONS", "static"), ("FSH_COMPLETIONS_DISABLE", "npm@builtin")]:
        env[k] = v
        check("npm run x", [])
        del env[k]
    (nested / ".git").mkdir()
    check("npm run x", [], nested)
    (nested / ".git").rmdir()
    deep = nested.joinpath(*list("abcdefgh"))
    deep.mkdir(parents=True)
    check("npm run x", [], deep)
    check("npm run x", ["x"], deep.parent)
    for bad in ['{"scripts":{"x":"","\\u0078":""}}', '{"scripts":{},"scripts":{"x":""}}',
                '{"scripts":{"x":"ok"}}junk', '{"scripts":{"x":"ok"}}' + " " * (1 << 20)]:
        package.write_text(bad)
        check("npm run x", [])
    manifest = repo / "Cargo.toml"
    manifest.write_text('[[bin]]\nname="命令 1"\n[[test]]\nname="abc"\n', encoding="utf8")
    check('cargo run --bin ', ["命令 1"], nested)
    check('cargo test --manifest-path "项目 A/Cargo.toml" --test=a', ["abc"], root)
    check('cargo test -- --test a', [])
    for bad in ['[[bin]]\nname="x"\nname="y"', '[[bin]]\nname="x"\n[', '[[bin]]\nname="x"\n[[bin]]\nname="x"']:
        manifest.write_text(bad)
        check("cargo run --bin ", [])
    if os.name == "nt":
        linked = root / "linked"
        subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", linked, repo],
                       check=True, capture_output=True)
        package.write_text('{"scripts":{"x":"ok"}}')
        check("npm --prefix linked run x", [], root)
        linked.rmdir()
    else:
        package.unlink()
        manifest.write_text('{"scripts":{"x":"ok"}}')
        package.symlink_to(manifest)
        check("npm run x", [])
    assert not (repo / "ran").exists()
    print("S82 local manifests OK")

    git("init", "-q", "-b", "main")
    cli("provider", "enable", "git", "--exe", "git", status=2)
    cli("provider", "enable", "git", "--exe", GIT)
    check("git switch ", [])
    git("-c", "user.email=test@example.invalid", "-c", "user.name=test", "commit", "--allow-empty", "-qm", "init")
    git("branch", "feature")
    git("tag", "feature")
    git("tag", "v1")
    git("remote", "add", "origin", "invalid://offline")
    git("update-ref", "refs/remotes/origin/feature-remote", "HEAD")
    git("checkout", "--detach", "-q")
    check("git branch -d fe", ["feature"])
    check("git switch fe", ["feature"])
    check("git restore --source=v", ["v1"])
    check('git -C "项目 A" checkout fe', ["feature"], root)
    assert check("git checkout -- src/", [])["fallback"] == "files"
    details = check("git checkout ", ["feature", "main", "refs/tags/feature", "v1", "origin/feature-remote"])["details"]
    assert {v["kind"] for v in details} == {"branch", "remote-branch", "tag"}
    check("git push o", ["origin"])
    q = check("git push origin HEAD:fe", ["feature-remote"])
    assert q["start"] == len("git push origin HEAD:") and q["inserts"] == ["feature-remote "]
    work = root / "other"
    git("worktree", "add", "-qb", "work", str(work), "HEAD")
    check("git switch wo", ["work"], work)
    check("git switch fe", [], root)
    other = root / "second"
    other.mkdir()
    git("init", "-q", "-b", "other", cwd=other)
    check("git switch fe", [], other)
    git("config", "include.path", "other")
    check("git switch fe", [])
    git("config", "--unset", "include.path")
    fake = root / ("git.exe" if os.name == "nt" else "git")
    subprocess.run(["rustc", PROBE, "-o", fake], check=True, cwd=root)
    check("git switch fe", ["feature"])
    assert not (repo / "called").exists()
    cli("provider", "disable", "git")
    check("git switch fe", [])
    print("S83 trusted Git, worktree, detached HEAD and refspec OK")

    cli("provider", "enable", "git", "--exe", fake)
    for mode in ["child", "slow", "flood", "ok"]:
        (repo / "mode").write_text(mode)
        start = time.monotonic()
        check("git switch ", ["ok"] if mode == "ok" else [])
        elapsed = time.monotonic() - start
        assert (repo / "called").exists() and elapsed < 1.5, (mode, elapsed)
        (repo / "called").unlink()
        if mode in ("slow", "child"):
            assert (repo / "child").exists()
            if mode == "slow":
                assert elapsed >= .25
            time.sleep(.75)
            assert not (repo / "leaked").exists()
            (repo / "child").unlink()
    with fake.open("ab") as f:
        f.write(b"changed")
    check("git switch ", [])
    assert not (repo / "called").exists()
    print("S84 timeout, inherited pipes, shared output limit and replacement OK")


with tempfile.TemporaryDirectory() as tmp:
    test(Path(tmp).resolve())
