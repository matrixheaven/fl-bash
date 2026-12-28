"""Process substitution must deliver data before the producer finishes."""

import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile


def main():
    fsh = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="fsh-stream-") as directory:
        cwd = Path(directory)
        env = dict(os.environ, TMPDIR=directory, TEMP=directory, TMP=directory)

        def run(script, stdout=b""):
            result = subprocess.run([fsh, "--timeout", "6", "-c", "set -e\n" + script],
                                    cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=10)
            assert (result.returncode, result.stdout, result.stderr) == (0, stdout, b""), result
            assert not list(cwd.glob("*.ps")), list(cwd.iterdir())

        for operand in ["<(producer)", "< <(producer)"]:
            run(f"""
                producer() {{
                    printf 'first\n'
                    until test -e received; do sleep 0.01; done
                    : > finished
                }}
                head -n 1 {operand} > result
                test ! -e finished
                : > received
                wait "$!"
                test -e finished
                cat result
                rm received finished
            """, b"first\n")

        run(r"""
            feed() {
                echo first
                until test -e received; do sleep 0.01; done
                echo last
            }
            consume() {
                IFS= read -r first
                [[ $first == first ]]
                : > received
                IFS= read -r last
                [[ $last == last ]]
                ! IFS= read -r extra
                exit 17
            }
            feed | { tee >(consume) >(cat > second) >/dev/null; wait "$!" ; }
            cat second
            rm received
        """, b"first\nlast\n")

        run(r"""
            exec 4> >(cat > persisted; exit 17)
            exec 5>&4
            p=$!
            printf 'first\n' >&4
            exec 4>&-
            printf 'last\n' >&5
            exec 5>&-
            if wait "$p"; then exit 91; else [[ $? == 17 ]]; fi
            cat persisted
        """, b"first\nlast\n")
        run("head -n 1 <(yes x)", b"x\n")
        run("head -n 1 <(echo immediate; sleep 30)", b"immediate\n")
        run("head -n 1 < <(echo immediate; sleep 30)", b"immediate\n")
        run(r"""
            set +e
            yes x | tee >(exit 0) >/dev/null
            [[ $? == 141 ]]
        """)
        python = shlex.quote(Path(sys.executable).as_posix())
        run(f"""{python} -c 'import sys; f=open(sys.argv[1], "rb"); f.seek(-2, 2); sys.stdout.buffer.write(f.read(1)+bytes([10]))' <(echo xy)""", b"y\n")
    print("Streaming inputs and outputs, EOF, early close and seekable fallback passed.")


if __name__ == "__main__":
    main()
