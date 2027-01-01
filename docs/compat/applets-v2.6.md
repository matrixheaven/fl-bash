# 内置工具审计与迁移记录 · S128–S143

> 拆分前的历史报告。旧审计脚本已归档。如需复现，请使用 `git worktree add --detach ../fsh-audit ee2f4ae` 后在该目录构建并运行。

Windows x64 本轮构建为 5,124,608 字节，SHA-256 为 `8b7eae633ff7fe64dad40761ea7fbc3e236261f41d834987195ade87ea11090f`。本轮移除了内置 chmod，更新了 gzip 和 jq。Cargo 版本未变。

## 脚本迁移

* 压缩普通文件现在默认写入基本文件名和可表示的修改时间。旧版省略两者。需要可复现产物请显式使用 `gzip -n`。时间超出无符号 32 位秒值时写 0。stdin 没有原名。解压默认按文件后缀命名，`gunzip -N` 才恢复头字段。只接受安全的单个 UTF-8 文件名。
* 建议先用 `gzip -k` 保留源文件。存在同名目标时，非交互跳过并返回 2，交互询问。显式 `-f` 允许替换普通文件。成功返回 0，任何错误返回 1，仅有警告返回 2。压缩输出断管单独返回 141。批处理中单个文件出错继续处理，后续成功不抹去错误。
* `gzip -l` 顺序解码和校验，每个输入统计全部成员的实际长度。多成员、超大文件、特殊头和详细列表的格式可能与 GNU 工具不同，详细 CRC 对应末成员。压缩库生成的字节可不同。`gzip --rsyncable` 用 4 KiB 滚动窗口按内容刷新压缩流，两次刷新至少间隔 1 KiB。测试在中间插入字节后验证尾部 64 KiB 压缩数据重新对齐，解压内容经 GNU gzip 核对。分块位置和压缩比可能与 GNU 不同。gunzip 解压时该参数无效果。压缩与解压的 `--synchronous` 分别在 Windows 和 Unix 为暂存文件使用 FILE_FLAG_WRITE_THROUGH 和 O_SYNC，标准输出不受影响。保留发布前的 sync_all，未做物理断电测试。
* **已移除内置 chmod 和 FLASH_SH_CHMOD_COMPAT。** 脚本中的 `chmod` 交给 PATH 中的外部程序，未安装时返回 127，可能触发 `set -e`。Windows 下只为运行脚本时可用 `fsh script.sh`。Windows 的 `install -m` 仍拒绝，`stat -c %U:%G` 查询 SID，无法解析时显示 UNKNOWN。%u、%g 留给 Unix。
* `cp --reflink=never` 走读写循环，auto 允许普通复制，always 明确拒绝。拒绝 `cp -i` 覆盖沿用项目的 9.7 回归约定返回 1，本机 9.0 返回 0。
* `awk --csv` 支持跨行和引号内逗号，FS/RS 不控制 CSV 分隔。普通 `-F,` 仍按逗号切分。`sed --sandbox` 在执行前拒绝脚本读写及外部执行，不限制命令行指定的输入、脚本文件和原地编辑。`sed -u` 即时输出，依赖末行的地址仍须等到能判定末行。
* 内置 jq 的数字 length 按数值取绝对值，固定参照 1.7.1 对 `-0` 的 `[., -., length]` 输出为 `[-0,0,0]`。模块和 `--stream` 请使用外部 jq，取消 `FLASH_SH_JQ=builtin`，确保 PATH 可找到真实程序。

## 证据与门槛

[参照表](applet-v2.6-refs.json) 保留首轮 72 个入口（含已退役的 chmod）的实现、运行时、模块、版本与哈希。$GIT 表示 PortableGit 根目录，$JQ 表示单独的 jq 目录。egrep、fgrep、gunzip 是脚本包装，分别调用 grep 或 gzip。路径别名使用 cygpath 对应方向。envsubst、rev 无本机参照，仍运行 fsh 并单列跳过。

[选项索引](applet-v2.6-options.csv) 现在覆盖 71 个入口、64 条共享规则。旧版 947 行移除 chmod 的 14 行，其中 1 行是原先未核对的 --recursive。现有 933 行中，896 行 partial、13 行 recognized、24 行 unsupported、0 行 unverified。没有任何一项仅凭单例标记为 full。partial 的含义限定在所列样例，不能由此推断全部组合、平台或版本一致。

### 逐参数验证

原先待验证的 708 项中，剩余的 707 项在 [用例表](../../tests/compat-edge/option-cases.txt) 展开。每项独立执行，按 `effect:命令 参数` 查 [Windows 实测快照](option-effects-v2.6.json) 和 [外部对照差异](option-diffs-v2.6.json)。快照记录退出码、标准输出、诊断和文件变化。特例按字段验证，例如压缩头与解压数据、随机文件类型、追加后 tail 的输出、符号链接或实际操作系统权限拒绝。用例表使用 @ 代表当前选项的第一次替换，CSV 不参与执行。

| 逐项结果 | 条数 | 范围 |
|---|---:|---|
| 对照字段一致 | 543 | 同一个样例通过，部分错误场景双方都会拒绝 |
| 仅标准错误不同 | 88 | 其中包括 egrep 和 fgrep 包装器的警告 |
| 其他差异 | 53 | 退出码、标准输出或文件变化，部分同时有诊断差异 |
| 仅本机断言 | 23 | uname 11、tail 4、ln 4、stat 2、envsubst 2 |

684 项外部对照使用独立目录，C 区域、UTC 和固定输入。路径前缀、随机名、版本号与部分机器字段规范化。gzip 大样例核对解压字节并比较压缩长度。差异包括普通 cp 修改时间、du 占用、wc 在 C 区域的中文词数、交互拒绝覆盖的退出码。未赋予符号链接权限的系统只能核对拒绝分支。索引不穷举外部工具所有参数。新登记项仍需独立样例才能移出 unverified。

[运行器](https://github.com/matrixheaven/fsh/blob/ee2f4ae/tests/compat-edge/applets26.py) 独立维护命令，与 [历史 CSV](applet-v2.6-baseline.csv) 做只读核对。A005、A098、B005、C001 随 chmod 退役，其余编号保持不变。每例重建目录，固定 C 区域、UTC、输入与夹具时间。内置 jq 强制启用，原生 Windows jq 以 -b 禁止写出 CRLF。原始字节按十六进制存入 target/audit26，包含本机路径，不能直接提交。另按字段比较 gzip 解压内容、原名与时间，随机名约束、实际路径、管道状态、退出码、诊断类别及次数、目录树、硬链接、适用模式和目标时间。[差异门槛](applet-v2.6-diffs.json) 只允许当前记录的字段差异，新增差异会令 --pinned 失败。差异减少后应收紧该表。

| 集合 | 样本 | 本轮所比较字段一致 | 有差异 | 跳过参照 |
|---|---:|---:|---:|---:|
| A 历史 | 106 | 91 | 13 | 2 |
| B 每个入口的边界或错误 | 71 | 14 | 55 | 2 |
| C 新增正常和组合 | 12 | 11 | 1 | 0 |

B 包含不同实现的无效参数诊断和退出码。保留差异明细，不用相等数量推算总体兼容率。

### 首轮 28 个差异的去向

| ID | 任务与处理 |
|---|---|
| A001、A024 | S140，引号 CSV 分列通过 |
| A027、A073、A076–A080、A104–A107 | S132–S135，列表、头字段、后缀、递归、混合失败及冲突通过 |
| A030、A057、A088、A092 | S136、S137、S139、S141，创建父目录、时间、复制和脚本限制通过 |
| A005、A098、A085 | A005 和 A098 已退役，Windows install -m 仍拒绝 |
| A084 | S137，系统返回真实组名，MSYS 对照显示 UNKNOWN |
| A034、A086、A087、A095 | S148，目录显示、颜色、身份和时间 |
| A014、A066 | S149，换行工具双文件模式 |
| A101 | S145，本机 coreutils 9.0 缺该参数，保留 fsh 的 --total=only |

另有 A016、A021 的包装器警告，A081 的坏包诊断行数及 A064 的宿主标识差异。A090 不证明并发限制生效，留给 S144。

### 专项验证

* Rust 串行 247 项通过。新增 [三入口回归](../../tests/applets_v26.rs) 使用空 PATH、文件、-c 和单帧 standby，覆盖默认及禁用进程内两种方式。
* [行为回归](../../tests/compat-edge/behavior26.py) 核对 GNU gzip 双向读写、时间越界、恶意文件名、损坏流与保护旧文件、递归和硬链接、目标占用、跨卷移动、权限与 ACL、CSV、sed 延迟、grep、真实 argv、xargs 并发峰值 2 及退出 255 后停止派发。Windows 文件时间格式为九位小数，NTFS 底层单位 100 ns，Unix 通过系统接口读取纳秒字段，实际精度取决于文件系统。
* [ConPTY 和强制终止](../../tests/windows/gzip_v26.py) 验证拒绝和同意替换，写入期间终止不留临时文件。磁盘满通过测试专用短写后返回 StorageFull 模拟。Windows 实测目录联接环通过，创建普通符号链接遇到 WinError 1314，损坏链接及 touch -h 留待有权限的环境。Linux 的 GitHub CI 已通过首轮提交的 Rust 测试和 Bash 对照，本机未运行 Linux 专项 Python 脚本。
* 超过 4 GiB 的单成员流用 Python gzip 分块回读，内置列表得到 4,294,967,299 字节，Windows 解码进程峰值工作集 5,378,048 字节。
* awk-gawk 既有 61 例通过，CSV 扩展另跑。jq 1.7.1 固定 181 例、聚焦 24 例通过。种子 761 的 2,537 个生成用例差异由 44 降至 0。修复 30 个多文件读取与错误返回、9 个 NaN、Infinity 与孤立低代理项解析、5 个极值取余。扩展集只比较退出码、stdout 字节及 stderr 是否为空，不要求诊断逐字一致。完整 jq 仍可按上文选择。扩展集差分不计入历史通过数。

### 复跑

以下 PowerShell 命令假定单独准备了参照表对应的 jq.exe 和 PortableGit。省略 --pinned 可用其他版本探索，--id A027 可定位单例。生成器仅在有意同步索引时运行。

```powershell
cargo build --release --locked -j 2
cargo test --locked -j 2 -- --test-threads=1
$fsh = "target/release/flash-sh.exe"
$jq = "target/s56-jq-ref/jq.exe"
python -B tests/compat-edge/applets26.py $fsh --jq $jq --pinned
python -B tests/compat-edge/option_effects.py $fsh --compare
python -B tests/compat-edge/option_effects.py $fsh --id "wc -w"
python -B tests/compat-edge/behavior26.py $fsh --jq $jq
python -B tests/windows/gzip_v26.py $fsh
python -B tests/compat-edge/gzip_large.py $fsh
python -B tests/windows/interop_v23.py $fsh
bash -c 'bash tests/awk-gawk/run.sh "$PWD/target/release/flash-sh.exe"'
$env:PATH = "$(Resolve-Path (Split-Path $jq));$env:PATH"
python -B tests/jq/run.py $fsh
python -B tests/jq/edge_run.py --flash $fsh --jq $jq --focused tests/jq/edge_cases.json --json target/v26-focused.json
python -B tests/jq/edge_run.py --flash $fsh --jq $jq --json target/v26-jq.json
```
