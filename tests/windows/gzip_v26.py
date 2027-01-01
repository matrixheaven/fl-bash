"""Check interactive overwrite and cancellation in an isolated gzip process."""
from pathlib import Path
import gzip
import os
import subprocess
import tempfile
import time

from conpty import Console

exe = str(Path(os.environ["FSH_TEST_BIN"]) / "gzip.exe")
with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    source = root / "example"
    target = root / "example.gz"
    source.write_bytes(b"test")
    target.write_bytes(b"old")
    env = dict(os.environ, HOME=td, PATH="")
    for key, status in [(b"n", 2), (b"y", 0)]:
        with Console.open([exe, "-k", source.name], root, env) as c:
            c.expect(rb"overwrite", plain=True)
            c.keys(key + b"\r")
            assert c.exit_code() == status
        if status:
            assert target.read_bytes() == b"old"
        else:
            assert gzip.decompress(target.read_bytes()) == b"test"
    old = target.read_bytes()
    with source.open("wb") as f:
        f.truncate(512 * 1024 * 1024)
    with subprocess.Popen([exe, "-f", source.name], cwd=root, env=env) as proc:
        try:
            end = time.monotonic() + 4
            while not any(root.glob(".fsh-*")):
                if proc.poll() is not None or time.monotonic() > end:
                    raise AssertionError("never entered staging")
                time.sleep(.005)
            time.sleep(.05)
        finally:
            proc.kill()
            proc.wait()
    assert target.read_bytes() == old
    assert source.stat().st_size == 512 * 1024 * 1024
    assert set(root.iterdir()) == {source, target}
    print("PASS overwrite n/y, forced process termination during staging")
