# fsh

[CI](https://github.com/matrixheaven/fsh/actions/workflows/ci.yml) · [Releases](https://github.com/matrixheaven/fsh/releases) ·
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

[简体中文](./README.md) | **English**

A Windows-first Bash-compatible shell in Rust for interactive sessions, scripts, CLI use and one-shot standby requests. The shell runs as a single file. Choose among 111 external commands on Windows (71 selected by default), including optional [rsync](docs/SETUP.md), or put your own awk or jq first on PATH.

| What you need | Version and documentation |
|---|---|
| Earlier source tag | [v2.0.0](https://github.com/matrixheaven/fsh/tree/v2.0.0) uses the [original layout](docs/RELEASE_CANDIDATE.md) |
| Current source | Build and install fsh and fsh-tools `2.8.0` locally. This version has no GitHub release yet. [Setup, tool selection and removal](docs/SETUP.md) · [Migration and rollback](docs/PRODUCT-v2.7.md) |
| Development milestones | [Roadmap 2.8](docs/ROADMAP-v2.8.md) · [2.7 progress](docs/ROADMAP-v2.7.md) · [Previous plans](docs/ROADMAP.md) · [Changelog](CHANGELOG.md) |
| Commands and completion | [fsh-tools](https://github.com/matrixheaven/fsh-tools) provides executables. The shell ships [built-in rules](completions/README.md). The independent [catalog-2](https://github.com/matrixheaven/fsh-completions) offers 200 optional rule packages |

Check what actually runs in PowerShell. Several builds can share the same version number.

~~~powershell
Get-Command fsh -All | Select-Object Source, Version
fsh --version
fsh -c 'type -a awk jq gzip'
fsh --doctor --find awk jq gzip
~~~

## Quick Start

The shell and optional tools install separately. To build just the shell with Rust, run the following commands.

~~~powershell
cargo build --locked --release
Copy-Item target/release/flash-sh.exe target/release/fsh.exe
./target/release/fsh.exe -c 'echo hello'
~~~

### Windows setup

With a full clone of this repository, clone fsh-tools next to it. Run `pwsh -File packaging/build-setup.ps1` with Python 3.10+, NSIS 3 and the .NET Framework 4.x compiler installed. Run target/release/setup.exe. Choose all commands (default), individual commands, or only the shell. Remove it from Installed apps or run uninstall.exe in the installation directory. See [installation and regression instructions](docs/SETUP.md).

Use `help cd` for shell builtins, `type -a awk` for command sources and `awk --help` for the actual program. Put your own tools before the packaged bin directory on PATH. An empty PATH no longer provides external utilities.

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

### Use Inside DeepSeek Harness (DSH)

The DSH plugin wrapper (`fl-bash`, including the command approval classifier, `StandbyPool`, and output spill management) is maintained and distributed in [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets) (`plugins/flash-sh/`).

---

## Project resources

[Setup and testing](docs/SETUP.md) · [Completion rules](completions/README.md) · [Compatibility history](docs/compat/) · [Benchmarks](bench/) · [Security](SECURITY.md) · [MIT license](LICENSE) · [Third-party notices](NOTICE) · [Component sources](THIRD_PARTY_LICENSES.md) · [Windows tool benchmarks and candidates](docs/compat/tools-windows-v2.7.md)
