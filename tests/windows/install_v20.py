"""Verify real installer transactions in a sandbox without editing user settings."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import time

from native_v15 import lock_file


INSTALLER = Path(__file__).resolve().parents[2] / "install.ps1"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def exercise(exe, previous, directory, pwsh):
    root = directory / "isolated 中文 profile"
    root.mkdir()
    bindir = root / "Programs/fl-bash"
    live = bindir / "fsh.exe"
    alias = bindir / "compat/bash.exe"
    fragment = root / "Microsoft/Windows Terminal/Fragments/fl-bash-managed/fl-bash.json"
    prefs = root / "Microsoft/Windows Terminal/settings.json"
    prefs.parent.mkdir(parents=True)
    prefs.write_bytes(b'{"profiles":{"defaults":{"font":{"size":15}}}}')
    settings = prefs.read_bytes()
    rcfile = root / ".fshrc"
    rcfile.write_bytes(b"alias example='echo kept'\n")
    history = root / ".fsh_history"
    history.write_bytes(b"echo kept\n")
    path = root / "user-path.txt"
    private_bin = root / "system-bin"
    private_bin.mkdir()
    original_path = r"%FSH_INSTALL_TEST_BIN%;;C:\Custom Tools;"
    path.write_text(original_path, encoding="utf-8")
    env = dict(os.environ, PATH=str(private_bin), HOME=str(root), FSH_INSTALL_TEST_BIN=str(private_bin))
    base = [str(pwsh), "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
            "-File", str(INSTALLER), "-SandboxRoot", str(root)]
    results = {}

    def call(action, *flags, expect=True):
        result = subprocess.run([*base, "-Action", action, *flags], env=env, cwd=root,
                                capture_output=True, encoding="utf-8", errors="replace", timeout=45)
        assert (result.returncode == 0) == expect, (result.args, result.returncode, result.stdout, result.stderr)
        return result.stdout + result.stderr

    def install(source, *flags, expect=True):
        return call("Install", "-Executable", str(source), "-Sha256", digest(source), *flags, expect=expect)

    def interrupted(at):
        ready = root / "install-pause.txt"
        ready.unlink(missing_ok=True)
        with subprocess.Popen([*base, "-Executable", str(exe), "-Sha256", digest(exe), "-TestPause", at],
                              cwd=root, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
            end = time.monotonic() + 15
            try:
                while not ready.exists() and child.poll() is None and time.monotonic() < end:
                    time.sleep(0.025)
                assert ready.exists() and ready.read_text() == at and child.poll() is None
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=8)

    install(previous, "-AddToPath", "-TerminalProfile")
    install(previous, "-AddToPath", "-TerminalProfile")
    assert digest(live) == digest(previous)
    assert path.read_text() == original_path + ";" + str(bindir), (path.read_text(), original_path, str(bindir))
    assert json.loads(fragment.read_text())["profiles"][0]["commandline"] == f'"{live}"'
    assert prefs.read_bytes() == settings and not alias.exists()
    assert "No previous verified" in call("Rollback", expect=False)
    results["idempotent_install"] = True

    # Conflict detection only reads PATH and never overwrites the existing executable.
    git = root / "Git" / "bin"
    git.mkdir(parents=True)
    reserved = git / "bash.exe"
    shutil.copyfile(previous, reserved)
    env["PATH"] += os.pathsep + str(git)
    assert "Existing bash.exe" in install(exe, "-EnableBash", expect=False)
    assert not alias.exists() and digest(reserved) == digest(previous) == digest(live)
    env["PATH"] = env["PATH"].split(os.pathsep)[0]
    install(previous, "-EnableBash")
    assert digest(alias) == digest(previous)
    results["bash_conflict_and_opt_in"] = True

    assert "SHA-256 verification failed" in call("Install", "-Executable", str(exe),
                                                 "-Sha256", "0" * 64, expect=False)
    release = lock_file(live)
    try:
        install(exe, expect=False)
        assert digest(live) == digest(previous) == digest(alias)
    finally:
        release()
    results["checksum_and_locked_executable"] = True

    interrupted("BeforeReplace")
    assert digest(live) == digest(previous)
    interrupted("AfterReplace")
    assert digest(live) == digest(exe) and digest(alias) == digest(previous)
    assert "Recovered" in install(exe)
    assert digest(live) == digest(alias) == digest(exe)
    assert (subprocess.check_output([str(live), "--version"], timeout=10)
            == subprocess.check_output([str(exe), "--version"], timeout=10))
    call("Rollback")
    assert digest(live) == digest(alias) == digest(previous)
    assert (subprocess.check_output([str(live), "--version"], timeout=10)
            == subprocess.check_output([str(previous), "--version"], timeout=10))
    results["interruption_and_rollback"] = True

    path.write_text(path.read_text() + r";D:\Added Later", encoding="utf-8")
    fragment.write_bytes(b'{"profiles":[{"name":"Local changes"}]}\n')
    edited = fragment.read_bytes()
    call("Uninstall")
    call("Uninstall")
    assert not live.exists() and not alias.exists()
    assert not list((bindir / ".installer").glob("*.exe"))
    assert not list((bindir / ".installer").glob("*.tmp"))
    assert path.read_text() == original_path + r";D:\Added Later"
    assert fragment.read_bytes() == edited and prefs.read_bytes() == settings
    assert rcfile.read_bytes() == b"alias example='echo kept'\n"
    assert history.read_bytes() == b"echo kept\n"
    results["uninstall_preserves_user_edits"] = True

    path.write_text(str(bindir), encoding="utf-8")
    shutil.copyfile(previous, live)
    assert "Unmanaged or modified" in install(exe, expect=False)
    fragment.unlink()
    install(exe, "-AdoptExistingSha256", digest(previous), "-AddToPath", "-TerminalProfile")
    call("Rollback")
    assert digest(live) == digest(previous)
    call("Uninstall")
    assert not live.exists() and not fragment.exists()
    assert path.read_text() == str(bindir)
    results["explicit_adoption_and_preexisting_path"] = True
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("flash", type=Path)
    parser.add_argument("--previous", type=Path, help="previous release, otherwise use a distinct fixture")
    parser.add_argument("--json", type=Path)
    args = parser.parse_args()
    exe = args.flash.resolve(strict=True)
    pwsh = Path(shutil.which("pwsh.exe")).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="fsh-installer-") as directory:
        if args.previous:
            previous = args.previous.resolve(strict=True)
        else:
            # CI has no unverified download dependency. A PE overlay keeps the program executable.
            previous = Path(directory) / "previous-fixture.exe"
            previous.write_bytes(exe.read_bytes() + b"\nprevious installer test fixture\n")
        # Hosted Windows TEMP can use an 8.3 user directory. The installer
        # resolves it to the long name before registering the PATH entry.
        results = exercise(exe, previous, Path(directory).resolve(strict=True), pwsh)
        report = dict(sha256=digest(exe), previous_sha256=digest(previous),
                      real_previous_version=args.previous is not None, windows=platform.platform(), **results)
    print(json.dumps(report, indent=2))
    if args.json:
        args.json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
