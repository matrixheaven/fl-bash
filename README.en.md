# fl-bash (`flash-sh`)

[CI](https://github.com/matrixheaven/fl-bash/actions/workflows/ci.yml) · [Releases](https://github.com/matrixheaven/fl-bash/releases) ·
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

[简体中文](./README.md) | **English**

[Build from source](#quick-start) · [2.3 migration guide](docs/ROADMAP-v2.3.md) · [Shell options](docs/SHELL-OPTIONS.md) · [2.4 completion roadmap (Chinese)](docs/ROADMAP-v2.4.md) · [2.5 completion ecosystem roadmap (Chinese)](docs/ROADMAP-v2.5.md) · [2.6 tool compatibility roadmap (Chinese)](docs/ROADMAP-v2.6.md) · [2.7 core scope, architecture and open tooling (Chinese)](docs/ROADMAP-v2.7.md) · [Roadmaps](docs/ROADMAP.md) · [Changelog](CHANGELOG.md)

A small, self-contained, **Windows-first Bash-compatible shell** (`flash-sh`) written in Rust. It supports native interactive terminals, scripts, and CLI and AI agent workloads. It requires no Git Bash, WSL, or MSYS2.

This independently maintained project is based on [LarryE135/fl-bash](https://github.com/LarryE135/fl-bash) v1.2.3. The upstream interpreter powers the `fl-bash` plugin in [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets) (DeepSeek Harness).

The source version is **2.3.0**. Interactive Windows sessions support Unicode editing, programmable Tab completion, Emacs and Vi keybindings, cooperative job control, and streaming process substitution. Run the development build at `target\release\flash-sh.exe` or use `fsh.exe` for a standalone installation. Native Windows tools now include `stat`, `install`, `rev`, line-ending filters, and path conversion. Run `fsh --doctor --json` to inspect PATH conflicts, terminal state, and optional dependencies. See the [v1.5 support notes](docs/ROADMAP-v1.0.md#v15) for Windows permissions and PowerShell script requirements, and the [v1.4 compatibility matrix](docs/ROADMAP-v1.0.md#v14) for interactive and Bash semantics.

See [2.3 migration notes](docs/ROADMAP-v2.3.md) for native PATH, text pipes, permission mapping and UTF-16 scripts. Development builds now require an external `chmod` on PATH. Run `fsh --doctor --tools` to inspect tool sources.

The 2.4 development build enables Windows syntax highlighting, history suggestions, completion menus and integration with recognized terminals by default. Local project completion is automatic. Git status, bracketed paste and background output redraw remain opt-in. Set `FSH_MODERN=off` or `FSH_MODERN=all` in `~/.fshrc` to disable or enable all editor enhancements. See the [configuration guide](docs/MODERN_TERMINAL.md) for host profiles and limits.

Build from source for **2.3.0**. Download the Windows x64 archive from [v2.0.0](https://github.com/matrixheaven/fl-bash/releases/tag/v2.0.0). Use the [installation guide](docs/RELEASE_CANDIDATE.md) to try, upgrade, or roll back the standalone `fsh.exe`. The Windows release uses MSVC x64 and leaves existing Bash entries in place.

---

## Highlights

- **Single executable**. Windows builds statically link [24 Rust dependencies](THIRD_PARTY_LICENSES.md), including gzip support.
  - The v2.0 release uses the standard MSVC x64 build (`cargo build --release --locked`) and statically links the Visual C++ runtime.
  - Nightly `build-std` size-optimized build (`BUILD_STD=1 ./build-dist.sh`): **3.12 MiB** (`3,276,800 B` in `v1.2.3`)
- **Bash-compatible subset**: incremental line-by-line parsing, pipelines, redirections, heredocs & here-strings, process substitution `<(cmd)`, command substitution `$(...)`, parameter expansion (`${var:-x}`, `${#v}`, `${v%x}`, `${v//a/b}`, `${v:1:2}`, `${v@a}`), arithmetic `$((...))`, indexed & associative arrays, functions & `local` / `readonly -f` / `export -f`, `alias` / `unalias` / `BASH_ALIASES`, `[[ ]]` with `=~`, `trap`, `set -euo pipefail`, `shopt`, `read` (peek + deferred-drain without over-reading pipes/files), `mapfile` / `readarray`, `eval`, `source`, `getopts`, `time`, and streaming `-s` stdin.
- **All-in-process built-in applets** (zero subprocess overhead for standard text/file pipelines, including in-process fast paths for `xargs` / `find -exec`):
  - Text & stream: `sed` (`regex::bytes` + iterative heap-stack backref VM, GNU `F`/`R`/`W`/`e`/`s///e`/`r /dev/stdin`/`l [WIDTH]`, `\u`/`\U`/`\l`/`\L`/`\E`, `\xHH`, chunked UTF-8 `y///`, SIMD `A,Bd`, GBK/raw-byte safe), `awk` / `gawk` (POSIX + common gawk extensions `BEGINFILE`/`ENDFILE`/`ERRNO`/`gensub`/`strtonum`/`patsplit`/`asort`/`asorti`/`PROCINFO["sorted_in"]`/`switch`/`@fn()`/`typeof`/`%n$`/`systime`/`strftime`/`mktime`/bitwise/`IGNORECASE`/dynamic `ARGV`, linear in-place string append, raw-byte / GBK safe), `grep` / `egrep` / `fgrep` (with `\1..\9` backreferences, `-P` lookahead/lookbehind, `\K`/`\Q..\E`/`\xHH` & SIMD prefiltering), `jq` (1.7 subset with `-f`/`--from-file`/`-M`/`-a`/`--raw-output0`/`--unbuffered`/`-R`/`-S`/`--indent`/`--tab`/`--args`/`--jsonargs`/`--slurpfile`/`--rawfile`, `try`/`catch`/`error`, `foreach`/`label`/`break`, destructuring `as`, regex `test`/`match`/`capture`/`sub`/`gsub`/`scan`/`splits`, path ops `path`/`paths`/`getpath`/`setpath`/`delpaths`/`walk`/`pick`, `@urid`/`trimstr`/`toboolean`/`map_values`/`IN`/`INDEX`/`JOIN`/`tostream`/`fromstream`/`input`/`inputs`, UTC date & math built-ins, streaming aggregations, and hash-indexed wide objects, 181/181 tests), `diff` (linear-space Myers, parallel `-rq`, `-u`/`-c`/`-e`/`-y`/`-W`/`-p`/`-F`/`--suppress-common-lines`/`--left-column`/`-q`/`-s`/`-r`/`-N`/`-x`/`-E`/`-Z`/`-I`), `sort` (parallel merge & min-heap streaming `-m`), `uniq`, `cut`, `tr`, `wc`, `head`, `tail` (including `-f`/`-F`), `tac`, `paste`, `comm`, `nl`, `fold`, `expand`, `join`, `split`, `od`, `shuf`, `cat`, `tee`, `seq`, `expr`, `yes`.
  - Filesystem & system: `ls`, `find`, `xargs` (Windows UTF-16 command-line length budget batching + `-P` parallel worker pool), `cp` (with `--parents`), `mv` (with `--backup`), `rm`, `mkdir`, `rmdir`, `touch`, `ln`, `readlink`, `realpath`, `basename`, `dirname`, `cygpath`, `mktemp`, `du`, `cmp`, `base64`, `md5sum`, `sha256sum`, `date` (GNU `-d` & IANA `TZ`), `sleep`, `env` (with `-C`), `printenv`, `uname`, `whoami`, `nproc`, `timeout`.
- **Windows-first ergonomics & process isolation**:
  - Automatic POSIX/Windows path bridging (`/c/x` ↔ `C:\x`, colon-separated path lists `/c/a:/d/b` → `C:\a;D:\b`, `~`, `/tmp`, `/dev/null`, `/dev/zero`, `/dev/urandom`, `/dev/stdin`/`/dev/stdout`/`/dev/stderr`), with `MSYS_NO_PATHCONV=1` / `MSYS2_ARG_CONV_EXCL` opt-out and `/bin/*` / `/usr/bin/*` fallback mapping.
  - Windows Job Object process-tree cleanup on foreground command exit, `--timeout`, Ctrl+C, or parent death to prevent orphaned grandchildren from hanging `$(...)` or pipelines. To keep detached descendants started by a foreground script (e.g. `start /b` inside a `.cmd` wrapper), set `FLASH_SH_KEEP_DESCENDANTS=1` (via parent env, `export`, or per-command `FLASH_SH_KEEP_DESCENDANTS=1 ./start.cmd`), or launch directly with Bash background syntax `cmd &`.
  - **Windows text pipes**. Current source treats CRLF as one newline in sed, awk, grep variants, field-mode cut, read, mapfile and command substitution. Use `export FLASH_SH_PIPE_TEXT=legacy` for earlier behavior or `shopt -s strict_line_endings` to preserve CR with higher priority. Files and in-place edits keep their existing rules.
  - **Windows child processes**. Native children receive Windows paths for PWD and other exported paths. Set `MSYS_NO_PATHCONV=1` to opt out. Direct .ps1 execution prefers pwsh.exe on PATH and can fall back to powershell.exe for compatible scripts. Set `FLASH_SH_PWSH` to an absolute exe path to pin the interpreter. [Migration notes in Chinese](docs/WINDOWS-INTEROP-v2.7.md)
  - Pre-warmed one-shot worker mode (`--standby`, with `FSHR` readiness handshake + `FSH1` frame protocol and stdin redirected to `NUL` / `/dev/null`) to cut repeated Windows cold-start latency while preserving full per-command OS process isolation.
  - Static fail-closed read-only & AST inspection (`--check=read-only [--json]`, `--inspect`): uses the real `flash-sh` parser without executing commands to emit read-only verdicts and structured JSON AST summaries for agent approval layers (advisory classifier only, not an OS sandbox; see [SECURITY.md](./SECURITY.md)).

---

## Performance (Windows x64)

Measured on Windows 11 x64 (Intel Core Ultra 5 125H / 24 GB RAM) using the official **`v1.2.1`** size-optimized Dist binary (`3,270,144 B`; `v1.2.2`–`v1.2.3` only add compatibility and safety fixes with identical engine performance) against `cmd.exe`, `Git Bash 5.3.9` (`-c` & `-lc`), and `PowerShell 7.6.4` (`-NoProfile`). Every workload verifies byte-for-byte output parity across shells; reproduce with [bench/readme_bench.py](./bench/readme_bench.py) and re-render charts with [bench/render_readme_charts.py](./bench/render_readme_charts.py).

### Startup Latency & Process-Tree Peak Memory

![Startup Latency & Process-Tree Peak Memory](./docs/images/bench-startup-memory-en.webp)

| Shell | Median Startup | Min | Startup Peak RAM | `grep 22 MB` Tree Peak | vs `gitbash -lc` |
|---|---:|---:|---:|---:|---:|
| **`flash-sh --standby`** | **2.3 ms** | **2.1 ms** | Pre-warmed | — | **160× faster** |
| **`flash-sh` (cold)** | **22.9 ms** | **21.8 ms** | **5.4 MB** | **7.8 MB** | **16.3× faster** |
| `cmd.exe` | 16.5 ms | 15.5 ms | 5.4 MB | — | 22.6× faster |
| `gitbash -c` | 63.1 ms | 61.6 ms | 9.0 MB | 14.4 MB | 5.9× faster |
| `pwsh -NoProfile` | 331.7 ms | 322.7 ms | 74.3 MB | 103.6 MB | 1.1× faster |
| `gitbash -lc` | 373.6 ms | 358.5 ms | 54.5 MB | 54.5 MB | 1.0× |

> Startup is the median of 21 runs (3 warmup). Memory reports Win32 `max(PeakWorkingSet, Job PeakJobMemoryUsed)` across the entire process tree, accounting for `gitbash` child processes (`grep.exe` and `/etc/profile` helpers).

### 12 Classic Single-Call Workloads (Median ms)

![12 Classic Single-Call Workloads](./docs/images/bench-12-workloads-en.webp)

| Workload | `flash-sh` | `gitbash -c` | `gitbash -lc` | `pwsh` | vs `-c` | vs `-lc` | vs `pwsh` |
|---|---:|---:|---:|---:|---:|---:|---:|
| Empty command | **22.4** | 66.6 | 376.5 | 336.2 | **3.0×** | **16.8×** | **15.0×** |
| `grep -c` 22 MB | **26.3** | 100.0 | 414.2 | 1,149.4 | **3.8×** | **15.8×** | **43.7×** |
| `wc -l` 22 MB | **28.4** | 117.6 | 430.0 | 1,613.0 | **4.2×** | **15.2×** | **56.9×** |
| CSV sum 300k rows | **31.7** | 146.4 | 455.6 | 1,100.6 | **4.6×** | **14.4×** | **34.7×** |
| Sort 100k integers | **35.4** | 143.2 | 469.2 | 2,475.4 | **4.0×** | **13.3×** | **70.0×** |
| Recursive `find` 3k files | **33.2** | 145.9 | 464.5 | 513.1 | **4.4×** | **14.0×** | **15.4×** |
| `git log` 50 commits | **86.3** | 154.7 | 478.3 | 506.0 | **1.8×** | **5.5×** | **5.9×** |
| Shell loop 10k iters | **24.0** | 102.3 | 420.0 | 376.3 | **4.3×** | **17.5×** | **15.7×** |
| `base64` 22 MB | **32.6** | 154.4 | 476.0 | 509.9 | **4.7×** | **14.6×** | **15.7×** |
| `cat` 22 MB byte count | **30.4** | 171.0 | 484.3 | 484.1 | **5.6×** | **15.9×** | **15.9×** |
| `sed` replace 300k rows | **33.9** | 333.0 | 648.8 | 3,134.8 | **9.8×** | **19.2×** | **92.6×** |
| Spawn Python child | **62.9** | 107.6 | 412.5 | 467.0 | **1.7×** | **6.6×** | **7.4×** |

> 12/12 wins across all baselines. Geometric mean speedup: **3.9×** vs `gitbash -c`, **13.3×** vs `gitbash -lc`, **23.0×** vs `pwsh`. The 22 MB file is 300k lines (`21,900,000 B`).

### High-Frequency CLI & AI Agent Workloads (Median ms)

Real-world AI agent and CLI patterns highlighting in-process applets, pipeline fusion, `find`/`xargs` in-process dispatch, chunked `while read`, streaming `awk`/`sed`, parallel `diff -rq`, and zero-dependency built-in `jq` (10/10 wins; geometric mean **19.5×** vs `gitbash -c`, **31.1×** vs `gitbash -lc`):

![High-Frequency CLI & AI Agent Workloads](./docs/images/bench-common-scenarios-en.webp)

| Workload | `flash-sh` | `gitbash -c` | `gitbash -lc` | vs `-c` | vs `-lc` |
|---|---:|---:|---:|---:|---:|
| 200× in-loop coreutils (`cat /dev/null`) | **25.6** | 8,092.7 | 9,013.2 | **316.4×** | **352.4×** |
| `while read` parse 50k CSV rows | **28.3** | 5,430.5 | 5,745.4 | **191.8×** | **202.9×** |
| `sed -E` 300k capture rewrite | **39.3** | 1,087.2 | 1,460.4 | **27.6×** | **37.1×** |
| `find` 3k files `\| xargs grep` | **106.5** | 1,791.7 | 2,136.2 | **16.8×** | **20.1×** |
| Agent mixed ops (create 30 files / grep / sort / rm) | **52.4** | 672.3 | 1,027.2 | **12.8×** | **19.6×** |
| 10-stage text pipeline (100k rows) | **35.8** | 387.6 | 704.6 | **10.8×** | **19.7×** |
| `diff -rq` recursive 1k-file trees | **65.8** | 535.5 | 841.9 | **8.1×** | **12.8×** |
| Built-in `jq` 40k NDJSON filter/project¹ | **34.1** | 253.3 | 566.0 | **7.4×** | **16.6×** |
| 5-stage log filter pipeline (300k rows) | **42.0** | 261.3 | 577.4 | **6.2×** | **13.7×** |
| `awk` 300k group-by sum & count | **36.6** | 202.3 | 519.9 | **5.5×** | **14.2×** |

> ¹ Git Bash on Windows does not bundle `jq`, so the `jq` row compares `flash-sh`'s built-in `jq` against `gitbash` + `Python 3.13 json`; PowerShell `ConvertFrom-Json` takes **2,016.7 ms** (**59×** slower).

### `--standby` Pre-Warmed One-Shot Worker Latency (Median ms)

End-to-end round-trip over the `FSHR` + `FSH1` pipe frame protocol (same per-command isolated OS process & Job Object model used by MCP and DSH `StandbyPool`):

| Task | `flash-sh --standby` (min) | `flash-sh` cold | `gitbash -c` | `gitbash -lc` | `pwsh` |
|---|---:|---:|---:|---:|---:|
| `echo hi` | **2.4** (**2.2**) | 22.8 | 64.4 | 373.6 | 448.0 |
| `grep -c` 22 MB | **5.6** (**5.4**) | 25.3 | 100.1 | 419.9 | 1,145.3 |
| `find` 3k files | **11.7** (**11.5**) | 31.9 | 149.2 | 469.5 | 518.6 |
| Built-in `jq` 40k NDJSON | **13.9** (**13.6**) | 35.6 | 249.2¹ | 565.0¹ | 2,016.7 |
| `git log` 50 commits | **65.4** (**64.5**) | 82.8 | 140.6 | 483.0 | 502.6 |

---

## Quick Start

### Build and Run `fsh.exe` (Windows x64)

Run the following in PowerShell 7 with the stable Rust Windows MSVC toolchain and Visual Studio C++ Build Tools installed.

```powershell
git clone https://github.com/matrixheaven/fl-bash.git
Set-Location fl-bash
cargo build --release --locked
Copy-Item .\target\release\flash-sh.exe .\target\release\fsh.exe
.\target\release\fsh.exe --version
.\target\release\fsh.exe -lc 'echo hello | tr a-z A-Z'
.\target\release\fsh.exe
```

These commands only write to the build directory. The separate `fsh.exe` name leaves any existing `bash.exe` in place.

### Interactive Mode

- Launch with terminal stdin and stderr for an interactive session. Use `-i` to force it and `-ic 'command'` to load configuration and run one command. `-c`, `-lc`, and scripts keep their batch startup and `BASH_ENV` behavior.
- The default configuration is `~/.fshrc`. Use `--bashrc` for `~/.bashrc`, `--rcfile FILE` for a custom file, or `--norc` to skip it. Interactive login mode (`-il`) loads the first readable user login profile, unless you pass `--noprofile`. Windows has no system-wide profile mapping.
- The Windows editor supports Unicode grapheme clusters, basic Tab completion, arrow-key history, Ctrl+R search, Ctrl+C cancellation, and Ctrl+D on an empty line. `--nolineediting` switches to system line input. Unix uses system line input.
- In the default Windows editor, Alt+B/F move to a word start/end and Alt+D cuts forward. Ctrl+W, Ctrl+U and Ctrl+K also cut. Ctrl+Y yanks the text back. Press Alt+Y immediately afterward to cycle through earlier cuts. Ctrl+_ undoes the whole yank. Each session keeps up to 32 entries in memory without using the system clipboard. Check `bind -q kill-word` or add Alt+Z with `bind '"\M-z": kill-word'`.
- On Windows, `clear` and `cls` clear the screen and request scrollback erasure. Use `clear -x` to keep scrollback or Ctrl+L to redraw the current input on a clean screen.
- Configure `PS1`, `PS2`, and `PROMPT_COMMAND` in your startup file. History defaults to `~/.fsh_history`. Start a command with a space to skip recording it or set `HISTFILE=` to disable persistence. Text entered at `read -s` is hidden and stays out of history.
- On exit, explicit deletions from `history -d` or `history -c` also apply to an unchanged history file. Set `shopt -s histappend` in `.fshrc` for the 2.0.0 append policy. Use `shopt -s cmdhist lithist` to keep multiline commands with their original line breaks.
- Enable interactive directory shortcuts and unique corrections with `shopt -s autocd cdspell`. On Windows, use `shopt -s dirspell direxpand` to correct and expand directory prefixes on Tab. Use `shopt -u checkwinsize` to preserve manual `LINES` and `COLUMNS`.
- Query implementation support with `help --support shopt execfail` or `help --support set errexit`. Enable `shopt -s checkjobs` for a warning before leaving active jobs. See the [option inventory and migration notes](docs/SHELL-OPTIONS.md) (Chinese).
- Add a command with `history -s echo hello` or delete entry 2 with `history -d 2`. Run `history -a; history -n` in each window to append local commands and import new ones. `-r` imports the whole file and may repeat entries. `-w` overwrites the file with the current list, discarding unseen changes. On Windows, repeat Ctrl+R to search older matches. Ctrl+G or Esc restores the draft and cursor.
- **Windows command change** — `fc` now invokes the history builtin. Compare files with `fc.exe a.txt b.txt` or disable the builtin for the session with `enable -n fc`. Restore it with `enable fc`. Use `fc -l` for the last 16 entries, `fc -s old=new -1` to immediately replay the previous command with substitutions, or `fc -e 'code --wait' -1` to edit and run it. The default editor comes from `FCEDIT`, then `EDITOR`, then `vi`. Use an editor that waits for completion. Failed edits and missing, empty or unchanged drafts cancel execution.
- History expansion is off by default. Run `set -H` for subsequent interactive input. Use `!!` for the previous command, `!$` for its last word, `!git` for the latest command starting with `git`, and `!git:p` to preview it. Single quotes and backslashes protect literal bangs. Double quotes allow expansion. Disable it with `set +H`. Scripts, `-c` and `read` input bypass expansion.
- Use `shopt -s histverify` to review expanded text in the Windows editor. Press Enter to confirm or Ctrl+C to cancel. Bracketed pastes expand only on submission. System line input supports preview only.

See the [v1.3 verification record](./docs/ROADMAP-v1.0.md#v13-acceptance) for test commands and terminal coverage. The [v1.4 compatibility matrix](./docs/ROADMAP-v1.0.md#v14) describes supported Readline bindings, programmable completion and job control, including Windows limitations.

### Upstream Prebuilt Binaries (Windows x64)

[Upstream releases](https://github.com/LarryE135/fl-bash/releases) provide `flash-sh.exe`, Windows x64 archives, and the MCP package. Build from this repository to use its fixes. Verify upstream binary downloads against `SHA256SUMS.txt`.

For MCP clients, download the upstream `fl-bash-mcp-1.2.3-win32-x64.zip` and follow the included README. MCP requires Node.js 22.15+. The standalone interpreter runs on its own.

```powershell
.\flash-sh.exe --version
.\flash-sh.exe -c 'echo "hello from $(uname -s)" | tr a-z A-Z'
.\flash-sh.exe --timeout 5 -c 'seq 1 5 | awk "{s+=\$1} END{print s}"'
.\flash-sh.exe --check=read-only --json -c 'git status && grep -rn foo src | head -n 20'
```

### Use Inside DeepSeek Harness (DSH)

The DSH plugin wrapper (`fl-bash`, including the command approval classifier, `StandbyPool`, and output spill management) is maintained and distributed in [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets) (`plugins/flash-sh/`).

---

## Building from Source

### Standard Build (Stable Rust)

```bash
# Native host build
cargo build --release --locked

# Windows x64 GNU build (~3.3 MB)
cargo build --release --locked --target x86_64-pc-windows-gnu
```

### Size-Optimized Release Build (Nightly + `rust-src`, ~3.12 MiB)

```bash
# Requires: rustup toolchain install nightly-x86_64-pc-windows-gnu --component rust-src
BUILD_STD=1 ./build-dist.sh x86_64-pc-windows-gnu
```

See [build-dist.sh](./build-dist.sh) and [env.sh.example](./env.sh.example) for cross-compilation flags and path-remapping (`--remap-path-prefix`) options that strip host paths from the final binary.

---

## Testing

This repository fixes destination collisions in multi-source `cp`, `mv`, and `ln`, writes through hard-linked backup paths, and related Windows path handling. Multi-file `sed -i` now stops processing files when it executes `q`. Regression tests cover trailing dots and spaces in filenames and paths containing a missing directory before `..`.

Fix commit `4b13fa0` passed Windows and Linux CI. Local Windows x64 testing passed 164 Rust tests, 30 Windows-specific tests, and 35 process-tree tests. The comparison with Git Bash 5.3.20 matched 479 of 490 cases.

See the [edge-case suite](tests/compat-edge/README.md) for differential tests of script files, `-c`, CLI flags, and the one-shot standby protocol. See [docs/compat/README.md](docs/compat/README.md) for the upstream v1.2.3 baseline and cross-device testing guide.

```bash
# Rust unit & regression tests
cargo test --release --locked

# Built-in jq test suite (181 cases)
python tests/jq/run.py target/release/flash-sh

# Windows-specific tests (path conversion, PATHEXT, Job Object kill tree)
python tests/windows/wintest.py target/release/flash-sh.exe

# Linux process-isolation & timeout tests
bash tests/process/run.sh ./target/release/flash-sh

# Bash conformance suite (vs bash / Git Bash)
python tests/conformance/run.py target/release/flash-sh --ref /bin/bash

# Full Windows differential suite & benchmarks (PowerShell 5.1 / 7)
pwsh -File winsuite/run.ps1 -FlashSh target/release/flash-sh.exe -NoBench
```

---

## Directory Layout

- `src/` — Rust shell engine (`shell.rs`, `parser.rs`, `ast.rs`, `check.rs`, `expand.rs`, `pattern.rs`, `builtins.rs`, `arith.rs`, `path.rs`, `proc.rs`, `proc/win_spawn.rs`, `fast.rs`, `jobs.rs`, `timeout.rs`, `umask.rs`, `main.rs`, `tests.rs`) and in-process built-in applets (`src/applets/`)
- `tests/` — conformance, `jq`, Windows, `awk`, arithmetic, process-tree, and `read`-fuzz test suites
- `winsuite/` & `winsuite-src/` — Windows differential test corpus and benchmark runner
- `bench/` — benchmark suites, chart renderer, and binary-size profiling scripts (`readme_bench.py`, `render_readme_charts.py`, `dir_enum_bench.py`, `size_by_crate.py`)
- `docs/` — architecture notes, compatibility baselines (`docs/compat/`), and README benchmark charts (`docs/images/`)
- `.github/workflows/ci.yml` — Linux & Windows CI build and test matrix

---

## License & Third-Party Notices

- `flash-sh` is licensed under the [MIT License](./LICENSE).
- See [NOTICE](./NOTICE), [THIRD_PARTY_LICENSES.md](./THIRD_PARTY_LICENSES.md), and [THIRD_PARTY_LICENSE_TEXTS.txt](./THIRD_PARTY_LICENSE_TEXTS.txt) for the 24 third-party crates linked in the Windows x64 binary and their licenses. `Cargo.lock` lists 25 third-party crates including Unix-only `libc`.
- See [SECURITY.md](./SECURITY.md) for the process-isolation model and vulnerability reporting, and [CHANGELOG.md](./CHANGELOG.md) for release history.
