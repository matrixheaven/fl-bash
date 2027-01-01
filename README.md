# fl-bash（`flash-sh`）

[CI](https://github.com/matrixheaven/fl-bash/actions/workflows/ci.yml) · [本项目发行版](https://github.com/matrixheaven/fl-bash/releases) ·
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

**简体中文** | [English](./README.en.md)

[源码构建](#快速开始) · [2.3 迁移指南](docs/ROADMAP-v2.3.md) · [Shell 选项](docs/SHELL-OPTIONS.md) · [2.4 补全计划](docs/ROADMAP-v2.4.md) · [2.5 补全生态与智能交互](docs/ROADMAP-v2.5.md) · [2.6 内置工具兼容性](docs/ROADMAP-v2.6.md) · [2.7 核心收敛、架构治理与开放工具生态](docs/ROADMAP-v2.7.md) · [历版路线图](docs/ROADMAP.md) · [更新日志](CHANGELOG.md)

一个轻量、单文件、**Windows 优先的 Rust Bash 兼容 Shell**（`flash-sh`）。支持原生交互终端，也可运行脚本、CLI 和 AI Agent 工具调用。无需安装 Git Bash、WSL 或 MSYS2。

本仓库是基于 [LarryE135/fl-bash](https://github.com/LarryE135/fl-bash) v1.2.3 的独立项目。上游解释器用于 [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets)（DeepSeek Harness）的 `fl-bash` 插件。

当前源码版本为 **2.3.0**，可在 Windows 控制台运行原生交互会话。版本包含 Unicode 行编辑、可编程 Tab 补全、Emacs 与 Vi 键位、协作式作业控制和流式进程替换。开发构建可直接运行 `target\release\flash-sh.exe`，独立安装入口使用 `fsh.exe`。Windows 原生工具新增 `stat`、`install`、`rev`、换行转换和路径转换。运行 `fsh --doctor --json` 可检查 PATH 冲突、终端和可选依赖。Windows 的权限映射和 PowerShell 脚本运行条件见 [v1.5 支持范围](docs/ROADMAP-v1.0.md#v15)。交互与 Bash 语义见 [v1.4 兼容矩阵](docs/ROADMAP-v1.0.md#v14)。

[2.3 迁移说明](docs/ROADMAP-v2.3.md)涵盖原生子进程 PATH、文本管道、权限兼容和 UTF-16 脚本。开发版已移除内置 `chmod`，依赖该命令的脚本需要在 PATH 中提供外部程序。运行 `fsh --doctor --tools` 可查看内置与外部工具来源。

2.4 开发版的 Windows 交互界面默认开启高亮、历史建议、补全菜单和识别宿主后的终端集成。项目补全默认读取本地清单。Git 状态、粘贴保护和后台输出重绘可单独开启。在 `~/.fshrc` 设置 `FSH_MODERN=off` 关闭增强界面，或设置 `FSH_MODERN=all` 全部启用。参见[配置与限制](docs/MODERN_TERMINAL.md)。

如需 **2.3.0**，请从源码构建。从 [v2.0.0 正式版](https://github.com/matrixheaven/fl-bash/releases/tag/v2.0.0) 下载 Windows x64 压缩包。参见 [安装与迁移指南](docs/RELEASE_CANDIDATE.md)，可用独立的 `fsh.exe` 试用、升级和回退。Windows 版使用 MSVC x64，并保留现有 Bash 入口。

---

## 核心特性

- **单文件程序**。Windows 构建静态链接 [24 个 Rust 依赖](THIRD_PARTY_LICENSES.md)，包含 gzip 支持。
  - v2.0 采用标准 MSVC x64 构建（`cargo build --release --locked`），静态链接 Visual C++ 运行库。
  - Nightly `build-std` 体积优化构建（`BUILD_STD=1 ./build-dist.sh`）：**3.12 MiB**（`v1.2.3` 实测 `3,276,800 B`）
- **高兼容 Bash 语法子集**：增量逐行解析、管道、重定向、Heredoc 与 Here-string、进程替换 `<(cmd)`、命令替换 `$(...)`、参数展开（`${var:-x}` / `${#v}` / `${v%x}` / `${v//a/b}` / `${v:1:2}` / `${v@a}`）、算术展开 `$((...))`、索引与关联数组、函数与 `local` / `readonly -f` / `export -f`、`alias` / `unalias` / `BASH_ALIASES`、`[[ ]]` 与 `=~` 正则、`trap`、`set -euo pipefail`、`shopt`、`read`（无过读管道/文件）、`mapfile` / `readarray`、`eval`、`source`、`getopts`、`time` 及流式 `-s` 标准输入。
- **全内置就地执行 Applet**（常用文本/文件管道不再反复创建子进程，含 `xargs`/`find -exec` 进程内快路径）：
  - 文本与流处理：`sed`（`regex::bytes` + 迭代堆栈回溯 VM，支持 GNU `F`/`R`/`W`/`e`/`s///e`/`r /dev/stdin`/`l [WIDTH]`、`\u`/`\U`/`\l`/`\L`/`\E`、`\xHH`、UTF-8 分块 `y///`、SIMD `A,Bd` 与 GBK/原始字节安全）、`awk` / `gawk`（POSIX + `BEGINFILE`/`ENDFILE`/`ERRNO`/`gensub`/`strtonum`/`patsplit`/`asort`/`asorti`/`PROCINFO["sorted_in"]`/`switch`/`@fn()`/`typeof`/`%n$`/`systime`/`strftime`/`mktime`/位运算/`IGNORECASE`/动态 `ARGV` 等常用 gawk 扩展，原地追加无二次退化，原始字节/GBK 安全）、`grep` / `egrep` / `fgrep`（含 `\1..\9` 反向引用、`-P` 前向/后向断言与 `\K`/`\Q..\E`/`\xHH` 及 SIMD 预筛）、`jq`（1.7 常用子集，含 `-f`/`--from-file`/`-M`/`-a`/`--raw-output0`/`--unbuffered`/`-R`/`-S`/`--indent`/`--tab`/`--args`/`--jsonargs`/`--slurpfile`/`--rawfile`、`try`/`catch`/`error`、`foreach`/`label`/`break`、解构 `as`、正则 `test`/`match`/`capture`/`sub`/`gsub`/`scan`/`splits`、路径 `path`/`paths`/`getpath`/`setpath`/`delpaths`/`walk`/`pick`、`@urid`/`trimstr`/`toboolean`/`map_values`/`IN`/`INDEX`/`JOIN`/`tostream`/`fromstream`/`input`/`inputs`、UTC 日期与数学函数、流式聚合与哈希宽对象索引，181/181 用例通过）、`diff`（线性空间 Myers，支持并行 `-rq`、`-u`/`-c`/`-e`/`-y`/`-W`/`-p`/`-F`/`--suppress-common-lines`/`--left-column`/`-q`/`-s`/`-r`/`-N`/`-x`/`-E`/`-Z`/`-I`）、`sort`（多线程并行与最小堆流式 `-m`）、`uniq`、`cut`、`tr`、`wc`、`head`、`tail`（含 `-f`/`-F`）、`tac`、`paste`、`comm`、`nl`、`fold`、`expand`、`join`、`split`、`od`、`shuf`、`cat`、`tee`、`seq`、`expr`、`yes`。
  - 文件系统与系统工具：`ls`、`find`、`xargs`（Windows UTF-16 命令行预算自动分批 + `-P` 真并发工作池）、`cp`（含 `--parents`）、`mv`（含 `--backup`）、`rm`、`mkdir`、`rmdir`、`touch`、`ln`、`readlink`、`realpath`、`basename`、`dirname`、`cygpath`、`mktemp`、`du`、`cmp`、`base64`、`md5sum`、`sha256sum`、`date`（支持 GNU `-d` 与 IANA `TZ`）、`sleep`、`env`（含 `-C`）、`printenv`、`uname`、`whoami`、`nproc`、`timeout`。
- **Windows 优先体验与进程隔离**：
  - 自动双向路径转换（`/c/x` ↔ `C:\x`、路径列表 `/c/a:/d/b` → `C:\a;D:\b`、`~`、`/tmp`、`/dev/null`、`/dev/zero`、`/dev/urandom`、`/dev/stdin`/`/dev/stdout`/`/dev/stderr`，并兼容 `MSYS_NO_PATHCONV=1` / `MSYS2_ARG_CONV_EXCL` 与常见 `/bin/*`、`/usr/bin/*` 命令映射）。
  - Windows Job Object 整树回收：前台命令结束、`--timeout` 超时、Ctrl+C 或父进程退出时自动清理全部遗留子孙进程，防止 `$(...)` / 管道被孤儿进程占管卡死。若前台脚本需要启动并在返回后继续存活的后台服务（如 `.cmd` 内 `start /b`），可设置 `FLASH_SH_KEEP_DESCENDANTS=1`（支持父进程环境、`export` 或单条命令前缀 `FLASH_SH_KEEP_DESCENDANTS=1 ./start.cmd`），或直接使用 Bash 后台语法 `cmd &`。
  - **Windows 文本管道**。当前源码默认将 CRLF 作为一个换行处理，覆盖 sed、awk、grep 系列、cut 字段模式、read、mapfile 和命令替换。用 `export FLASH_SH_PIPE_TEXT=legacy` 恢复旧行为，或用 `shopt -s strict_line_endings` 优先保留 CR。文件与原地编辑沿用原规则。
  - **Windows 子进程**。原生程序收到 Windows 格式的 PWD 等路径，可用 `MSYS_NO_PATHCONV=1` 关闭转换。直接执行 .ps1 优先使用 PATH 上的 pwsh.exe，兼容脚本可回退到 powershell.exe。用 `FLASH_SH_PWSH` 指定绝对 exe 路径。[迁移示例与限制](docs/WINDOWS-INTEROP-v2.7.md)
  - 预热待命单次执行模式（`--standby`：`FSHR` 就绪握手 + `FSH1` 帧协议，并将命令 stdin 重定向到 `NUL` / `/dev/null`），在保持每条命令独立 OS 进程隔离的前提下显著压低 Windows 冷启动开销。
  - 静态只读分析与 AST 检查（`--check=read-only [--json]` / `--inspect`）：直接复用真实 `flash-sh` 解析器在不执行命令的前提下提供默认拒绝（fail-closed）的只读判定与结构化 JSON 摘要（供上层 Agent 审批层使用，非 OS 沙箱，边界见 [SECURITY.md](./SECURITY.md)）。

---

## Windows x64 实测性能

以 **`v1.2.1`** 官方精简发行版（`3,270,144 B`；`v1.2.2`–`v1.2.3` 仅包含兼容性与安全修复，执行引擎性能一致）在 Windows 11 x64（Intel Core Ultra 5 125H / 24 GB RAM）上同机对照 `cmd.exe`、`Git Bash 5.3.9`（`-c` 与 `-lc`）与 `PowerShell 7.6.4`（`-NoProfile`）。全部用例逐字节校验输出一致，复现脚本见 [bench/readme_bench.py](./bench/readme_bench.py)（绘图脚本 [bench/render_readme_charts.py](./bench/render_readme_charts.py)）。

### 一、启动与进程树峰值内存

![启动耗时与进程树峰值内存](./docs/images/bench-startup-memory.webp)

| Shell | 冷启动中位 | 最小 | 启动峰值内存 | `grep 22 MB` 进程树峰值 | 相对 `gitbash -lc` |
|---|---:|---:|---:|---:|---:|
| **`flash-sh --standby`** | **2.3 ms** | **2.1 ms** | 预热复用 | — | **160× 快** |
| **`flash-sh`（冷启动）** | **22.9 ms** | **21.8 ms** | **5.4 MB** | **7.8 MB** | **16.3× 快** |
| `cmd.exe` | 16.5 ms | 15.5 ms | 5.4 MB | — | 22.6× 快 |
| `gitbash -c` | 63.1 ms | 61.6 ms | 9.0 MB | 14.4 MB | 5.9× 快 |
| `pwsh -NoProfile` | 331.7 ms | 322.7 ms | 74.3 MB | 103.6 MB | 1.1× 快 |
| `gitbash -lc` | 373.6 ms | 358.5 ms | 54.5 MB | 54.5 MB | 1.0× |

> 启动耗时取 21 次中位数（预热 3 次）；内存取 Win32 `max(PeakWorkingSet, Job PeakJobMemoryUsed)` 进程树峰值，完整计入 `gitbash` 派生的 `grep.exe` 及 `/etc/profile` 子进程开销。

### 二、12 项经典单次调用负载（中位 ms）

![12 项经典单次调用负载](./docs/images/bench-12-workloads.webp)

| 负载 | `flash-sh` | `gitbash -c` | `gitbash -lc` | `pwsh` | 相对 `-c` | 相对 `-lc` | 相对 `pwsh` |
|---|---:|---:|---:|---:|---:|---:|---:|
| 空命令 | **22.4** | 66.6 | 376.5 | 336.2 | **3.0×** | **16.8×** | **15.0×** |
| `grep -c` 22 MB | **26.3** | 100.0 | 414.2 | 1,149.4 | **3.8×** | **15.8×** | **43.7×** |
| `wc -l` 22 MB | **28.4** | 117.6 | 430.0 | 1,613.0 | **4.2×** | **15.2×** | **56.9×** |
| CSV 求和 30 万行 | **31.7** | 146.4 | 455.6 | 1,100.6 | **4.6×** | **14.4×** | **34.7×** |
| 排序 10 万整数 | **35.4** | 143.2 | 469.2 | 2,475.4 | **4.0×** | **13.3×** | **70.0×** |
| 递归找 3000 文件 | **33.2** | 145.9 | 464.5 | 513.1 | **4.4×** | **14.0×** | **15.4×** |
| `git log` 50 条 | **86.3** | 154.7 | 478.3 | 506.0 | **1.8×** | **5.5×** | **5.9×** |
| Shell 循环 1 万次 | **24.0** | 102.3 | 420.0 | 376.3 | **4.3×** | **17.5×** | **15.7×** |
| `base64` 22 MB | **32.6** | 154.4 | 476.0 | 509.9 | **4.7×** | **14.6×** | **15.7×** |
| `cat` 22 MB 计字节 | **30.4** | 171.0 | 484.3 | 484.1 | **5.6×** | **15.9×** | **15.9×** |
| `sed` 替换 30 万行 | **33.9** | 333.0 | 648.8 | 3,134.8 | **9.8×** | **19.2×** | **92.6×** |
| 启动 Python 子进程 | **62.9** | 107.6 | 412.5 | 467.0 | **1.7×** | **6.6×** | **7.4×** |

> 12 项全部快于三种对照 Shell，几何平均提速：**3.9×**（vs `gitbash -c`）、**13.3×**（vs `gitbash -lc`）、**23.0×**（vs `pwsh`）。其中 22 MB 测试文件为 30 万行 `21,900,000 B`。

### 三、高频 CLI 与 AI Agent 常见场景（中位 ms）

针对 AI Agent 与工程脚本高频出现的多段管道、进程内 `find`/`xargs`、小命令循环、`awk`/`sed` 大表处理、`diff -rq` 目录比对、`while read` 逐行解析以及零外部依赖的内置 `jq`（10 项全胜，几何平均 **19.5×** vs `gitbash -c`、**31.1×** vs `gitbash -lc`）：

![高频 CLI 与 AI Agent 常见场景提速](./docs/images/bench-common-scenarios.webp)

| 常见场景 | `flash-sh` | `gitbash -c` | `gitbash -lc` | 相对 `-c` | 相对 `-lc` |
|---|---:|---:|---:|---:|---:|
| 循环内 200 次小命令（`cat /dev/null`） | **25.6** | 8,092.7 | 9,013.2 | **316.4×** | **352.4×** |
| `while read` 逐行解析 5 万行 CSV | **28.3** | 5,430.5 | 5,745.4 | **191.8×** | **202.9×** |
| `sed -E` 30 万行捕获重组 | **39.3** | 1,087.2 | 1,460.4 | **27.6×** | **37.1×** |
| 3000 文件 `find \| xargs grep` | **106.5** | 1,791.7 | 2,136.2 | **16.8×** | **20.1×** |
| Agent 混合命令（建 30 文件 / 搜 / 排 / 删） | **52.4** | 672.3 | 1,027.2 | **12.8×** | **19.6×** |
| 10 级文本管道（10 万行） | **35.8** | 387.6 | 704.6 | **10.8×** | **19.7×** |
| `diff -rq` 递归对比 1000 文件 | **65.8** | 535.5 | 841.9 | **8.1×** | **12.8×** |
| 内置 `jq` 4 万行 NDJSON 过滤投影¹ | **34.1** | 253.3 | 566.0 | **7.4×** | **16.6×** |
| 5 段日志过滤融合管道（30 万行） | **42.0** | 261.3 | 577.4 | **6.2×** | **13.7×** |
| `awk` 30 万行分组求和计数 | **36.6** | 202.3 | 519.9 | **5.5×** | **14.2×** |

> ¹ Windows 版 Git Bash 不自带 `jq`，上表 `jq` 项以 `gitbash` 调用 `Python 3.13 json` 作对照；同机 `pwsh`（`ConvertFrom-Json`）耗时 **2,016.7 ms**（慢 **59×**）。

### 四、`--standby` 预热待命单次调用延迟（中位 ms）

通过真实 `FSHR` + `FSH1` 管道帧协议执行一次性预热进程（每条命令仍独立 OS 进程与 Job Object 隔离，与 MCP / DSH `StandbyPool` 同源）：

| 任务 | `flash-sh --standby`（最小） | `flash-sh` 冷启动 | `gitbash -c` | `gitbash -lc` | `pwsh` |
|---|---:|---:|---:|---:|---:|
| `echo hi` | **2.4**（**2.2**） | 22.8 | 64.4 | 373.6 | 448.0 |
| `grep -c` 22 MB | **5.6**（**5.4**） | 25.3 | 100.1 | 419.9 | 1,145.3 |
| `find` 3000 文件 | **11.7**（**11.5**） | 31.9 | 149.2 | 469.5 | 518.6 |
| 内置 `jq` 4 万行 NDJSON | **13.9**（**13.6**） | 35.6 | 249.2¹ | 565.0¹ | 2,016.7 |
| `git log` 50 条 | **65.4**（**64.5**） | 82.8 | 140.6 | 483.0 | 502.6 |

---

## 快速开始

### 构建并运行 `fsh.exe`（Windows x64）

在 PowerShell 7 中运行以下命令。构建使用 Rust stable 的 Windows MSVC 工具链和 Visual Studio C++ Build Tools。

```powershell
git clone https://github.com/matrixheaven/fl-bash.git
Set-Location fl-bash
cargo build --release --locked
Copy-Item .\target\release\flash-sh.exe .\target\release\fsh.exe
.\target\release\fsh.exe --version
.\target\release\fsh.exe -lc 'echo hello | tr a-z A-Z'
.\target\release\fsh.exe
```

以上命令只写入构建目录。使用独立的 `fsh.exe` 可以保留系统中已有的 `bash.exe`。

### 交互模式

- 直接启动时，标准输入和标准错误都连接终端便进入交互模式。`-i` 可强制启用，`-ic '命令'` 加载配置后执行一次。`-c`、`-lc` 和脚本保留原有批处理与 `BASH_ENV` 行为。
- 默认读取 `~/.fshrc`。`--bashrc` 使用 `~/.bashrc`，`--rcfile FILE` 指定配置，`--norc` 跳过。交互登录模式（`-il`）读取首个可读的用户登录配置，可用 `--noprofile` 跳过。Windows 没有系统级 profile 映射。
- Windows 原生编辑支持 Unicode 字符簇、Tab 基础补全、方向键历史、Ctrl+R 搜索、Ctrl+C 取消和空行 Ctrl+D 退出。`--nolineediting` 使用系统行输入。Unix 使用系统行输入。
- Windows 默认编辑模式下，Alt+B/F 跳到上个词首或下个词尾，Alt+D 向前剪一个词。Ctrl+W、Ctrl+U、Ctrl+K 也会剪切。Ctrl+Y 粘回，紧接着按 Alt+Y 轮换，Ctrl+_ 一次撤销本轮粘回。每个会话在内存中最多保留 32 条，不使用系统剪贴板。用 `bind -q kill-word` 查看绑定，或用 `bind '"\M-z": kill-word'` 增加 Alt+Z。
- Windows 内置 `clear` 和 `cls`，清屏并请求终端清除滚动记录。用 `clear -x` 保留滚动记录，编辑时按 Ctrl+L 可清屏并重绘当前输入。
- `PS1`、`PS2` 和 `PROMPT_COMMAND` 可配置。历史默认保存在 `~/.fsh_history`，行首空格可跳过该条命令。设置 `HISTFILE=` 可关闭保存。`read -s` 的回答不会回显或记入历史。
- 退出时，`history -d` 和 `history -c` 的显式删除会同步到未变化的历史文件。要沿用 2.0.0 的追加策略，在 `.fshrc` 中设置 `shopt -s histappend`。保留多行命令原换行可用 `shopt -s cmdhist lithist`。
- 交互时可用 `shopt -s autocd cdspell` 开启目录跳转和唯一匹配纠错。Windows 中用 `shopt -s dirspell direxpand` 开启 Tab 目录纠错和前缀展开。要保留手工设置的窗口行列数，用 `shopt -u checkwinsize`。
- 用 `help --support shopt execfail` 或 `help --support set errexit` 查询实现程度。`shopt -s checkjobs` 可在退出前提示活动作业。详见[选项清单与迁移说明](docs/SHELL-OPTIONS.md)。
- 用 `history -s echo hello` 添加命令，`history -d 2` 删除第 2 条。两个窗口各运行 `history -a; history -n` 可先追加本地记录，再读入对方的新记录。`-r` 全量追加到内存，可能重复。`-w` 用当前列表覆盖文件，会丢弃尚未读入的其他窗口记录。Windows 上连续按 Ctrl+R 向更早的匹配项查找，Ctrl+G 或 Esc 恢复原稿和光标。
- **Windows 命令变化**　`fc` 现在是历史内建命令。比较文件请用 `fc.exe a.txt b.txt`，或用 `enable -n fc` 在当前会话禁用内建命令，`enable fc` 恢复。`fc -l` 列出最近 16 条，`fc -s old=new -1` 替换后立即执行上一条。`fc -e 'code --wait' -1` 编辑后执行。默认依次选择 `FCEDIT`、`EDITOR`、`vi`。请使用等待编辑完成的编辑器。退出失败、文件消失、内容为空或未修改时取消执行。
- 历史展开默认关闭。在交互终端运行 `set -H` 后，从下一次输入起，`!!` 重放上一条命令，`!$` 取上一条的最后一个词，`!git` 查找最近以 `git` 开头的命令。`!git:p` 只打印。单引号和反斜杠可保护感叹号，双引号内仍会展开。`set +H` 关闭。脚本、`-c` 和 `read` 的输入不展开。
- 用 `shopt -s histverify` 在 Windows 行编辑器中先查看展开结果，再按 Enter 确认或 Ctrl+C 取消。启用括号粘贴后，多行内容等到提交时才展开。系统行输入模式无法回填，只打印预览。

当前覆盖范围、复跑命令及未验证的终端场景见 [v1.3 验收记录](./docs/ROADMAP-v1.0.md#v13-acceptance)。另见 [v1.4 兼容矩阵](./docs/ROADMAP-v1.0.md#v14)中的 Readline 键位、可编程补全和作业控制限制。

### 查看内置工具的用法

在 fsh 中输入 `help` 查看命令清单。以下命令可直接在 fsh 提示符下运行。

```bash
grep --help    # 查看用途、参数和示例
cp -h          # 没有冲突时，-h 也能查看帮助
help jq        # 即使装了外部 jq，也能查内置版
help -s sed    # 只显示一行用法
```

帮助参数单独使用。`ls`、`du`、`sort`、`grep`、`egrep`、`fgrep`、`touch`、`nl`、`od` 保留原有的 `-h` 含义，请用 `--help` 查看说明。在 PowerShell 中可以运行 `fsh -c 'help grep'`。

帮助和补全界面按非空的 `LC_ALL`、`LC_MESSAGES`、`LANG` 依次选择语言。`zh_CN`、`zh-TW` 等中文环境显示简体中文，其他语言（包括 `C.UTF-8`）显示英文。未设置时 Windows 使用当前用户的显示语言，其他平台回退到英文。交互菜单使用启动时的语言。

```bash
LC_ALL=C grep --help
LC_ALL=zh_CN.UTF-8 help grep
fsh --completions -h
fsh --completions install --help
```

### 上游预编译二进制（Windows x64）

[上游 Releases](https://github.com/LarryE135/fl-bash/releases) 提供 `flash-sh.exe`、Windows x64 压缩包和 MCP 包。要使用本仓库的修复，请按上面的步骤从源码构建。下载上游二进制后可用 `SHA256SUMS.txt` 核对文件。

如需接入 MCP，请下载上游提供的 `fl-bash-mcp-1.2.3-win32-x64.zip` 并按包内 README 配置。MCP 需要 Node.js 22.15+，解释器可独立运行。

```powershell
.\flash-sh.exe --version
.\flash-sh.exe -c 'echo "hello from $(uname -s)" | tr a-z A-Z'
.\flash-sh.exe --timeout 5 -c 'seq 1 5 | awk "{s+=\$1} END{print s}"'
.\flash-sh.exe --check=read-only --json -c 'git status && grep -rn foo src | head -n 20'
```

### 在 DeepSeek Harness（DSH）中使用

DSH 插件封装层（`fl-bash`，包含安全审批分类器、`StandbyPool` 待命池与大输出溢写管理）维护并发布于 [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets)（`plugins/flash-sh/`）。

---

## 从源码构建

### 标准构建（Stable Rust）

```bash
# 本机构建
cargo build --release --locked

# Windows x64 GNU 构建（约 3.3 MB）
cargo build --release --locked --target x86_64-pc-windows-gnu
```

### 体积优化发行构建（Nightly + `rust-src`，约 3.12 MiB）

```bash
# 需安装：rustup toolchain install nightly-x86_64-pc-windows-gnu --component rust-src
BUILD_STD=1 ./build-dist.sh x86_64-pc-windows-gnu
```

交叉编译参数与构建机路径去敏（`--remap-path-prefix`）详见 [build-dist.sh](./build-dist.sh) 与 [env.sh.example](./env.sh.example)。

---

## 运行测试

本仓库修复了批量 `cp`、`mv` 和 `ln` 中的同名覆盖、`sed -i` 在 `q` 后继续改写后续文件、备份硬链接被写穿，以及相关的 Windows 路径解析问题。回归测试覆盖了尾随点和空格的文件名，以及路径中缺失目录后接 `..` 的情况。

修复提交 `4b13fa0` 通过了 Windows 和 Linux CI。本地 Windows x64 的 Rust 测试通过 164 项，Windows 专项测试通过 30 项，进程树测试通过 35 项。与 Git Bash 5.3.20 对照时，490 项中有 479 项一致。

脚本文件、`-c`、CLI 参数和单次预热协议的差分测试见[边界测试说明](tests/compat-edge/README.md)。上游 v1.2.3 的兼容性基线和跨设备复跑指南见 [docs/compat/README.md](docs/compat/README.md)。

```bash
# Rust 单元与回归测试
cargo test --release --locked

# 内置 jq 测试集（181 项）
python tests/jq/run.py target/release/flash-sh

# Windows 专项测试（路径转换、PATHEXT、Job Object 杀进程树）
python tests/windows/wintest.py target/release/flash-sh.exe

# Linux 进程隔离与超时测试
bash tests/process/run.sh ./target/release/flash-sh

# Bash 一致性对照测试（对比 bash / Git Bash）
python tests/conformance/run.py target/release/flash-sh --ref /bin/bash

# Windows 完整差分与基准套件（PowerShell 5.1 / 7）
pwsh -File winsuite/run.ps1 -FlashSh target/release/flash-sh.exe -NoBench
```

---

## 目录结构

- `src/` — Rust Shell 引擎（`shell.rs`、`parser.rs`、`ast.rs`、`check.rs`、`expand.rs`、`pattern.rs`、`builtins.rs`、`arith.rs`、`path.rs`、`proc.rs`、`proc/win_spawn.rs`、`fast.rs`、`jobs.rs`、`timeout.rs`、`umask.rs`、`main.rs`、`tests.rs`）与内置 Applet（`src/applets/`）
- `tests/` — 一致性、`jq`、Windows、`awk`、算术报错、进程树与 `read` 模糊测试集
- `winsuite/` 与 `winsuite-src/` — Windows 差分用例库与基准脚本
- `bench/` — 基准测试、图表渲染与二进制体积分析脚本（`readme_bench.py`、`render_readme_charts.py`、`dir_enum_bench.py`、`size_by_crate.py`）
- `docs/` — 架构笔记、兼容性基线（`docs/compat/`）与 README 基准图表（`docs/images/`）
- `.github/workflows/ci.yml` — Linux 与 Windows 自动构建测试矩阵

---

## 许可与声明

- `flash-sh` 采用 [MIT License](./LICENSE) 开源。
- Windows x64 静态产物链接的全部 24 个第三方 crate（`Cargo.lock` 含 Unix 专属 `libc` 共 25 个）清单与完整许可文本见 [NOTICE](./NOTICE)、[THIRD_PARTY_LICENSES.md](./THIRD_PARTY_LICENSES.md) 与 [THIRD_PARTY_LICENSE_TEXTS.txt](./THIRD_PARTY_LICENSE_TEXTS.txt)。
- 进程隔离边界与漏洞上报见 [SECURITY.md](./SECURITY.md)，版本演进记录见 [CHANGELOG.md](./CHANGELOG.md)。
