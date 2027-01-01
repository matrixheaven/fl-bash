"""S81–84. Exercise project queries through the Windows editor and real argv."""
import _winapi as win
import ctypes as ct
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from conpty import Console
from job_control import sentinel, signalled
from interactive_v16 import environment, prompt, send

exe = str(Path(sys.argv[1]).resolve())
here = Path(__file__).resolve().parent


def counters(c):
    times = [ct.c_ulonglong() for _ in range(4)]
    handle = ct.c_void_p(int(c.process))
    handles = ct.c_ulong()
    assert ct.windll.kernel32.GetProcessTimes(handle, *(ct.byref(t) for t in times))
    assert ct.windll.kernel32.GetProcessHandleCount(handle, ct.byref(handles))
    return (times[2].value + times[3].value) / 10000, handles.value


def test(root):
    subprocess.run(["git", "init", "-q", "-b", "main"], cwd=root, check=True)
    subprocess.run(["rustc", here / "argv_v15.rs", "-o", root / "git.exe"], cwd=root, check=True)
    for name in ("npm", "cargo", "pnpm"):
        shutil.copyfile(root / "git.exe", root / (name + ".exe"))
    real_git = shutil.which("git")
    for args in [["-c", "user.email=test@example.invalid", "-c", "user.name=test", "commit",
                  "--allow-empty", "-qm", "init"], ["branch", "feature-real"],
                 ["update-ref", "refs/remotes/origin/feature-origin", "HEAD"]]:
        subprocess.run([real_git, *args], check=True, cwd=root)
    tool = root / "provider.exe"
    subprocess.run(["rustc", here.parent / "completions/provider.rs", "-o", tool], cwd=root, check=True)
    package = root / "package.json"
    (root / "Cargo.toml").write_text('[[bin]]\nname = "example"\n')
    mode = root / "mode"
    for menu in (False, True):
        env = environment(root, "menu" if menu else "off")
        env.update(PATH=str(root), PATHEXT=".EXE")
        subprocess.run([exe, "--completions", "provider", "enable", "git", "--exe", tool],
                       env=env, cwd=root, check=True)
        with Console.open([exe, "--noprofile"], root, env, columns=130) as c:
            prompt(c)

            def execute(expected):
                send(c, " >chosen; echo DONE")
                c.expect(rb"\r?\nDONE\r?\n", plain=True)
                prompt(c)
                actual = [bytes.fromhex(s).decode() for s in (root / "chosen").read_text().splitlines()[1:]]
                assert expected == actual, (expected, actual, c.raw_output()[-500:])

            def finish(label):
                if not menu:
                    time.sleep(.18)
                    c.keys(b"\t")
                c.expect(label.encode(), plain=True)
                if menu:
                    c.keys(b"\r")

            if menu:
                package.write_text('{"scripts":{"build":"noop","预览 页面":"noop","发布":"noop"}}',
                                   encoding="utf8")
                c.keys(b"npm run \t")
                c.expect(b"build", plain=True)
                c.keys("预".encode())
                c.expect("> 预览".encode(), plain=True)
                c.keys(b"\r")
                execute(["run", "预览 页面"])

            for name in ("汉", "字"):
                package.write_text('{"scripts":{"build:' + name + ' A":"never execute"}}', encoding="utf8")
                c.keys(b"npm run build:\t")
                finish(name)
                execute(["run", "build:" + name + " A"])
            c.keys(b"cargo run --bin ex\t")
            finish("ample")
            execute(["run", "--bin", "example"])
            c.keys(b"pnpm run bu\t")
            time.sleep(.2)
            if menu:
                c.keys(b"\x1b")
            execute(["run", "bu"])
            if menu:
                package.write_text('{"scripts":{"bar":"","baz":""}}')
                c.keys(b"npm run b\t")
                c.expect(b"baz", plain=True)
                package.write_text('{"scripts":{"baa":"","bar":"","baz":""}}')
                c.keys(b"\t")
                c.expect(b"baa", plain=True)
                # The new alphabetical first entry must follow both survivors.
                c.keys(b"\x1b[B")
                c.expect(b"> baa", plain=True)
                c.keys(b"\x1b[A")
                c.expect(b"> baz", plain=True)
                c.keys(b"\r")
                execute(["run", "baz"])
            (root / "folder").mkdir(exist_ok=True)
            (root / "folder/subfile").touch()
            c.keys(b"git -C folder checkout -- sub\t")
            c.expect(b"file", plain=True)
            execute(["-C", "folder", "checkout", "--", "subfile"])
            def trust(path):
                subprocess.run([exe, "--completions", "provider", "enable", "git", "--exe", path],
                               env=env, cwd=root, check=True, capture_output=True)

            trust(real_git)
            tracked = root / "tracked 甲.txt"
            tracked.write_text("old")
            subprocess.run([real_git, "add", "--", tracked.name], cwd=root, check=True)
            tracked.write_text("modified")
            c.keys(b"git add trac\t")
            finish("甲.txt")
            execute(["add", tracked.name])
            package.write_text('{"dependencies":{"@org/sample":"1"}}')
            c.keys(b"npm uninstall @or\t")
            finish("sample")
            execute(["uninstall", "@org/sample"])
            c.keys(b"git -C folder checkout fe\t")
            finish("ature-real")
            execute(["-C", "folder", "checkout", "feature-real"])
            c.keys(b"git push origin HEAD:fe\t")
            finish("ature-origin")
            execute(["push", "origin", "HEAD:feature-origin"])
            trust(tool)
            mode.write_text("feature")
            c.keys(b"git switch fe\t")
            finish("ature")
            execute(["switch", "feature"])
            mode.write_text("feline")
            c.keys(b"git switch fe\t")
            c.expect(b"ature", plain=True)
            if menu:
                c.keys(b"\r")
            c.keys(b"\x1f")
            execute(["switch", "fe"])
            time.sleep(2.05)
            c.keys(b"git switch fe\t")
            finish("line")
            execute(["switch", "feline"])

            mode.write_text("slow")
            before = counters(c)
            child = root / "child"
            cancellation_ms = []
            for key in (b"x", b"\x02", b"\x1b", b"\x03"):
                child.unlink(missing_ok=True)
                c.keys(b"git checkout f\t")
                end = time.monotonic() + 2
                while not (child.exists() and child.stat().st_size) and time.monotonic() < end:
                    time.sleep(.005)
                # Observe both ends of the provider tree by stable handles,
                # including processes that exit between polling intervals.
                handles = []
                try:
                    for path in (root / "called", child):
                        handles.append(win.OpenProcess(0x100000, False, int(path.read_text())))
                    assert not any(signalled(handle) for handle in handles)
                    started = time.perf_counter()
                    c.keys(key)
                    for handle in handles:
                        left = max(0, int((started + 1 - time.perf_counter()) * 1000))
                        assert signalled(handle, left), ("provider leaked", key)
                    cancellation_ms.append(round((time.perf_counter() - started) * 1000, 3))
                finally:
                    for handle in handles:
                        win.CloseHandle(handle)
                if key != b"\x03":
                    c.interrupt()
                prompt(c)
            print("cancel tree ms", env["FSH_MODERN"], cancellation_ms)
            c.keys(b"git checkout f" + b"\tx" * 40)
            c.keys(b"RESPONSIVE")
            c.expect(b"RESPONSIVE", seconds=1, plain=True)
            c.interrupt()
            prompt(c)
            time.sleep(.25)
            cpu, _ = counters(c)
            time.sleep(.8)
            after, handles = counters(c)
            assert handles <= before[1] + 5 and after - cpu < 100, (before, cpu, after, handles)
            assert not (root / "leaked").exists()
            send(c, "exit 0")
            assert c.exit_code() == 0
            print("project editor OK", env["FSH_MODERN"], "idle CPU ms", after - cpu,
                  "handle delta", handles - before[1])
        (root / "called").unlink(missing_ok=True)
        with Console.open([exe, "--norc"], root, env) as c:
            prompt(c)
            c.keys(b"git checkout f\t")
            time.sleep(.35)
            assert not (root / "called").exists()
            c.interrupt()
            prompt(c)
            send(c, "exit 0")
            assert c.exit_code() == 0


with tempfile.TemporaryDirectory() as tmp, sentinel():
    test(Path(tmp))
