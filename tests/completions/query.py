"""Cross-platform offline contract. No installed tools, profiles or Shell required."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent


def check(exe, root):
    env = dict(os.environ, HOME=str(root), USERPROFILE=str(root), PATH="", FSH_COMPLETIONS="auto",
               FSH_COMPLETIONS_DISABLE="", BASH_ENV=str(root / ".fshrc"), ENV=str(root / ".fshrc"))
    (root / ".fshrc").write_text("echo unexpected > side-effect\n")
    (root / "completions").write_text("echo script\n")
    fixture = ["--fixture", str(HERE / "layers.json")]

    def call(*args, error=False):
        p = subprocess.run([exe, "--completions", *args], cwd=root, env=env,
                           capture_output=True, timeout=5)
        if error:
            assert p.returncode == 2 and p.stderr and not p.stdout, (args, p)
        else:
            assert not p.returncode and not p.stderr, (args, p)
            return p.stdout.decode()

    def query(text, *args):
        left, _, right = text.partition("│")
        point = len(left.encode())
        data = json.loads(call("query", "--json", "--line", left + right, "--cursor", str(point), *args))
        assert data["end"] == point and data["static_only"]
        return data

    for c in json.loads((HERE / "baseline.json").read_text(encoding="utf8")):
        raw = c["line"].encode()
        point = c["cursor"]
        result = query(raw[:point].decode() + "│" + raw[point:].decode())
        assert result["start"] == c["start"], (result, c)

    for line, expected in [
        ("git sta", ["stash", "status"]), ("git rem", ["remote"]), ("git stash p", ["pop", "push"]),
        ("cargo cl", ["clean", "clippy"]), ("gh pr ch", ["checkout", "checks"]),
        ("curl --he", ["--head", "--header", "--help"]),
    ]:
        assert query(line)["candidates"] == expected
    def fuzzy(line, mode="fallback"):
        return query(line, "--match", mode)["candidates"]
    assert fuzzy("git co") == ["commit", "config"]
    assert fuzzy("git co", "fuzzy")[:2] == ["commit", "config"]
    assert "checkout" in fuzzy("git co", "fuzzy")
    assert fuzzy("git chp") == ["cherry-pick"] and not fuzzy("git chp", "prefix")
    assert fuzzy("cargo bld") == ["build"]
    assert fuzzy("cargo 'bld") == ["build"]
    assert fuzzy("git chp│out") == []
    assert not fuzzy("git -- chp") and not fuzzy("git > chp")
    assert not fuzzy("python -mvenv --ver") and not fuzzy("node --eval=x --ver")
    assert fuzzy("git reset --hard --sft") == []
    assert query("git ch")["candidates"] == ["checkout", "cherry", "cherry-pick"]
    line = 'echo x | X=v git -C "项目 A" chec'
    q = query(line)
    assert q["arguments"] == ["git", "-C", "项目 A", "chec"]
    assert [line.encode()[a:b].decode() for a,b in q["ranges"]] == ["git","-C",'"项目 A"',"chec"]
    assert query("git che│out after")["candidates"] == ["checkout"]
    assert not query("git che│random")["candidates"]
    assert query("git -- ch")["end_options"]
    assert query("git ch│out after")["inserts"][0] == "check"
    assert query('git "chec')["inserts"] == ['"checkout" ']
    assert query("git > che")["reason"] == "redirect"
    assert query("cd ")["fallback"] == "directories"
    assert query("echo hi | X=y env KEY=v git -Cdir ch")["options"] == ["-C"]
    assert query("git \\\n ch")["source"] == "builtin"
    assert query("git -C '目录 A' checkout -- -a v ")["positionals"] == ["-a", "v"]
    assert query(r"git -C C:\dev ch")["candidates"]
    assert query(r"git -C '\\host\share' ch")["candidates"]
    assert query("git -C ")["pending"] == "-C"
    if os.name == "nt":
        assert query(r'"C:\Program Files\GIT.EXE" chec')["candidates"] == ["checkout"]
        assert query("npm.cmd ru")["candidates"] == ["run"]
    else:
        assert not query("GIT ch")["candidates"]
    assert query("cargo build --message-format=js")["prefix"] == "js"
    assert query("cargo build --message-format=js")["pending"] == "--message-format"
    assert query("cargo build --message-format=js")["words"][-3:] == ["--message-format", "=", "js"]
    assert query("ship -abCdir deploy build:d", *fixture)["options"] == ["-a", "-b", "-C"]
    assert query("ship -Ce", *fixture)["inserts"] == ["eu "]
    assert query("ship deploy --region=e", *fixture)["inserts"] == ["eu "]
    assert query("ship deploy --region=e", *fixture)["start"] == len("ship deploy --region=")
    assert query("ship deploy build:d", *fixture)["inserts"] == ["build:dev "]
    assert query("ship deploy '中│件' next", *fixture)["inserts"] == ["'中文 文"]
    assert query("ship deploy $", *fixture)["inserts"] == [r"\$\(touch\ side-effect\) "]
    assert query("ship deploy zz", *fixture)["reason"] == "empty"
    assert query("ship deploy ", *fixture)["trace"][1] == "installed=disabled"
    assert query("nothing ")["fallback"] == "files"
    assert query("git ch", *fixture)["reason"] == "empty"
    for disabled, source, version in [
        ("", "user", "u1"), ("git@user", "installed", "p1"),
        ("git@user,git@installed", "builtin", "1"),
        ("git@user,git@installed,git@builtin", "generated", "g1"),
    ]:
        env["FSH_COMPLETIONS_DISABLE"] = disabled
        d = json.loads(call("explain", "git", "--json", *fixture))
        assert (d["source"], d["version"]) == (source, version), d
        assert d["candidates"] == query("git ", *fixture)["candidates"]
    env["FSH_COMPLETIONS_DISABLE"] = "git"
    assert query("git ch")["reason"] == "disabled"
    env["FSH_COMPLETIONS_DISABLE"] = ""
    env["FSH_COMPLETIONS"] = "off"
    assert not query("git ch", *fixture)["candidates"]
    env["FSH_COMPLETIONS"] = "static"
    assert query("git ch")["mode"] == "static"
    assert "builtin=selected" in call("explain", "git")
    assert call("query", "--line", "git chec") == "checkout\n"
    for point in ("-1", "1", "4", "bad"):
        call("query", "--line", "中", "--cursor", point, error=True)
    for invalid in ["[] trailing", '[{"script":"touch side-effect"}]', "[" * 999, " " * 65537]:
        (root / "bad").write_text(invalid)
        call("query", "--line", "git ", "--fixture", "bad", error=True)
    call("query", error=True)
    call("explain", error=True)
    call("query", "--line", "git ", "--bad", error=True)
    assert query("echo $(touch side-effect) | git ch")["source"] == "builtin"
    assert not query("echo $(touch side-effect) git ch")["candidates"]
    assert not query("echo $(git ch")["candidates"]
    assert not query("./jq --raw")["candidates"]
    def chain(n, last):
        data = [dict(command=str(i), source="user", version="1", options=["--" + str(i)],
                     extends=str(i+1)) for i in range(n)]
        if last is None:
            del data[-1]["extends"]
        else:
            data[-1]["extends"] = last
        (root / "chain").write_text(json.dumps(data))

    chain(8, None)
    assert query("0 --", "--fixture", "chain")["candidates"] == ["--" + str(i) for i in range(8)]
    for n, last in [(9, None), (2, "0"), (1, "missing")]:
        chain(n, last)
        call("explain", "0", "--fixture", "chain", error=True)
    assert not (root / "side-effect").exists()
    # Close the read end before launch, independent of scheduler timing.
    r, w = os.pipe()
    os.close(r)
    with os.fdopen(w, "wb") as out:
        p = subprocess.run([exe, "--completions", "query", "--line", "git ch", "--json"],
                           cwd=root, env=env, stdout=out, stderr=subprocess.PIPE, timeout=5)
        assert p.returncode == 141 and not p.stderr, p
    env.pop("BASH_ENV")
    assert subprocess.check_output([exe, "completions"], cwd=root, env=env).strip() == b"script"
    print("S73-S76 offline contexts, precedence, byte ranges, diagnostics and broken pipe passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(str(Path(sys.argv[1]).resolve(strict=True)), Path(tmp))
