"""S13-S15: use real handles, private files and bounded, event-driven producers."""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shlex
import signal
import stat
import subprocess
import sys
import tempfile

if os.name == "nt":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "conformance"))
    import windows_job


PYTHON = shlex.quote(Path(sys.executable).as_posix())


class Fixture:
    def __init__(self, exe, root):
        self.exe = exe
        self.root = root
        self.temp = root / "scratch"
        self.temp.mkdir()
        self.env = dict(os.environ, TEMP=str(self.temp), TMP=str(self.temp), TMPDIR=str(self.temp))
        for key in ("BASH_ENV", "FLASH_SH_NO_INPROC", "SHELLOPTS", "BASHOPTS"):
            self.env.pop(key, None)

    def run(self, script, data=b""):
        args = [str(self.exe), "-c", script]
        if os.name == "nt":
            # Only the tiny reader fixtures are preloaded. Large streams are
            # produced by peers inside the job, after the consumer starts.
            assert len(data) <= 512
            r, w = os.pipe()
            with os.fdopen(r, "rb") as stdin, tempfile.TemporaryFile(dir=self.root) as out, \
                    tempfile.TemporaryFile(dir=self.root) as err:
                with os.fdopen(w, "wb") as writer:
                    writer.write(data)
                rc = windows_job.run_case(args, self.root, self.env, out, err, 10,
                                          stdin=stdin, require_empty=True)
                out.seek(0)
                err.seek(0)
                return rc, out.read(), err.read()
        with subprocess.Popen(args, cwd=self.root, env=self.env, start_new_session=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
            try:
                out, err = p.communicate(data, timeout=10)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL)
                raise
            return p.returncode, out, err

    def check(self, script, out=b"", err=b"", data=b""):
        got = self.run(script, data)
        assert got == (0, out, err), (script, got, out, err)
        assert not list(self.temp.iterdir()), list(self.temp.iterdir())
        return got


def redirects(f):
    f.check(r"""
        pair() { echo out; echo err >&2; }
        pair >both 2>&1
        pair 2>&1 >only
        inner() { printf '%s' inner; return 7; }
        outer() { inner >inside; echo "$?"; echo outer; }
        outer >outside
        cd no-such-dir >empty 2>diagnostic
        echo "cd:$?"
        echo lost 2>failure >partial 2>missing/file
        echo "open:$?"
        pair
    """, b"err\ncd:1\nopen:1\nout\n", b"err\n")
    for name, value in {"both": b"out\nerr\n", "only": b"out\n", "inside": b"inner",
                        "outside": b"7\nouter\n", "empty": b"", "partial": b""}.items():
        assert (f.root / name).read_bytes() == value, name
    assert b"cd" in (f.root / "diagnostic").read_bytes()
    assert b"missing/file" in (f.root / "failure").read_bytes()

    f.check(r"""
        exec {fd}>first
        old=$fd
        exec 5>&$fd
        exec 6>&5-
        echo A >&6
        { echo lost 6>missing/path; echo $?; } 2>bad-open
        echo B >&$fd
        exec {fd}>&-
        { echo bad >&5; echo $?; echo bad >&$old; echo $?; } 2>closed
        exec {fd}>second
        [[ $fd == "$old" ]] || exit 9
        echo C >&6
        echo D >&$fd
        exec 6>&- {fd}>&-
        cat first second
    """, b"1\n1\n1\nA\nB\nC\nD\n")
    assert (f.root / "closed").read_bytes().count(b"Bad file descriptor") == 2

    # Both shells must see their peer at the barrier before attempting creation.
    def race(target):
        def writer(tag):
            return f.run(f"""
                : >{target}.{tag}
                until test -e {target}.{1-tag}; do sleep 0.01; done
                set -C
                echo {tag} >{target}
            """)
        with ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(writer, range(2)))
        for rc, out, err in results:
            assert not out and (not err if rc == 0 else b"cannot overwrite existing file" in err), results
        return [result[0] for result in results]

    codes = race("winner")
    assert sorted(codes) == [0, 1], codes
    winner = f.root / "winner"
    original = winner.read_bytes()
    assert original == f"{codes.index(0)}\n".encode()
    os.link(winner, f.root / "alias")
    assert race("alias") == [1, 1]
    assert winner.read_bytes() == original
    f.check("set -C; echo forced >|alias; echo discard >/dev/null; cat winner", b"forced\n")
    winner.chmod(stat.S_IREAD)
    try:
        if not os.access(winner, os.W_OK):
            f.check("{ echo lost >|winner; echo $?; } 2>denied; cat winner", b"1\nforced\n")
    finally:
        winner.chmod(stat.S_IREAD | stat.S_IWRITE)
    try:
        (f.root / "link").symlink_to("winner")
        (f.root / "dangling").symlink_to("absent")
    except OSError as e:
        if getattr(e, "winerror", None) != 1314:
            raise
        print("Symlink permission unavailable, hard link tested.")
    else:
        f.check("set -C; { echo bad >link; echo $?; echo bad >dangling; echo $?; } 2>errors; cat winner",
                b"1\n1\nforced\n")
        assert not (f.root / "absent").exists()


def pipelines(f):
    # Binary stdout avoids a Python CRT CRLF conversion on Windows.
    (f.root / "peer.py").write_text(r"""
from pathlib import Path
import sys
import time

src, dst = sys.stdin.buffer, sys.stdout.buffer
mode = sys.argv[1]
if mode == "produce":
    dst.write(b"first\n")
    dst.flush()
    while not Path("ack").exists():
        time.sleep(.01)
    if "burst" in sys.argv:
        for _ in range(160):
            dst.write(b"x" * 65536)
        dst.flush()
        Path("sent").touch()
    dst.write(b"last\n")
elif mode == "fail":
    assert src.readline() == b"x\n"
    sys.stderr.buffer.write(b"failed\n")
    sys.exit(23)
else:
    assert src.readline() == b"first\n"
    Path("ack").touch()
    if "burst" in sys.argv:
        # The full 10 MiB must not have been spooled before the first byte.
        assert src.read(1) == b"x" and not Path("sent").exists()
        assert src.read(65535) == b"x" * 65535
        for _ in range(159):
            assert src.read(65536) == b"x" * 65536
    assert src.read() == b"last\n"
    dst.write(b"done\n")
""", encoding="utf-8")
    producer = "{ echo first; until test -e ack; do sleep 0.01; done; echo last; }"
    consumer = r'''{ IFS= read -r a && [[ $a == first ]] && : >ack &&
        IFS= read -r b && [[ $b == last ]] && ! read -r extra && echo done; }'''
    native = PYTHON + " peer.py"
    status = r"""; echo "$?:${PIPESTATUS[*]}" """
    cases = [
        (f"{producer} | {native} consume", b"done\n0:0 0\n", b""),
        (f"{native} produce | {consumer}", b"done\n0:0 0\n", b""),
        (f"{native} produce burst | cat | {native} consume burst", b"done\n0:0 0 0\n", b""),
        ("yes x | head -n 1", b"x\n0:141 0\n", b""),
        (f"yes x | {native} fail", b"23:141 23\n", b"failed\n"),
        ("true | false | true", b"0:0 1 0\n", b""),
        ("set -o pipefail; true | false | true", b"1:0 1 0\n", b""),
    ]
    for script, out, err in cases:
        for fallback in (False, True):
            (f.root / "ack").unlink(missing_ok=True)
            (f.root / "sent").unlink(missing_ok=True)
            if fallback:
                f.env["FLASH_SH_NO_INPROC"] = "1"
            f.check(script + status, out, err)
            f.env.pop("FLASH_SH_NO_INPROC", None)


def readers(f):
    data = b"a\\b\xff\r\n12field\0row\r\nlast\0\xfe"
    (f.root / "input").write_bytes(data)
    prefix = r"""
        IFS= read -r -t 3 x || exit 11
        IFS= read -r -N 2 y || exit 12
        IFS= read -r -d '' z || exit 13
        mapfile -t -n 1 rows || exit 14
        printf '<%s>' "$x" "$y" "$z" "${rows[0]}"
    """
    external = PYTHON + """ -c 'import sys; sys.stdout.buffer.write(sys.stdin.buffer.read())'"""
    for strict in (False, True):
        option = "shopt -s strict_line_endings\n" if strict else ""
        cr = b"\r" if strict or os.name != "nt" else b""
        expected = b"<a\\b\xff" + cr + b"><12><field><row\r>last\0\xfe"
        for tail in ("cat", external):
            script = option + prefix + tail
            pipe_expected = expected.replace(b"<row\r>", b"<row" + cr + b">")
            f.check(script, pipe_expected, data=data)
            f.check("{\n" + script + "\n} <input", expected)
    f.check(r"""read -r x; printf '%s:<%s>' "$?" "$x" """, b"1:<last>", data=b"last")


def lifetimes(f):
    # Each peer must make progress while the other still holds its pipe open.
    f.check(r"""
        exec 4< <(printf A; until test -e next; do sleep 0.01; done; printf B; exit 15)
        p=$!
        read -rN 1 x <&4 && [[ $x == A ]] || exit 11
        : >next
        cat <&4
        exec 4<&-
        wait "$p"; echo ":$?"
    """, b"B:15\n")
    f.check(r"""
        exec 4> >(read -rN 1 x && [[ $x == A ]] || exit 11
                  : >seen; cat; exit 16)
        p=$!
        exec 5>&4
        printf A >&4
        until test -e seen; do sleep 0.01; done
        exec 4>&-
        printf B >&5
        exec 5>&-
        wait "$p"; echo ":$?"
    """, b"B:16\n")
    f.check(r"""
        coproc C { printf A; cat; exit 17; }
        p=$C_PID; r=${C[0]}; w=${C[1]}
        read -rN 1 -u "$r" x && [[ $x == A ]] || exit 11
        exec 5>&$w
        exec {w}>&-
        printf B >&5
        exec 5>&-
        cat <&$r
        wait "$p"; echo ":$?"
    """, b"B:17\n")
    f.check(r"""
        exec 4< <(until test -e resume; do sleep 0.01; done; echo intact)
        p=$!
        read -rt 0.05 x <&4
        [[ $? -gt 128 ]] || exit 11
        : >resume
        cat <&4
        wait "$p"
    """, b"intact\n")
    for setup in (
        "exec 4< <(echo ready; sleep 30); p=$!; read -r x <&4",
        "exec 4> >(read -r x; echo \"$x\" >ready; sleep 30); p=$!; echo ready >&4; "
        "until test -s ready; do sleep 0.01; done; read -r x <ready",
        "coproc C { echo ready; sleep 30; }; p=$C_PID; read -r -u ${C[0]} x",
    ):
        f.check(setup + r"""
            [[ $x == ready ]] || exit 11
            kill "$p" || exit 12
            wait "$p"; echo "$?"
        """, b"143\n")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="fsh-io-") as directory:
        fixture = Fixture(Path(sys.argv[1]).resolve(strict=True), Path(directory))
        redirects(fixture)
        pipelines(fixture)
        readers(fixture)
        lifetimes(fixture)
    print('Redirection, pipeline, reader and process lifetime checks passed.')
