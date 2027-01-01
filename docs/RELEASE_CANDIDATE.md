# fl-bash 2.0 安装与发布指南

本页只适用于旧布局。当前源码开发版请看[安装和卸载](SETUP.md)及[迁移指南](PRODUCT-v2.7.md)。

正式版 `2.0.0` 提供 Windows x64 压缩包。Windows 版为 MSVC x64 的 `fsh.exe`，静态链接 Visual C++ 运行库，启动时只依赖 Windows 系统组件。Linux x64 的 `flash-sh` 继续用于原生回归和 Bash 5.3 差分。Windows GNU 精简构建仍可实验，本次候选清单不包含这一构建。

## 下载、校验和安装

从 [v2.0.0 发布页](https://github.com/matrixheaven/fsh/releases/tag/v2.0.0) 下载 `fl-bash-v2.0.0-windows-x64.zip`，用 `Get-FileHash` 对照发布页的 SHA-256，再解压到空目录。先在 `manifest.json` 核对提交、目标架构、版本和文件哈希。校验记录应来自可信的 CI 运行或项目维护者。PowerShell 7 只用于运行安装脚本。

```powershell
$manifest = Get-Content ./manifest.json -Raw | ConvertFrom-Json -AsHashtable
$expected = $manifest.files['fsh.exe'].sha256
if ((Get-FileHash ./fsh.exe).Hash -ne $expected) { throw 'fsh.exe checksum mismatch' }
if ((Get-FileHash ./install.ps1).Hash -ne $manifest.files['install.ps1'].sha256) {
    throw 'install.ps1 checksum mismatch'
}
./fsh.exe --version
./install.ps1 -Executable ./fsh.exe -Sha256 $expected -AddToPath -TerminalProfile
```

默认安装路径是 `%LOCALAPPDATA%\Programs\fl-bash\fsh.exe`，无需管理员权限。省略 `-AddToPath` 和 `-TerminalProfile` 可只安装程序。前者向用户 PATH 末尾添加一个目录，后者写入一个独立的 Windows Terminal 配置片段。先关闭正在运行的旧 `fsh.exe`，完成后开新终端，再用 `fsh --doctor --json` 检查解析结果。终端的默认配置和 Git Bash 会原样保留。

若同一位置有早期手工安装的 `fsh.exe`，默认会拒绝覆盖。核对旧文件的 SHA-256 后，可在安装命令加 `-AdoptExistingSha256 <旧文件校验值>`。安装器会把首次接管的旧文件留作回退。更早安装的 `bash.exe` 入口由用户原有的安装方式管理。

`-EnableBash` 单独创建 `compat\bash.exe`，并在升级和回退时同步这一入口。如当前或用户 PATH 上已有 `bash.exe`，命令会列出冲突位置。兼容目录不会自动加入 PATH。可在确实需要的任务中用完整路径调用。

## 配置迁移、回退和卸载

- 保留 `~/.fshrc` 与 `~/.fsh_history`。原来使用 Bash 配置时，先用 `fsh --rcfile <文件>` 检查它所依赖的外部工具和脚本，再决定是否逐项迁移。也可以用 `fsh --norc` 对照。
- 可选终端增强保持原有默认值。Windows Terminal 或 VS Code 的手动设置见[终端指南](MODERN_TERMINAL.md)。
- 从安装包解压目录运行 `./install.ps1 -Action Rollback`，原位交换当前与上一份已验证过的程序。运行 `./install.ps1 -Action Uninstall` 可移除安装器管理的程序和集成。自行创建或修改的配置片段、原有 PATH 项、启动文件和历史不随卸载删除。
- Windows 若报告文件占用，先退出对应会话再重试。升级在替换前被打断时保留旧文件。替换后被打断时，下一次运行安装器会根据记录完成其余步骤。安装器保留一个回退版本和少量事务状态。

## 候选验收流程

以下为完整验收流程。2.0.0 正式版更新了内嵌版本号并重新编译，仅做发布校验。此前候选的跨宿主与长时测试记录不能作为本次二进制的验收结果。

1. 每个平台运行 [CI](../.github/workflows/ci.yml) 里的回归，以暂存后的最终文件为被测程序。测试与候选包分开保存，报告也保留身份清单。对比相同 SHA-256，避免把其他构建的结果算入候选。
2. Windows 使用 `python tests/windows/install_v20.py <fsh.exe> --previous <上一版 fsh.exe> --json installer.json` 做真实文件回退。CI 没有上一版文件时用独立的可执行测试夹具演练安装器，报告会区分两者。
3. 用 `python tests/windows/soak_v20.py <fsh.exe> --commands 10000 --idle-seconds 28800 --json soak.json` 在同一会话跑完高频命令后再测八小时。每 100 条采样，空闲期间默认每五分钟采样并执行一次周期负载。报告只有正常退出并核对历史上限后才标为通过。
4. 用 `tests/windows/classic_console.py` 分别验证独立 Win32 控制台、`--windows-terminal` 及 `--vscode <Code.exe>`。用 `tests/windows/programs_v20.py <fsh.exe> --json programs.json` 记录真实外部进程的 ConPTY 结果。按[当前验收清单](ROADMAP-v2.0.md#release)补齐实际宿主交叉测试及中文输入法候选提交。
5. 使用 `bench/interactive_windows.py` 对照首屏、按键、空闲 CPU 和内存。候选还需复查[已知兼容差异](ROADMAP-v1.0.md#v14)和[安全边界](../SECURITY.md)。`--check=read-only` 与 `--inspect` 都只解析脚本。`--standby` 仅接收一个请求帧，命令读取的 stdin 为 EOF。
6. 只推广已经通过验收的原始候选文件及对应清单。发布过程不重编译或重新签署同一候选。若更改候选字节，重新记录哈希并跑验收。测试失败或缺少证据时保留候选标记。

Windows 下，直接运行交互式 Python 时，按 Ctrl+C 可让 Python 自行处理 `KeyboardInterrupt`，保留进程和变量。仅对标准输入、输出和错误都接在控制台的前台 `python.exe` 或带数字版本的同名解释器启用，支持无参数及独立的 `-q -s -S -E -I -B -u -i` 开关。`python -c`、脚本、管道及其他普通前台命令仍按原中断策略回到 fsh，状态为 130。全屏程序和使用原始输入模式的程序可自行消费按键。Ctrl+Break 仍由 fsh 处理。

## English quick start

Download the Windows x64 archive from [v2.0.0](https://github.com/matrixheaven/fsh/releases/tag/v2.0.0) and verify its SHA-256 before extracting it. Compare the version and SHA-256 values in `manifest.json` with the extracted executable and installer. Use PowerShell 7 to run the commands above. Omit both integration flags for an executable-only installation. The installer leaves existing Bash entries and default terminal profiles in place.

Keep your `.fshrc` and `.fsh_history`. To upgrade an existing manual installation, verify its SHA-256 and pass it as `-AdoptExistingSha256`. Close running copies before replacing the executable. `-Action Rollback` switches to the previous verified executable. `-Action Uninstall` removes the installer-managed files and integrations while preserving user changes. The optional `-EnableBash` entry lives in a separate directory and refuses existing PATH conflicts.
