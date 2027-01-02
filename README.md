# fsh

[CI](https://github.com/matrixheaven/fsh/actions/workflows/ci.yml) · [本项目发行版](https://github.com/matrixheaven/fsh/releases) ·
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

**简体中文** | [English](./README.en.md)

面向 Windows 的 Rust Bash 兼容 Shell，支持交互、脚本、CLI 和单帧 standby。核心单文件运行，可选装 111 个外部命令，默认安装原有 71 项。可按需安装 [ps、df、free 和 less](docs/compat/system-v2.8.md)、[column、xxd、iconv 和 file](docs/compat/text-v2.8.md)，以及 [XZ、LZMA、bzip2 和 zcat](docs/compat/compression-v2.8.md)。[tar、zip、unzip 和 7z](docs/compat/archive-v2.8.md) 和 [Zstandard、LZ4、Brotli](docs/compat/modern-compression-v2.8.md) 可分别勾选。[patch、rsync、rg、fd 和 bat](docs/compat/final-v2.8.md) 也可单选。切换 awk 或 jq 只需调整 PATH。

| 你要找什么 | 对应版本和入口 |
|---|---|
| 历史源码标签 | [v2.0.0](https://github.com/matrixheaven/fsh/tree/v2.0.0) 使用[旧版布局](docs/RELEASE_CANDIDATE.md) |
| 当前源码 | fsh 与 fsh-tools `2.8.0`，供本机构建安装，尚未发布到 GitHub Releases。[安装、选装工具与卸载](docs/SETUP.md) · [升级前检查和回退](docs/PRODUCT-v2.7.md) |
| 开发进度 | [Roadmap 2.8](docs/ROADMAP-v2.8.md) · [2.7 验收](docs/ROADMAP-v2.7.md) · [各版计划](docs/ROADMAP.md) · [更新日志](CHANGELOG.md) |
| 工具和补全 | [fsh-tools](https://github.com/matrixheaven/fsh-tools) 提供可执行程序。[内置规则](completions/README.md)随核心提供，独立 [catalog-2](https://github.com/matrixheaven/fsh-completions) 有 200 个可选补全包 |

在 PowerShell 查看实际使用的程序。同一个版本号可能对应多个构建。

~~~powershell
Get-Command fsh -All | Select-Object Source, Version
fsh --version
fsh -c 'type -a awk jq gzip'
fsh --doctor --find awk jq gzip
~~~

## 快速开始

当前源码将核心和工具分开安装。只构建核心可执行以下命令。

~~~powershell
cargo build --locked --release
Copy-Item target/release/flash-sh.exe target/release/fsh.exe
./target/release/fsh.exe -c 'echo hello'
~~~

### Windows 安装包

按[构建与迁移说明](docs/SETUP.md)生成 setup.exe。默认选中原有 71 项。可加选编码校验、文本处理和 truncate，也可以只装 Shell。升级会保留上次选择。安装包会注册到 Windows「已安装的应用」，安装目录内还有独立的 uninstall.exe。早期版本需单独迁移。

Shell 内建用 `help cd` 查询。外部命令按 PATH 顺序查找，用 `type -a awk` 检查来源，执行 `awk --help` 查看实际实现。将自己的工具目录放在 fsh 的 bin 前即可优先使用。空 PATH 下不再自动提供外部工具。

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

### 在 DeepSeek Harness（DSH）中使用

DSH 插件封装层（`fl-bash`，包含安全审批分类器、`StandbyPool` 待命池与大输出溢写管理）维护并发布于 [LarryE135/dsh-flash-presets](https://github.com/LarryE135/dsh-flash-presets)（`plugins/flash-sh/`）。

---

## 项目资料

[安装、卸载与测试](docs/SETUP.md) · [补全配置](completions/README.md) · [兼容性历史](docs/compat/) · [性能测试](bench/) · [安全边界](SECURITY.md) · [MIT 许可](LICENSE) · [第三方声明](NOTICE) · [组件来源](THIRD_PARTY_LICENSES.md) · [工具性能与选型](docs/compat/tools-windows-v2.7.md)
