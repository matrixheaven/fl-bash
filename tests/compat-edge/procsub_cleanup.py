"""Run process substitutions in a private temp directory and check its contents."""

from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile
import time


def main():
    exe = str(Path(sys.argv[1]).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="fsh-procsub-") as directory:
        work = Path(directory)
        scratch = work / "temp"
        scratch.mkdir()
        sentinel = scratch / "flash-sh-sentinel.ps"
        sentinel.write_bytes(b"keep")
        env = dict(os.environ, TMPDIR=str(scratch), TEMP=str(scratch), TMP=str(scratch))
        for key in ("BASH_ENV", "FLASH_SH_NO_INPROC"):
            env.pop(key, None)
        python = shlex.quote(Path(sys.executable).as_posix())

        def check_clean():
            assert set(scratch.iterdir()) == {sentinel}, list(scratch.iterdir())
            assert sentinel.read_bytes() == b"keep"

        def run(script, *options):
            return subprocess.run([exe, *options, "-c", script], cwd=work, env=env,
                                  capture_output=True, timeout=6)

        nested = run(f"""{python} -c 'import sys; print(open(sys.argv[1]).read().strip())' <(cat <(echo nested))""")
        assert (nested.returncode, nested.stdout.strip()) == (0, b"nested"), nested
        check_clean()
        file_reader = f"{python} -c 'import sys; print(open(sys.argv[1]).readline())'"
        timed = run(f"{file_reader} <(echo first; sleep 1; echo last)", "--timeout", "0.4")
        assert timed.returncode == 124, timed
        check_clean()
        output = run('writer() { printf data > "$1"; sleep 2; }; writer >(cat > consumer-ran)',
                     "--timeout", "0.4")
        assert output.returncode == 124, output
        assert not (work / "consumer-ran").exists()
        check_clean()

        with ThreadPoolExecutor(max_workers=2) as pool:
            running = pool.submit(run, f"{file_reader} <(echo first; sleep 2)", "--timeout", "0.4")
            peer = pool.submit(run, "cat <(sleep 0.7; echo peer)")
            assert running.result().returncode == 124
            result = peer.result()
            assert (result.returncode, result.stdout) == (0, b"peer\n"), result
        check_clean()

        if os.name != "nt":
            with subprocess.Popen([exe, "-c", "cat <(echo ready > marker; sleep 5)"],
                                  cwd=work, env=env, stdin=subprocess.DEVNULL) as process:
                try:
                    until = time.monotonic() + 3
                    while not (work / "marker").exists():
                        if time.monotonic() >= until or process.poll() is not None:
                            raise AssertionError("process substitution did not start")
                        time.sleep(0.01)
                    process.send_signal(signal.SIGINT)
                    assert process.wait(timeout=3) == 130
                finally:
                    if process.poll() is None:
                        process.kill()
            check_clean()
    print("process substitution temp cleanup passed")


if __name__ == "__main__":
    main()
