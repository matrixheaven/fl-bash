"""S100-107. Run against an isolated HOME with no external commands."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

EXE = Path(sys.argv[1]).resolve()
ROOT = Path(__file__).resolve().parents[2]

# Each row has five legal slots then three empty ones. │ marks the UTF-8 cursor.
cases = {
    "git": ["-C '项目 A' sta|stash", "rem│ote tail|remote", "stash p|push", "worktree add --det|--detach",
            "submodule update --rec|--recursive", "reset --hard --soft", "revert --abort --skip", "checkout -- --ours"],
    "gh": ["pr ch|checks", "pr list --state=m|merged", "issue create --bo|--body", "repo create --pri|--private",
           "release download --pat|--pattern", "pr merge --squash --rebase", "run list --draft", "issue list --state=m"],
    "node": ["--test-reporter=ta|tap", "--env-fi|--env-file", "--input-type=mo|module", "--import a --imp|--import",
             "--watch-p|--watch-path", "'目录 A/a.js' --help", "-e code --test", "-- --import"],
    "npm": ["--workspace '项目 A' ru|run", "run --wo|--workspaces", "install --omit=d|dev", "publish --access=p|public",
            "exec --pac|--package", "run test -- --silent", "test --save-d", "install --no-save --save-dev"],
    "pnpm": ["--filter a --fil|--filter", "run --pa|--parallel", "add --wo|--workspace", "install --fr|--frozen-lockfile",
             "run --str|--stream", "run x --parallel", "exec x --recursive", "install --frozen-lockfile --no-fro"],
    "python": ["-m 'ven│v' after|venv", "-m pi|pip", "-m ht|http.server", "-X ut|utf8", "-W er|error",
               "-m pip --version", "-c code -m", "'项目 A.py' -V"],
    "pip": ["cache pu|purge", "index ver|versions", "install --upgrade-strategy=e|eager", "list --format=j|json",
            "install --req|--requirement", "install --format", "list --uptodate --out", "cache purge li"],
    "uv": ["tool run --fr|--from", "python install --rei|--reinstall", "pip install --req|--requirement",
           "venv --se|--seed", "sync --gro|--group", "run app --locked", "sync --locked --frozen", "add --no-dev"],
    "cargo": ["cl|clippy", "tree --edges=f|features", "metadata --format-version=|1", "bench --wor|--workspace",
              "remove --bu|--build", "run --bin x --example", "build --release --profile", "clippy -- --workspace"],
    "winget": ["source ad|add", "install --architecture=x|x64", "upgrade --sc|--scope", "search --ex|--exact",
               "show --ver|--versions", "search --scope", "install --silent --inter", "upgrade --all --id"],
}

with tempfile.TemporaryDirectory() as tmp:
    env = dict(os.environ, HOME=tmp, USERPROFILE=tmp, PATH="", FSH_COMPLETIONS="static",
               FSH_COMPLETION_MATCH="fuzzy", FSH_COMPLETION_RANK="history", FSH_COMPLETIONS_DISABLE="")

    def query(line, *args):
        left, _, right = line.partition("│")
        data = json.loads(subprocess.check_output([EXE, "--completions", "query", "--json",
                         "--line", left+right, "--cursor", str(len(left.encode())), *args], cwd=tmp, env=env))
        assert data["end"] == len(left.encode()) and data["source"] == "builtin", data
        return data

    for name, checks in cases.items():
        assert len(checks) == 8
        for i, check in enumerate(checks):
            tail, _, expected = check.partition("|")
            q = query(name + " " + tail)
            assert (expected in q["candidates"] if i < 5 else not q["candidates"]), (name, check, q)
    for line, expected in [
        ("curl --he", "--head --header --help"), ("tar -C ", "directories"), ("where /r ", "directories"),
        ("cmd /c echo /", "none"), ("powershell -File ", "files"), ("scp -i ", "files"),
        ("sftp -b ", "files"), ("wget --directory-prefix ", "directories"), ("7z x -ao", "-aoa -aos"),
        ("git-lfs track --dr", "--dry-run"), ("cmd /v:on /v:", "none"), ("where /q /q", "none"),
        ("git -C ", "directories"), ("git config --file ", "files"), ("git show --name-", "--name-only --name-status"),
        ("gh -R owner/repo pr ch", "checkout checks"), ("gh run view --log", "--log --log-failed"), ("gh repo create --private --pub", "files"),
        ("fsh --completions query --cu", "--cursor"), ("flash-sh --completions install --off", "--offline"),
        ("fsh --completions recommend --se", "--select"),
        ("fsh --completions provider enable docker --ex", "--exe"),
        ("fsh --completions rank sh", "show"), ("fsh --completions list --line", "none"),
        ("fsh --completions provider enable git --ex", "--exe"), ("fsh --completions query --project --fi", "none"),
        ("fsh qu", "files"), ("enable -f", "none"), ("exec cmd -a", "files"), ("pushd ", "directories"),
        ("printf '%s' unique-", "files"), ("printf -v result '%s' -v", "files"),
        ("bind -m vi-i", "vi-insert"), ("compgen -A bu", "builtin"), ("declare -a -A", "none"),
        ("grep -e x -e", "-e"), ("find . -newer ", "files"), ("sed -f ", "files"), ("awk -v ", "none"),
        ("sort --key 1 --ke", "--key"), ("xargs -a ", "files"), ("jq -f ", "files"),
        ("gzip -5 -6", "files"), ("whoami ", "none"), ("yes ", "none"),
        ("cargo bld", "files"), ("git chp", "files"),
    ]:
        result = query(line)
        assert (result["candidates"] == expected.split() if expected.startswith("-") or expected in
                ["builtin", "vi-insert", "show", "checkout checks"] else result["fallback"] == expected), (line, result)

    for group in ("shell", "applets"):
        for r in json.loads((ROOT / "completions" / (group + ".json")).read_text(encoding="utf8")):
            for cmd in [r["command"], *r.get("aliases", [])]:
                if group == "applets":
                    assert "--help" in query(cmd + " --hel")["candidates"], cmd
                    assert "-h" in query(cmd + " -h")["candidates"], cmd
                    flags = {o["name"]: o.get("description") for o in r["options"] if isinstance(o, dict)}
                    reserved = cmd in "du ls sort grep egrep fgrep nl od touch df free".split()
                    assert flags["-h"] and (flags["-h"] == flags["--help"]) == (not reserved), cmd
                base = query(cmd+" ")
                assert base["candidates"] == sorted(r.get("positions", []) + [s["name"] for s in r.get("subcommands", []) if group == "applets"]), (cmd, base)
                for opt in r.get("options", []):
                    if not isinstance(opt, dict) or not ("takes" in opt or "values" in opt):
                        continue
                    attached = opt.get("attached")
                    q = query(cmd+" "+opt["name"]+("=" if attached else " "))
                    if "values" in opt:
                        assert q["candidates"] == sorted(opt["values"]), (cmd, opt, q)
                    else:
                        assert q["fallback"] == {"directory":"directories","file":"files","text":"none"}[opt["takes"]], (cmd, opt, q)
    assert not list(Path(tmp).iterdir())
    print("10 x 8 deep slots, 10 new tools, Shell and applet operand policies passed")
