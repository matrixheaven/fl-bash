"""Stage and independently verify release candidate payloads."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tomllib


ROOT = Path(__file__).resolve().parents[2]
DOCS = ("LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md", "THIRD_PARTY_LICENSE_TEXTS.txt",
        "CHANGELOG.md", "README.md", "README.en.md", "SECURITY.md", "docs/RELEASE_CANDIDATE.md",
        "docs/compat/remaining-diffs.md", "docs/MODERN_TERMINAL.md", "docs/ROADMAP.md",
        "docs/ROADMAP-v1.0.md", "docs/ROADMAP-v2.0.md", "docs/ROADMAP-v2.1.md",
        "docs/ROADMAP-v2.2.md", "docs/ROADMAP-v2.3.md", "docs/ROADMAP-v2.4.md",
        "docs/SHELL-OPTIONS.md")
TARGETS = {"x86_64-pc-windows-msvc": "fsh.exe", "x86_64-unknown-linux-gnu": "flash-sh"}


def check_output(argv):
    return subprocess.check_output(argv, cwd=ROOT, text=True, timeout=20,
                                   stderr=subprocess.STDOUT).strip()


def info(file):
    return dict(bytes=file.stat().st_size, sha256=hashlib.sha256(file.read_bytes()).hexdigest())


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def verify(directory):
    manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"))
    relative = sorted(p.relative_to(directory).as_posix() for p in directory.rglob("*") if p.is_file())
    require(relative == sorted([*manifest["files"], "manifest.json"]), "Candidate file list changed")
    for name, expected in manifest["files"].items():
        observed = info(directory / name)
        require(observed == expected, f"Candidate file changed ({name}): {observed}, expected {expected}")
    print(json.dumps({"target": manifest["target"], "commit": manifest["commit"],
                      "version": manifest["version"], "binary": manifest["files"][manifest["binary"]]}))


def stage(args):
    executable = args.from_binary.resolve(strict=True)
    directory = args.directory.resolve()
    directory.mkdir(parents=True, exist_ok=True)
    require(not any(directory.iterdir()), f"Choose an empty candidate directory: {directory}")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    windows = args.target.endswith("-msvc")
    name = TARGETS[args.target]
    binary = directory / name
    shutil.copy2(executable, binary)
    version_line = check_output([str(binary), "--version"])
    require(version_line.split()[:2] == ["flash-sh", version], f"Incorrect candidate version: {version_line}")
    if windows:
        if not args.dumpbin:
            raise SystemExit("Windows candidate audit requires --dumpbin.")
        imports = check_output([str(args.dumpbin.resolve(strict=True)), "/dependents", str(binary)])
        dependencies = sorted(set(re.findall(r"^\s+([\w.-]+\.dll)\s*$", imports, re.M | re.I)), key=str.lower)
        require(dependencies, f"No PE imports found in dumpbin output: {imports}")
        system_dlls = {"bcrypt.dll", "bcryptprimitives.dll", "kernel32.dll", "ntdll.dll", "advapi32.dll",
                       "userenv.dll", "ws2_32.dll", "kernelbase.dll", "ucrtbase.dll", "ole32.dll",
                       "shell32.dll", "user32.dll"}
        extra = [dll for dll in dependencies
                 if dll.lower() not in system_dlls and not dll.lower().startswith("api-ms-win-")]
        require(not extra, f"Unexpected runtime DLLs: {extra}")
    else:
        dependencies = check_output(["ldd", str(binary)]).splitlines()
        require(dependencies and not any("not found" in line for line in dependencies),
                f"Unresolved ELF dependencies: {dependencies}")
    for name in DOCS + (("install.ps1",) if windows else ()):
        target = directory / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / name, target)
    files = sorted(p.relative_to(directory).as_posix() for p in directory.rglob("*") if p.is_file())
    manifest = dict(schema=1, target=args.target, commit=check_output(["git", "rev-parse", "HEAD"]),
                    clean_source=not bool(check_output(["git", "status", "--porcelain"])),
                    rustc=check_output(["rustc", "-vV"]), host=platform.platform(), version=version,
                    version_line=version_line, binary=binary.name, dependencies=dependencies,
                    files={file: info(directory / file) for file in files})
    (directory / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    verify(directory)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--from-binary", type=Path)
    parser.add_argument("--target", choices=TARGETS)
    parser.add_argument("--dumpbin", type=Path)
    args = parser.parse_args()
    if args.from_binary:
        if not args.target:
            parser.error("--from-binary requires --target")
        stage(args)
    else:
        verify(args.directory)


if __name__ == "__main__":
    main()
