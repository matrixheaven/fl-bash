# Windows 安装与卸载

运行本地构建的 `target\release\setup.exe`。默认目录为 `%LOCALAPPDATA%\Programs\fsh`。请使用支持硬链接的本地 NTFS 卷。安装与卸载需要 Windows .NET Framework 4.x。运行 Shell 无需 Rust、Python 或 Git Bash。

默认全选。取消单个勾选可去掉该入口，选择「仅 Shell」可跳过整个工具镜像。重跑安装器时请重新确认选择，默认仍为全选。安装器把目录追加到当前用户 PATH。完成后完全关闭终端宿主并重新打开。

~~~text
fsh/
  fsh.exe
  uninstall.exe
  .fsh-install
  bin/
    fsh-tools.exe
    awk.exe
    sed.exe
    ...
~~~

工具入口是同一镜像的硬链接。选一个和全选占用相同的程序数据空间。不要原地覆盖某个工具。将自己的程序放在单独目录并调整 PATH。awk system()、sed e、find -exec、xargs 等操作需要上一级的配套 fsh.exe。

~~~powershell
Get-Command fsh -All
fsh -c 'type -a awk find sort timeout'
~~~

旧版 fl-bash 若排在前面，输入 fsh 仍会启动旧版本。确认新程序可用后，调整两项顺序或按原方式卸载旧版本。安装器不会自动接管旧安装。Windows 系统目录通常在用户 PATH 前面。如需优先使用工具仓的 find、sort 和 timeout，可在 ~/.fshrc 中按实际位置设置顺序。

~~~bash
export PATH="/c/my-tools:$HOME/AppData/Local/Programs/fsh/bin:$PATH"
hash -r
type -a awk
awk --help
~~~

非交互脚本和 standby 需由调用方传入有效 PATH。找不到命令时返回 127。旧的 FLASH_SH_TOOLS、FLASH_SH_JQ、FLASH_SH_NO_APPLETS 不再影响选择。诊断入口为 `fsh --doctor` 和 `fsh --doctor --json`。

## 卸载和改选

关闭运行中的 Shell 和工具，从 Windows 设置 → 应用 → 已安装的应用 → fsh → 卸载，或直接运行安装目录中的 `uninstall.exe`。保留 `.fsh-install` 直到卸载完成。卸载会核对文件摘要，保留用户编辑或新增的文件及已有 PATH 项。历史、启动配置和补全包独立保留。文件占用时请关闭相关进程再重试。

静默安装用大写 `/S`，目录参数放在最后。便携模式不写应用注册项和用户 PATH，直接运行目录中的卸载器即可。两种模式请使用不同目录。

~~~powershell
Start-Process .\setup.exe -Wait -ArgumentList '/S /TOOLS=awk,sed,jq'
Start-Process .\setup.exe -Wait -ArgumentList '/S /PORTABLE /TOOLS=none /D=C:\Sandbox\fsh'
Start-Process C:\Sandbox\fsh\uninstall.exe -Wait -ArgumentList '/S'
~~~

## 保存选择并在另一目录复装

安装前备份原版安装器并核对摘要。失败时事务会尝试还原原状。安装成功后如需降级，使用保存的旧安装器和旧选择。保留两个版本的发行说明与校验值。`.fsh-install` 是本机卸载依据，不要复制到别处充当安装清单。

在源码根目录运行以下 PowerShell 命令。将 `commands.txt` 带去目标电脑，核对内容后在安装器所在目录执行第二段。仅核心写成 `none`。不保存 PATH、环境变量、用户名、凭据或补全包。

~~~powershell
./packaging/Get-Selection.ps1 "$env:LOCALAPPDATA\Programs\fsh" |
  Set-Content -LiteralPath commands.txt -Encoding ascii
~~~

~~~powershell
$choice = (Get-Content -LiteralPath commands.txt -Raw).Trim()
if ($choice -cnotmatch '^[a-z0-9]+(,[a-z0-9]+)*$') { throw 'Invalid selection' }
$setup = Start-Process .\setup.exe -ArgumentList "/S /PORTABLE /TOOLS=$choice /D=C:\Sandbox\fsh" -WindowStyle Hidden -PassThru -Wait
if ($setup.ExitCode) { throw "Setup failed ($($setup.ExitCode))" }
~~~

便携模式由调用方设置当前进程的 PATH。普通安装去掉 `/PORTABLE` 并使用独立目录。升级和降级须保持原来的模式。老版不认识新增命令时，请根据老版清单重新选择。工具名和补全包是两份独立清单，后者见[离线恢复](../completions/PACKAGES.md)。若卸载器受损，保留清单和用户文件，先在备份目录用同构建安装器验证修复。不要直接删除整个 bin。

## 开发与复跑

需要 PowerShell 7、Rust、Windows SDK 的 rc.exe、Git、Python 3.11+、NSIS 3 和 .NET Framework 4.x 编译器。两仓各自携带 runtime/ 和 Cargo.lock。分别运行 cargo fetch --locked 缓存依赖后，可在任意独立目录运行 cargo build --release --locked --offline，无需 Git 历史。

~~~powershell
git clone https://github.com/matrixheaven/fsh-tools.git ../fsh-tools
git -C ../fsh-tools checkout b11aae9b417faabe6581cacc4042e29d03048edc
pwsh -File packaging/build-setup.ps1
pwsh -File tests/windows/setup.ps1
python ../fsh-tools/build.py --stage-shell target/release/flash-sh.exe
$env:FSH_TEST_BIN = (Resolve-Path ../fsh-tools/target/test-install/bin).Path
$env:PATH = "$env:FSH_TEST_BIN;$env:PATH"
cargo test --locked -j 2 --bin flash-sh --test compat_regressions --test applets_v26 --test workflow_v15 -- --test-threads=1
python ../fsh-tools/build.py --test
python tests/jq/run.py target/release/flash-sh.exe --expected-only
python tests/windows/interop_v23.py target/release/flash-sh.exe
~~~

若 makensis.exe 不在 PATH，向两个 PowerShell 脚本传入 `-MakeNSIS` 和完整路径。测试版安装器将注册表操作重定向到随机测试子键。本地安装包未签名，NSIS 3.13 对 setup.exe 文件名报告 Windows 兼容性加载警告。发布前需复核签名和加载行为。见 [2.7 验收记录](ROADMAP-v2.7.md#resolver)。
