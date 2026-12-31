# Windows 交互终端与补全设置

[终端兼容性矩阵与独立终端评估](TERMINAL-MATRIX.md)记录了恢复逐键宽度检查后的性能、缩放压力测试和光标异常恢复结果。

当前开发版的 Windows 原生行编辑器在未设置 `FSH_MODERN` 时默认使用 `highlight,suggest,menu,integration`。语法高亮、历史建议和 Tab 菜单开箱可用，只有识别到 Windows Terminal 或 VS Code 才发送终端集成标记。Git 状态、粘贴保护和异步输出重绘仍需手动开启。补全规则默认为 `FSH_COMPLETIONS=auto`，只读取本地数据，不自动下载扩展。`-c`、脚本、重定向输入、`--standby`、`--nolineediting` 和其它平台保留原有行为。命令行上的增强功能也不应用到 `read -e` 的输入框。

显式列表会替换默认组合。空字符串与 `off` 都会关闭增强。执行 `unset FSH_MODERN` 恢复默认值。若想开启全部功能，在 `~/.fshrc` 中加入以下设置，重新打开交互会话即可。

```bash
FSH_MODERN=all
FSH_THEME=dark
```

`FSH_MODERN=off` 关闭全部增强。也可以只设置所需的项目，例如 `FSH_MODERN=highlight,suggest,menu`。逗号分隔，无需 `export`。要通过父终端配置传入，可把它设为环境变量。可用 `FSH_THEME=light` 选择浅色配色，`FSH_THEME=none` 或非空的 `NO_COLOR` 禁用增强功能添加的颜色。用户自行写入 `PS1` 和命令输出的颜色保持原样。

| 开关 | 行为 |
|---|---|
| `highlight` | 显示关键字、引号、变量、注释和重定向。无法找到的纯文本命令名会在后台检查后标红。不完整或复杂语法的预览是近似结果。键入 `$(…)` 不会运行其中的命令。 |
| `suggest` | 行尾显示最近匹配历史的后缀。按 **→** 接受，随后仍需按 **Enter** 提交。建议遵守 `HISTCONTROL` 的前导空格规则、`HISTIGNORE` 和历史开关。无色模式用 `‹…›` 标明后缀。终端的屏幕区域复制可能包含可见建议。 |
| `menu` | **Tab** 查询路径、命令和既有的 `complete` 候选。单一精确候选照常插入。多候选时用 **Tab** 向后选、**Shift+Tab** 向前选，也可用方向键循环，**Page Up / Page Down** 翻页，**Esc** 关闭菜单并保留原文。菜单中的 **Enter** 只插入候选。再按一次 **Enter** 才提交命令。以 `?` 标记的命令拼写建议也必须确认。 |
| `git` | 当前目录的 Git 查询在提示符绘制后启动。显示分支名或分离 HEAD 的短提交 ID，`*` 表示检测到工作树、暂存区或未跟踪文件的变更。Git 可选，空闲时不轮询。忽略子模块状态，限制查询耗时和读取量。 |
| `paste` | 对已识别的终端发送 bracketed paste 开关，并在编辑期间接收带边界的粘贴。多行数据保留在编辑区，规范化 CRLF，保留制表符和尾随换行，去除其余控制字符。收到 Ctrl+C 会丢弃正在接收的粘贴。超过 256 KiB 的单次粘贴也会丢弃。执行前台程序前关闭粘贴模式并恢复输入模式。 |
| `integration` | Windows Terminal 接收 OSC 9;9 和 OSC 133，VS Code 接收 OSC 633。标记报告当前目录和命令生命周期。路径中的控制字符经过转义。 |
| `async-output` | Shell 内部以 UTF-8 写入原控制台的后台输出会暂时让出编辑行，之后恢复提示符和光标。重定向、管道和原生子进程仍使用原来的 I/O 路径。 |

### 多行编辑和按键

Windows 原生行编辑器使用 UTF-8 字节位置切分文本，用字符簇决定左右移动和删除的边界，用终端显示列处理中文、组合音标、Emoji、制表符和换行。输入续行或 Heredoc 时，每个新输入行使用 `PS2`。从历史记录调回整段命令后可以跨行移动。第一次按 ↑ 前的草稿和光标可用 Ctrl+_ 撤销恢复。屏幕缩放和 Ctrl+L 清屏不会重新运行 `PROMPT_COMMAND`。

在 `~/.fshrc` 中可以给两个提示符设置不同的颜色。用 `\[` 和 `\]` 包住不占显示列的控制序列。普通 ANSI 颜色序列也会从显示列计算中排除。

```bash
PS1='\[\e[32m\]fsh \W ($?)> \[\e[0m\]'
PS2='\[\e[36m\]...> \[\e[0m\]'
```

按键配置读取 `INPUTRC` 指向的文件，未指定时使用 `~/.inputrc`。例子中先按 Ctrl+X，再按 Ctrl+B 或 Ctrl+F 移动一个词。等待后续按键时，Esc 或 Ctrl+G 可取消前缀。

```text
$if fsh
  $if mode=emacs
    "\C-x\C-b": backward-word
    "\C-x\C-f": forward-word
  $else
    set keymap vi-insert
  $endif
$endif
```

- 条件可嵌套。应用名支持 `fsh`、`fl-bash`、`flash-sh`、`Bash`。模式条件支持 `mode=emacs` 和 `mode=vi`，按读取时的模式判断。`term=xterm` 可匹配 `TERM=xterm-256color`。未知条件按假处理。
- 用 `bind -f ~/.inputrc` 重新读取，`bind -q backward-word` 查询，`bind -r '\C-x\C-b'` 解绑。多键序列和单键使用相同的编辑动作，允许的动作见 `bind -l`。没有实现完整的 GNU Readline 宏和条件表达式。
- Vi 插入模式下没有待完成的按键前缀时，Esc 切换到命令模式。`--nolineediting` 仍使用系统行输入，不应用编辑器快捷键。

### Tab 和可编程补全

开发版在 Windows 普通 Tab 和菜单中内置 [127 个命令入口的静态规则](../completions/README.md)，包含 72 个 applet、35 个 Shell 相关入口和 20 个外部命令。输入 `git chec` 按 Tab 可得到 `git checkout`。显式 `complete` 注册优先，空结果停止补全。带 `-o default` 或 `-o bashdefault` 的空结果直接走原通用补全。用 `complete -p` 查看会话注册。

```bash
# 在当前交互会话中选择一种设置
FSH_COMPLETIONS=off                 # 回到 2.3 补全
FSH_COMPLETIONS=static              # 只允许新增静态规则
FSH_COMPLETIONS=auto                # 默认，允许本地项目补全
FSH_COMPLETIONS_DISABLE='git,npm@builtin'  # 禁用 git 全部新规则和 npm 内置规则
unset FSH_COMPLETIONS_DISABLE
```

`shopt -u progcomp` 同时跳过显式注册和新增规则，保留普通命令名和路径补全。`FSH_MODERN=off` 只关闭增强界面。要让独立子进程看到上述变量，请先 `export`。

```bash
fsh --completions query --line 'git ch' --cursor 6 --json
fsh --completions explain git
fsh --completions explain git --fixture tests/completions/layers.json --json
```

第一行返回 `checkout`、`cherry` 和 `cherry-pick`。替换范围为 UTF-8 字节区间 `[4,6)`，省略光标时默认行尾。`words` 保留回调分词，`arguments` 和 `ranges` 对应完整参数及原始字节区间。`inserts` 保留引用和现有后缀所需的编辑文本。独立查询不读取启动文件、父会话注册、函数和别名，也不枚举实际路径。`fallback` 说明编辑器下一步会查什么。

最后一行从仓库根目录读取[离线夹具](../tests/completions/layers.json)，最多 64 KiB。按 user、installed、builtin、generated 顺序选第一份启用的规则，`trace` 列出各层状态。用 `extends` 显式继承同文件同来源的另一命令时合并列表，最多八层，版本与文件回退由子规则决定。夹具仅供诊断。输入有误返回 2，输出管道提前关闭返回 141。

在默认界面输入 `git ch` 后按 Tab，菜单会显示子命令及可用的中文说明。快按多次 Tab 也会计入选择次数。Shift+Tab 从第一项回到最后一项，也可以直接用它打开菜单并选中末项。PgUp/PgDn 翻页，Esc 关闭菜单。多项菜单中首次 Enter 只接受选择，下一次 Enter 才执行。Ctrl+_ 可一次撤销。窄窗口先隐藏说明，再裁切显示名，接受时始终插入完整候选。普通列表最多 40 项。静态规则在原槽位保留完整索引。动态和回调菜单最多 256 项，截断后可缩小范围再按 Tab。

菜单出现后可直接在行尾继续输入。例如输入 `git ch` 后按 Tab，再打 `er`，列表会缩小到 `cherry` 和 `cherry-pick`。退格可恢复到打开菜单时的范围，Esc 保留手打的文字。只剩一项时仍用 Enter 确认。静态规则按候选名筛选，保留原引用和插入范围。项目候选按插入前缀筛选，显式 Tab 才刷新，原有项保持顺序，新项排在末尾。适用于内置和扩展规则、项目候选，支持字母、数字、中文和 `-_.:`。路径、Shell 回调、拼写纠正和已截断列表沿用原行为，继续输入后再按 Tab 查询。

```bash
fsh --completions query --line 'cargo build --message-format=js' --json
fsh --completions query --line 'winget install --scope=' --json
fsh --completions query --line 'git ch' --file completions/external.json --json
```

`details` 中每个候选都有稳定标识、类别、来源、说明、替换区间和插入文本。最后一例从源码目录显式读取规则，方便与单文件内置结果对照。

#### 匹配与偏好

输入 `cargo bld` 或 `git chp` 再按 Tab，分别能选到 `build` 和 `cherry-pick`。缩写即使只匹配到一项也要按 Enter 确认。`git sta` 和 `cargo cl` 现在各有两个前缀候选。宽屏说明列会在空间够用时标出来源及匹配字符的位置，从 1 开始计数。无色模式仍用 `>` 标记选中项。

| 设置 | 用途 |
|---|---|
| `FSH_COMPLETION_MATCH=prefix` | 只匹配字面前缀 |
| `FSH_COMPLETION_MATCH=fallback` | 菜单默认。精确、前缀均未命中时再查词首、连续片段、按序子序列 |
| `FSH_COMPLETION_MATCH=fuzzy` | 前缀命中后仍在末尾追加弱匹配 |
| `FSH_COMPLETION_RANK=stable` | 默认。保持可复现的同级次序 |
| `FSH_COMPLETION_RANK=session` | 当前会话按明确接受次数排序，同次数优先最近选择 |
| `FSH_COMPLETION_RANK=history` | 跨会话使用本地汇总次数，最近选择仅在当前会话生效 |

排序限定在相同命令、子命令路径、类别及匹配等级。只有明确从菜单接受、提交时仍在原位置的内置子命令和开关参与学习。撤销、预览、取消、自动插入、路径、值、项目结果和外部规则都不计入。`history` 在启动环境的 `~/.fsh/completion-rank` 存静态 ID 和次数，不读取 Shell 命令历史。切回 `stable` 停止使用记录。查看或删除已有记录用以下命令。

```bash
fsh --completions rank show
fsh --completions rank clear
fsh --completions query --line 'git chp' --match fallback --json
```

普通 Tab 和独立查询默认仅匹配前缀，不使用偏好。路径、重定向、显式回调和已有词内后缀沿用原匹配。`--match` 可让单次查询复现菜单的静态匹配等级。设置写入 `~/.fshrc` 可跨会话生效。

#### 在项目中补全

普通 Tab 首次查询在后台准备数据，再按 Tab 取结果。首次结果不会改动输入。在默认菜单模式下，第一次 Tab 就会在结果就绪时显示菜单。即使只有一个项目候选，也要按 Enter 接受。菜单中再按 Tab 会切换选择并刷新，候选重新排序时保留选中的那一项。Esc 取消，Ctrl+_ 撤销插入。紧接 Tab 按 Enter 时，编辑器最多等待 30 毫秒。查询仍在进行时，此次 Enter 不提交命令，等结果出现后再确认。

| 输入 | 数据来源 |
|---|---|
| `npm run build:`、`pnpm run ` | 最近的 `package.json` 中的 `scripts` 键名。支持 npm 的 `--prefix` 和 pnpm 的 `--dir`、`-C` 指定目录 |
| `npm uninstall `、`pnpm remove ` | 当前清单的直接、开发、可选和同伴依赖。跳过已输入的名称以及全局、跨包选择 |
| `cargo remove ` | 当前包的依赖键，保留重命名。支持 `--dev`、`--build`、`--manifest-path`。`-p` 或 `--package` 可选择显式 workspace 成员，遇到通配、重复名称、越界、exclude 或超过 128 个成员时放弃 |
| `git add `、`git stash pop `、`git stash apply ` | 已授权时查已跟踪的工作区修改和本地 stash 日志。新增未跟踪文件可用 `git add -- ` 补路径。含过滤器配置时跳过修改查询 |
| `git remote get-url ` | 也适用于 set-url、show、prune、remove、rename 的首个远端参数 |
| `cargo run --bin `、`cargo test --test=` | 最近或 `--manifest-path` 指定的 `Cargo.toml` 中显式命名的 `[[bin]]`、`[[test]]`。不扫描源码、推断包名或遍历工作区 |
| `git -C "项目 A" checkout fe`、`git switch fe`、`git branch -d fe` | 启用下方 Git 提供者后查询本地引用。checkout 中与分支同名的标签显示为 `refs/tags/名称` |
| `git push o`、`git push origin HEAD:fe` | 远程名或本地已有的 origin 跟踪分支。保留 `HEAD:`，只补右侧 |
| `git restore --source=`、`git checkout -- src/` | 前者查引用，后者补文件 |

```bash
# 替换成自己信任的 Git 程序的绝对路径
fsh --completions provider enable git --exe 'C:/Program Files/Git/cmd/git.exe'
fsh --completions query --project --line 'git switch fe' --json
fsh --completions query --project --line 'npm run build:' --json
fsh --completions provider disable git
```

默认 `query` 只看静态规则。`--project` 显式读取项目数据，不能搭配夹具。Git 补全默认关闭，独立于提示符的 `FSH_MODERN=git`。启用时在用户主目录的 `.fsh-completion-git` 保存路径与 SHA-256。程序升级后需重新启用。只指定可信程序，它仍有当前用户权限。`--norc` 跳过该提供者。内置查询只调用 `for-each-ref`、`remote` 或 `ls-files --modified -z`，遇到配置包含、对象替代库、部分克隆等情况会跳过查询。

查找清单最多向上 8 层，遇到 Git、Mercurial 或 Subversion 根目录停止。指定目录只读该目录。清单限 1 MiB，解析失败、重复键、共享路径或链接会跳过。不会运行 npm、pnpm、Cargo 或脚本正文。单个外部查询限 300 毫秒，标准输出和错误合计限 64 KiB。每会话内存缓存上限 1 MiB，清单按内容校验，Git 结果最多保留 2 秒。用 `FSH_COMPLETIONS=static` 关闭项目查询。

#### 自选工具和本机数据

使用 [recommend](../completions/PACKAGES.md#recommend) 检查可选包。默认关闭 SSH、WSL 和 Docker 数据源，静态包无法授予执行权限。只启用自己信任的本机程序。

```bash
fsh --completions provider enable ssh
fsh --completions provider enable wsl --exe 'C:/Windows/System32/wsl.exe'
fsh --completions provider enable docker --exe 'C:/Program Files/Docker/Docker/resources/bin/docker.exe'
fsh --completions query --project --line 'ssh ' --json
fsh --completions provider clear ssh
fsh --completions provider disable ssh
```

`clear` 和 `disable` 均接受 git、ssh、wsl、docker。前者刷新授权文件时间，使旧缓存失效，后者撤销授权。SSH 仅读取本地 `~/.ssh/config` 的字面 Host 名，限 64 KiB，忽略 Include、Match 和通配项。WSL 只在 `wsl -d ` 或 `wsl --distribution ` 后列出发行版。Docker 只在 start、stop、restart、logs、exec、inspect 的首个参数处查询本机管道或 Unix 套接字，指定其他上下文或连接环境变量时跳过。`--norc` 跳过用户授权来源。

#### 引用和回调

普通 Tab 和 `menu` 使用同一套分词与引用规则。`cd` 默认只查目录，`>`、`>>`、`<` 的文件目标跳过命令自己的补全函数。输入 `--file="报.txt"` 后把光标移到「报」后按 Tab，若唯一候选为 `报告 O'Brien.txt`，最终参数为 `--file=报告 O'Brien.txt`。已有的 `.txt`、闭引号和后面的参数都保留。路径中使用反斜杠时，回填会按引号环境转义，屏幕上的双反斜杠可以对应参数中的一个反斜杠。

```bash
_service() {
    compgen -V COMPREPLY -W 'start status stop' -- "$2"
}
complete -F _service service
compgen -F _service -- sta
```

最后一行依次打印 `start` 和 `status`。用 `compgen -V result -F _service -- sta` 可以把结果放进数组。函数的 `COMPREPLY` 不自动按前缀过滤，示例在函数内用 `-W` 做了筛选。

| 回调上下文 | 交互 Tab | 独立 `compgen -F` |
|---|---|---|
| `$1`、`$2`、`$3` | 命令名、光标左侧的当前前缀、前一个词 | `compgen`、指定前缀、空字符串 |
| `COMP_LINE`、`COMP_POINT` | 完整输入行、从行首计的 UTF-8 字节偏移 | 空字符串、0 |
| `COMP_WORDS`、`COMP_CWORD` | 当前简单命令的词数组和从 0 开始的索引，包含当前词的后缀及后续参数 | 空数组、-1 |

引号外的 `=` 和 `:` 单独成词，`C:\`、`C:/` 中的盘符冒号保留。补全只分析字面文本，不执行输入中的命令替换。回调在 Shell 副本中运行，变量修改仅在副本内生效，但显式文件写入和外部程序仍有实际效果。Tab 回调的标准流指向空设备，独立调用保留标准流。当前未实现自定义 `COMP_WORDBREAKS` 和 `complete -C`。

#### 给 Bash 补全脚本作者

[本地规则指南](../completions/README.md#给自己的工具写补全)介绍了 `init`、`validate`、`test`、`generate` 和同文件继承。没有显式指定文件时，`query`、`explain` 和交互 Tab 会读取手写规则和生成草稿。Windows 交互会话可用 `--norc` 跳过这两层。

已通过 Windows 普通 Tab 和菜单相关回归的用法如下。

| 用法 | 行为及迁移注意事项 |
|---|---|
| `complete -W '"two words" other' show` | 引号保护带空格的候选。`complete -W '$HOME' ship` 插入字面量，词表不做二次 Shell 求值 |
| `complete -F _service service` | 上面的 `compgen -V COMPREPLY` 可生成数组。也可在回调中设置 `COMPREPLY=(中文)`，用 `compopt -o nospace` 关闭尾随空格 |
| `complete -W 'other' ship` | 输入 `ship de` 没有匹配，停止补全。用 `complete -r ship` 恢复手写规则 |
| `shopt -s progcomp_alias` | 简单别名可传递固定参数，直接注册的别名优先。带命令替换或管道的复杂别名无法沿用这一行为 |
| `FIGNORE=.o:.tmp`、`shopt -s hostcomplete` | 文件后缀过滤配合 `force_fignore`。主机名使用本地 HOSTFILE，显式回调可自行提供候选 |
| `shopt -s dirspell direxpand complete_fullquote` | 分别控制目录拼写、路径展开和文件名中变量字符的引用。JSON 候选固定按字面引用 |

**仍有差异**。不支持 `complete -C` 和自定义 `COMP_WORDBREAKS`。依赖外部命令生成候选、专用分词或整套 bash-completion 框架的脚本需要逐条迁移。fsh 不自动下载或执行第三方补全脚本。

### 宿主与限制

- 默认用 `WT_SESSION` 和 `TERM_PROGRAM=vscode` 识别宿主。可设 `FSH_TERMINAL=windows-terminal`、`vscode`，或用 `none` 禁用粘贴协议和集成。只有终端实际发送了 bracketed paste 边界才有多行粘贴保护。对无法确认的宿主，先在编辑器检查多行内容再粘贴。
- 同时最多运行一个补全任务和一个独立的提示符 Git 查询。输入或光标变化会使旧补全请求失效。已进入 Windows 文件系统调用的网络查询可能要等系统返回，编辑器继续接收输入。通过 `complete -F` 显式配置的函数仍会在按 Tab 时运行。
- Git 子进程的查询预算为 750 ms，读取输出最多约 64 KiB，超时终止该查询。进入系统调用的 PATH 查找可能更久。长分支名会截断。
- ConPTY 自动化覆盖 VT 上的 Unicode、缩放、粘贴协议及输出协调。真实中文输入法的候选提交仍由路线图 I09 跟踪。保留原生子程序直接写控制台时的行为，独立的输出转发留到后续版本。

### Windows Terminal

在 `profiles.list` 增加条目。如需调整增强功能，可使用上面的 `~/.fshrc` 开关。其它配置和默认终端入口保持原样。

```json
{
  "name": "fl-bash",
  "commandline": "\"%LOCALAPPDATA%\\Programs\\fl-bash\\fsh.exe\"",
  "startingDirectory": "%USERPROFILE%"
}
```

### VS Code

在 `settings.json` 合并以下配置，通过「终端 → 选择默认配置文件」或终端下拉菜单选择 fl-bash。自动注入由 VS Code 按宿主和 Shell 支持情况决定，本配置的标记由 fsh 发送。

```json
{
  "terminal.integrated.profiles.windows": {
    "fl-bash": {
      "path": "${env:LOCALAPPDATA}\\Programs\\fl-bash\\fsh.exe",
      "env": {
        "FSH_MODERN": "all",
        "FSH_TERMINAL": "vscode"
      }
    }
  }
}
```
