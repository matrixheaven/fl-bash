"""Opt-in >4 GiB gzip stream. No large uncompressed files on disk."""
import gzip
import os
from pathlib import Path
import subprocess
import sys
import tempfile

exe = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as d:
    path = Path(d, "large.gz")
    with path.open("wb") as out:
        p = subprocess.Popen([exe, "-c", "gzip -1nc"], stdin=subprocess.PIPE,
                             stdout=out, cwd=d, env=dict(os.environ, PATH=os.environ["FSH_TEST_BIN"]))
        block = bytes(1024 * 1024)
        for _ in range(4096):
            p.stdin.write(block)
        p.stdin.write(b"END")
        p.stdin.close()
        assert p.wait(timeout=90) == 0
    with gzip.open(path) as f:
        for _ in range(4096):
            assert f.read(len(block)) == block
        assert f.read() == b"END"
    p = subprocess.Popen([Path(os.environ["FSH_TEST_BIN"]) / ("gzip.exe" if os.name=="nt" else "gzip"), "-l", path],
                         stdout=subprocess.PIPE)
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes
        metrics = (ctypes.c_size_t * 12)()
        metrics[0] = ctypes.sizeof(metrics)
        query = ctypes.windll.psapi.GetProcessMemoryInfo
        while p.poll() is None:
            if not query(wintypes.HANDLE(int(p._handle)), ctypes.byref(metrics), ctypes.sizeof(metrics)):
                raise ctypes.WinError()
            try:
                p.wait(timeout=0.02)
            except subprocess.TimeoutExpired:
                pass
        print("decoder peak working set", metrics[1])
    data = p.communicate(timeout=90)[0]
    print(data)
    assert p.returncode == 0 and b"4294967299" in data
