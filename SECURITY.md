# Security Policy

## Scope & Execution Boundary

`flash-sh` runs scripts and interactive sessions with the permissions of the invoking user. Use an OS sandbox when a workload needs confinement.

Built-in safety mechanisms provided by `flash-sh`:
- **Process-tree cleanup (Windows Job Objects / Unix process groups)**: `--timeout`, Ctrl+C, or parent process termination cleans up the entire child/grandchild process tree so timed-out commands do not leave orphaned background processes.
- **Per-command OS process isolation in `--standby` mode**: each `--standby` worker handles at most **one** command (`FSHR` handshake → single `FSH1` frame) and exits immediately upon completion; command stdin is redirected to `NUL` / `/dev/null` so executed scripts cannot read from the control pipe.
- **Static, fail-closed read-only & AST inspection (`--check=read-only [--json]`, `--inspect`)**: parses a script with `flash-sh`'s own parser **without executing anything** (skipping `BASH_ENV` and all side effects) and fails closed on output redirections, dynamic expansions (`$`/`$(...)`/`<(...)`/`~`), subshells, assignments, loops, and any command/flag outside the static read-only allowlist. This is an **advisory static classifier** for upper-layer guards/approvers to avoid parser drift — it is **not** an OS sandbox and intentionally does not provide runtime `--mode workspace-write` confinement (which belongs in OS-level sandboxing).
- **Candidate integrity**. CI records SHA-256 for the tested executables and packaged files. Obtain checksums from a trusted run or maintainer. The Windows candidate statically links the Visual C++ runtime and records its Windows system DLL imports in the manifest.

Command approval classification (`approval: "sandboxed"` fail-closed rules, workspace boundary checks, and host tool integration) lives in the JS plugin layer at [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets/blob/main/SECURITY.md).

## Completion packages

Tab and startup never download rules. Explicit package downloads use the system curl and a fixed HTTPS host list. Official snapshots require the embedded Ed25519 key. Builds without a configured key reject refresh. Community assets require an independently verified SHA-256 digest. Treat offline locks as trusted inputs and protect the local store like your shell configuration. See the [v1 format and key rotation procedure](completions/PACKAGES.md).

## Reporting a Vulnerability

If you discover a security issue in `flash-sh` (such as Job Object escape, `--standby` frame parsing / stdin leakage, memory safety bugs, or parser/applet denial-of-service):

1. Please avoid disclosing exploit details publicly before a fix is available.
2. Report privately via GitHub Security Advisories on this repository (`Security` → `Report a vulnerability`), or open a minimal issue requesting a private channel if advisories are unavailable.
3. Include the `flash-sh --version` output, OS/architecture, minimal reproduction command, and expected vs. actual behavior.
