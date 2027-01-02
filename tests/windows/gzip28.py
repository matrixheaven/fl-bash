"""S244. Supply baseline, Git and experimental gzip.exe paths, in that order."""

import os, sys, tempfile, random, ctypes as c, subprocess as sp, gzip, statistics, time
from pathlib import Path


class Counters(c.Structure):
    _fields_ = [
        ("cb", c.c_uint32),
        ("faults", c.c_uint32),
        ("peak", c.c_size_t),
        ("rest", c.c_size_t * 7),
    ]


def run(exe, args, data):
    info = Counters()
    t = time.perf_counter()
    with sp.Popen(
        [exe, *args],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        stderr=sp.PIPE,
        env=dict(os.environ, PATH="", LC_ALL="C"),
    ) as p:
        out, err = p.communicate(data, timeout=60)
        elapsed = time.perf_counter() - t
        assert p.returncode == 0 and not err, (exe, err)
        assert c.windll.psapi.GetProcessMemoryInfo(
            c.c_void_p(int(p._handle)), c.byref(info), c.sizeof(info)
        )
    return out, elapsed * 1000, info.peak


if __name__ == "__main__":
    programs = [Path(a).resolve() for a in sys.argv[1:]]
    assert len(programs) == 3 and __debug__
    n = 262144
    data = b"".join(
        f"{i * 1013 % 100003:06d}\t{'ERROR' if i % 43 == 0 else 'TRACE'}\tserver-{i % 128:03d}\t{i % 5000:04d}\t{(i * 104729) % 10000019:08d}\t/api/checkout/order/{i % 37:02d}\tOK\n".encode()
        for i in range(n)
    )
    for label, raw in [
        ("log", data),
        ("zh", ("测试中文压缩 你好\n".encode() * 1048576)[:16777216]),
        ("random", random.Random(27).randbytes(16777216)),
    ]:
        quota = len(run(programs[0], ["-n6c"], raw)[0])
        for role, exe in zip(("miniz", "GNU", "zlib-rs"), programs):
            trials = []
            for level in [6, 7, 8, 9, 5, 4, 3, 2, 1]:
                blob, _, _ = run(exe, ["-n", f"-{level}", "-c"], raw)
                assert gzip.decompress(blob) == raw
                trials.append((abs(len(blob) - quota), level, len(blob)))
                if trials[-1][0] <= quota * 0.001:
                    break
            delta, level, size = min(trials)
            print(
                label,
                role,
                quota,
                level,
                size,
                round(100 * delta / quota, 2),
                flush=True,
            )
            for extra in ([], ["--rsyncable"]):
                results = [
                    run(exe, ["-n", f"-{level}", "-c", *extra], raw) for _ in range(3)
                ]
                assert all(gzip.decompress(b) == raw for b, _, _ in results)
                print(
                    extra,
                    len(results[0][0]),
                    round(statistics.median(x[1] for x in results), 2),
                    statistics.median(x[2] for x in results),
                    flush=True,
                )
            with tempfile.TemporaryDirectory() as td:
                p = Path(td) / "stamp"
                p.write_bytes(raw[:1024])
                os.utime(p, (1700000000, 1700000000))
                sp.run([exe, "-k", "stamp"], cwd=td, check=True)
                dst = p.with_suffix(".gz")
                blob = dst.read_bytes()
                assert (
                    int(dst.stat().st_mtime)
                    == int.from_bytes(blob[4:8], "little")
                    == 1700000000
                )
                assert (
                    blob[10:16] == b"stamp\0"
                    and gzip.decompress(blob) == p.read_bytes()
                )
                assert run(exe, ["-dc"], blob * 2)[0] == p.read_bytes() * 2
                assert sp.run(
                    [exe, "-t"], input=blob[:-2], capture_output=True
                ).returncode
