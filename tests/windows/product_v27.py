"""S209–S215. Check the shipped help and live completion policy offline."""

import csv
import gzip
import json
import os
import re
import shutil
import subprocess as sp
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXE = Path(sys.argv[1]).resolve(strict=True)
BIN = Path(os.environ["FSH_TEST_BIN"]).resolve(strict=True)
RESERVED = {"du", "ls", "sort", "grep", "egrep", "fgrep", "touch", "nl", "od"}


def inventory():
    rows = {}
    for filename in ("applet-v2.6-options.csv", "options-v2.7.csv"):
        with (ROOT / "docs/compat" / filename).open(encoding="utf8", newline="") as f:
            for row in csv.DictReader(f):
                assert row["gap"] and row["evidence"], row
                rows[row["entry"], row["spelling"]] = row["status"]
    names = {entry for entry, _ in rows}
    expected = {p.stem for p in BIN.glob("*.exe") if p.stem != "fsh-tools"}
    assert expected == names and len(expected) == 71, expected ^ names
    offers = set()
    rules = json.loads((ROOT / "completions/applets.json").read_text(encoding="utf8"))
    for r in rules:
        for name in [r["command"], *r.get("aliases", [])]:
            if name in {"base32","cksum","sha1sum","sha512sum","numfmt","unexpand","csplit","truncate","ps","df","free","less","column","xxd","iconv","file","xz","unxz","xzcat","lzma","unlzma","lzcat","bzip2","bunzip2","bzcat","zcat","zstd","unzstd","zstdcat","lz4","brotli","patch","rg","fd","bat","rsync","tar","zip","unzip","7z"}:
                continue
            assert name in names, name
            for opt in r.get("options", []):
                flag = opt if isinstance(opt, str) else opt["name"]
                assert rows.get((name, flag)) == "partial", (name, flag)
                offers.add((name, flag))
    print(len(rows), "indexed options,", len(offers), "completion flags checked")
    return sorted(names)


def run(*args, code=0, env=None):
    p = sp.run(
        args,
        check=False,
        input=b"",
        env=env or ENV,
        cwd=home,
        capture_output=True,
        timeout=10,
    )
    if code is not None:
        assert p.returncode == code, (args, p)
    return p.stdout.decode()


def help_pages():
    names = inventory()
    for locale, example, status in [
        ("fr_FR.UTF-8", "Examples", "Exit status"),
        ("zh_CN.UTF-8", "示例", "退出码"),
    ]:
        ENV["LC_ALL"] = locale
        for name in names:
            exe = BIN / (name + ".exe")
            long = run(exe, "--help")
            assert (
                long.startswith("Usage: " + name) and example in long and status in long
            ), (name, long)
            short = run(exe, "-h", code=None if name in RESERVED else 0)
            assert (short == long) == (name not in RESERVED), (name, short)
        topics = re.findall(
            r"^  ([a-z]+) +", run(EXE, "--completions", "-h"), re.MULTILINE
        )
        assert len(set(topics)) == 24, topics
        for args in [
            [],
            *[
                [f"--{k}"]
                for k in (
                    "doctor",
                    "check",
                    "inspect",
                    "timeout",
                    "standby",
                    "completions",
                )
            ],
            *[["--completions", name] for name in topics],
        ]:
            page = run(EXE, *args, "-h")
            assert page.strip() and page == run(EXE, *args, "--help"), (args, page)
            assert bool(re.search("[一-龥]", page)) == locale.startswith("zh"), (
                args,
                page,
            )
        print(
            locale,
            "71 commands, 9 reserved flags, shell, 6 modes and 24 subcommands OK",
        )


def discover():
    ENV["LC_ALL"] = "C"
    first = home / "自用 bin"
    first.mkdir()
    extra = home / "other"
    extra.mkdir()
    marker = b"@echo off\r\necho launched>>marker\r\n"
    (first / "MiXeD.CMD").write_bytes(marker)
    (first / "mixed.exe").write_bytes(b"MZ" + bytes(60) + b"msys-2.0.dll\0")
    (extra / "Mixed.cmd").write_bytes(marker)
    shutil.copy2(EXE, first / "fsh.exe")
    ENV.update(PATH=f"{first};{BIN}", PATHEXT=".CMD;.EXE")

    def find():
        return json.loads(
            run(
                EXE,
                "--doctor",
                "--find",
                "mixed",
                "echo",
                "gzip",
                "fsh",
                "fsh_missing_27",
                "--dir",
                extra,
                "--json",
                code=1,
            )
        )["commands"]

    mixed, echo, gzip, shell, missing = find()
    assert shell["self_shell"]
    (first / "note.md").write_bytes(b"only a document")
    run(EXE, "--doctor", "--find", "note.md", code=1)
    assert echo["builtin"] and not missing["matches"]
    assert [m["source"] for m in mixed["matches"]] == ["first", "other"]
    assert mixed["matches"][0]["path"].endswith("MiXeD.CMD")
    assert shell["matches"][0]["path"].endswith("fsh.exe")
    assert gzip["matches"][0]["runtime"] == "fsh-tools"
    for spelling in ["type -a", "command -V", "which"]:
        assert "MiXeD.CMD" in run(EXE, "-c", spelling + " mixed")
    ENV["PATHEXT"] = ".EXE;.CMD"
    assert find()[0]["matches"][0]["runtime"] == "missing-adjacent-msys"
    assert "mixed.exe" in run(EXE, "-c", "type -a mixed")

    def query(line):
        return json.loads(
            run(EXE, "--completions", "query", "--live", "--json", "--line", line)
        )

    assert query("gzip -S ")["pending"] == "-S"
    assert query("stat -c ")["pending"] == "-c"
    assert query("grep -h")["candidates"] == ["-h"]
    assert "--foreground" not in query("timeout --")["candidates"]
    alt = first / "gzip.CMD"
    alt.write_bytes(marker)
    assert query("gzip --")["fallback"] == "files"
    assert find()[2]["matches"][0]["version"] is None
    alt.rename(first / "old.CMD")
    assert "--decompress" in query("gzip --")["candidates"]
    alt.write_bytes(marker + b"echo upgraded\r\n")
    assert not query("gzip --")["candidates"]
    rules = home / ".fsh/completions"
    rules.mkdir(parents=True, exist_ok=True)
    custom = rules / "gzip.json"
    custom.write_text(
        json.dumps({"schema": 1, "command": "gzip", "options": ["--mine"]}),
        encoding="utf8",
    )
    assert query("gzip --")["candidates"] == ["--mine"]
    custom.unlink()
    alt.unlink()
    assert query("gzip --")["source"] == "builtin"
    ENV["PATH"] = f"{home / 'removed'};{BIN}"
    assert query("gzip --")["source"] == "builtin"
    ENV["PATH"] = ""
    assert not query("gzip --")["candidates"]
    ENV["PATH"] = r"\\invalid.invalid\share;" + str(BIN)
    assert json.loads(run(EXE, "--doctor", "--find", "gzip", "--json"))["skipped"] >= 1
    assert not query("gzip --")["candidates"]
    assert not (home / "marker").exists()
    print(
        "PATHEXT, actual names, source changes, user override, network skip, no launches OK"
    )


def sensitive_names():
    # This is a private, empty NTFS test directory. Never change the case
    # sensitivity of the user's install or of an existing project.
    folder = home / "sensitive"
    folder.mkdir()
    system = Path(os.environ["SystemRoot"]) / "System32"
    enabled = sp.run(
        [system / "fsutil.exe", "file", "setCaseSensitiveInfo", folder, "enable"],
        check=False,
        capture_output=True,
        timeout=10,
    )
    if enabled.returncode:
        print("SKIP case sensitive directory", enabled.returncode)
        return
    for name in ("MiXeD.CMD", "mixed.cmd"):
        (folder / name).write_bytes(b"@echo off\r\necho " + name.encode() + b"\r\n")
    env = dict(ENV, PATH=str(folder), PATHEXT=".CMD;.cmd")
    seen = json.loads(
        run(EXE, "--doctor", "--find", "MiXeD", "mixed", "--json", env=env)
    )["commands"]
    assert [Path(m["matches"][0]["path"]).name for m in seen] == [
        "MiXeD.CMD",
        "mixed.cmd",
    ]
    result = run(EXE, "-c", "type -a MiXeD mixed", env=env)
    assert "MiXeD.CMD" in result and "mixed.cmd" in result
    print("Case sensitive directory preserved both distinct names")


def actual_tab():
    from conpty import Console
    from interactive_v16 import environment, prompt, send

    source = home / "中文 data.txt"
    source.write_bytes(b"needle\n")
    alt = home / "user"
    alt.mkdir()
    (home / "--decomp-file").touch()
    sp.run(
        [
            "rustc",
            "--edition",
            "2021",
            str(Path(__file__).with_name("argv_v15.rs")),
            "-o",
            alt / "gzip.exe",
        ],
        check=True,
        timeout=40,
    )
    env = environment(home, "menu")
    env.update(
        PATH=str(BIN),
        PATHEXT=".EXE;.CMD",
        FSH_COMPLETIONS="static",
        BASH_ENV="",
        ENV="",
    )
    with Console.open([str(EXE), "--noprofile", "--norc"], home, env, columns=160) as c:
        prompt(c)

        def check(keys, filename):
            before, _, after = keys.partition("\t")
            c.keys(before.encode() + b"\t")
            c.expect(
                b"data.txt"
                if "中文" in keys
                else (b"decomp-file" if filename == "chosen" else b"decompress"),
                plain=True,
            )
            send(c, after + " >" + filename + "; echo DONE_" + filename)
            c.expect(rb"\r?\nDONE_" + filename.encode() + rb" *\r?\n", plain=True)
            prompt(c)
            return (home / filename).read_bytes()

        compressed = check("gzip -S .pak -kc 中文\t", "empty")
        assert gzip.decompress(compressed) == source.read_bytes(), (
            compressed,
            c.raw_output()[-650:],
        )
        assert check("grep -h needle 中文\t", "filtered") == source.read_bytes()
        assert check("stat -c '%s' 中文\t", "size") == b"7\n"
        send(c, "PATH='" + alt.as_posix() + "'; hash -r")
        prompt(c)
        selected = check("gzip --decomp\t", "chosen").splitlines()
        assert bytes.fromhex(selected[1].decode()) == b"--decomp-file", selected
        send(c, "PATH='" + BIN.as_posix() + "'; hash -r")
        prompt(c)
        assert check("gzip --decomp\t -c empty", "restored") == source.read_bytes()
        send(c, "exit 0")
        assert c.exit_code() == 0
    print("ConPTY Tab, real gzip/stat/grep and same-session PATH override OK")


with tempfile.TemporaryDirectory(prefix="fsh 中文 home ") as tmp:
    home = Path(tmp)
    ENV = {
        k: v
        for k, v in os.environ.items()
        if k.upper() in {"SYSTEMROOT", "WINDIR", "TEMP", "TMP", "COMSPEC"}
    }
    ENV.update(PATH=str(BIN), HOME=tmp, USERPROFILE=tmp, FSH_COMPLETIONS="static")
    help_pages()
    discover()
    sensitive_names()
    actual_tab()
