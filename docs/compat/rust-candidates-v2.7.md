# 哪些 Rust 实现值得复用

[返回 Roadmap 2.7 · 第六批](../ROADMAP-v2.7.md#reuse) · [2.6 对照结果](applets-v2.6.md) · [164 条复核表](option-review-v2.7.csv)

**初筛结论**　优先尝试用现成库减少重复工作。第一轮让 diffy 校验补丁、拿 uutils 的 wc 对照中文计数、用 sysinfo 评估缺少的系统信息。已有 awk、sed、jq、gzip 和文件操作继续保留。若实测出现行为退化、收益不明显或维护成本增加，保留现有实现。

本页核对了 14 个 GitHub 项目的文档、清单或关键源码。链接固定到查阅时的具体提交，便于复核。包含已经使用的 flate2。**本次只读审阅，未编译外部候选，也未做性能或兼容性对跑。** 下文是选择实验对象的理由，不能据此声称任何项目在本机更快、更小或兼容性更高。

## 第一轮只做三个小实验

| 问题 | 现有能力 | 最小实验 | 停止条件 |
|---|---|---|---|
| diff 输出不同，应用后是否一样 | [内置 diff](../../src/applets/diff.rs) 有上下文格式差异 | 用 [diffy 的字节接口](https://github.com/bmwill/diffy/blob/eba5e533f3c385a9740bb446c7e0995ae50ca062/src/lib.rs#L328-L336)在测试侧应用统一格式补丁，比较原始目标字节。`diff -c/-C` 单独用支持上下文格式的 patch 参照。加入 CRLF、缺末行换行和故意损坏的补丁 | 如果用库只能验证部分语法，限定为辅助校验，保留独立参照。测试依赖不得进入正式二进制 |
| `wc -w` 在 C 区域的中文词数不同 | [fsh 计数逻辑](../../src/applets/text.rs)有 Reader、显式上下文和内存快路径 | 先用[现有用例](../../tests/compat-edge/option-cases.txt)的 `a b 中文\nxyz\n`（[fsh 快照](option-effects-v2.6.json)返回 4），将同一份原始字节交给 fsh、固定 GNU wc 和 [uu_wc](https://github.com/uutils/coreutils/blob/1df3724a866f11d5bfc91e3cc25ec83fe49d537f/src/uu/wc/src/wc.rs#L65-L104)。对照 C、UTF-8、跨缓冲区、NUL、非法字节、`--files0-from` 和 stdin。记录三方具体数字 | 若小改本地词边界即可通过，或上游使用系统 locale 无法表达会话设置，保留本地实现。不得因这一项结果引入整套 coreutils |
| Windows 缺少 ps、df、free | 当前没有对应 applet | 用 [sysinfo](https://github.com/GuillaumeGomez/sysinfo/blob/734e349ae13f1dd7772e1dafb1f600b80b078a74/README.md) 的 [system、disk 特性](https://github.com/GuillaumeGomez/sysinfo/blob/734e349ae13f1dd7772e1dafb1f600b80b078a74/Cargo.toml#L15-L90)做仓库外最小样例。用已知 PID、固定卷和相邻时间的系统读数区分可用与空闲内存、卷剩余与用户可用空间。核实受限进程、刷新代价与体积 | 系统命令已够用、数据定义不清、需要后台轮询或引入成本过高，先交付使用指引。通过也须走新增工具评审 |

## 按入口取舍

| 对象与固定证据 | 适合验证的部分 | 先不搬入核心的理由与复核方法 |
|---|---|---|
| [uutils/coreutils](https://github.com/uutils/coreutils/blob/1df3724a866f11d5bfc91e3cc25ec83fe49d537f/README.md) | wc、sort、du、ls、stat、cp、mv 分开测。优先取 C 区域计数、排序、硬链接和元数据反例 | [uu_wc 有独立 crate](https://github.com/uutils/coreutils/blob/1df3724a866f11d5bfc91e3cc25ec83fe49d537f/src/uu/wc/Cargo.toml)，仍依赖参数解析与国际化，并直接使用[标准输入](https://github.com/uutils/coreutils/blob/1df3724a866f11d5bfc91e3cc25ec83fe49d537f/src/uu/wc/src/wc.rs#L806)和[标准输出](https://github.com/uutils/coreutils/blob/1df3724a866f11d5bfc91e3cc25ec83fe49d537f/src/uu/wc/src/wc.rs#L1158)。逐个比较适配成本。cp 必须另过拒绝覆盖、短写、跨卷和 Windows 链接测试 |
| [uutils/findutils](https://github.com/uutils/findutils/blob/588039b6aa9d39cea06ff16c8d22511ca4462ee2/README.md) | find 的表达式与批处理边界，xargs 的参数长度、并行和取消 | [xargs 直接构造子进程](https://github.com/uutils/findutils/blob/588039b6aa9d39cea06ff16c8d22511ca4462ee2/src/xargs/mod.rs#L511)，先做外部对照。若不能复用 fsh 的命令选择、路径转换、空 PATH 和作业清理，保留自研执行层 |
| [uutils/diffutils](https://github.com/uutils/diffutils/blob/a6ea74bf3ec268d7fa1d957df57e9c7ac7a388f5/src/lib.rs) 与 [diffy](https://github.com/bmwill/diffy/blob/eba5e533f3c385a9740bb446c7e0995ae50ca062/src/lib.rs#L324-L336) | 前者有上下文和统一格式输出接口，后者有按字节应用补丁和三方合并接口 | 对 diff、cmp 分开复测。算法库本身不能证明具备 `patch` 或 `diff3` 的文件写入、拒绝文件、冲突标记和退出码语义 |
| [uutils/grep](https://github.com/uutils/grep/blob/92e9fe8a5ad0746c4cf374cff6ced2c3ba68622a/README.md#L59-L64) 与 [ripgrep 的 grep-searcher](https://github.com/BurntSushi/ripgrep/blob/496a9db8afade4e21334133af92fabff15f7cf4e/crates/searcher/src/lib.rs) | 前者对照 GNU 方言，后者可把搜索、匹配与输出拆开 | 核查区域、二进制、CRLF、NUL、上下文、提前退出和内存。`rg` 默认搜索范围不能直接代替 grep。只在单个搜索环节胜出时评估库复用 |
| [uutils/sed](https://github.com/uutils/sed/blob/92f84dd600f99cd761cc800390337dc7cea79de3/docs/src/extensions.md#L65-L76) | 用不同实现比较脚本解析与流处理 | 上游列出字节模式下反向引用限制。先跑 `LC_ALL=C`、反向引用、`-i`、`-u`、`-z`、`--sandbox`、备份与中断保护。任一现有承诺倒退都保留内置 |
| [uutils/awk](https://github.com/uutils/awk/blob/da0c9796d51212b3a199a71144f67220d7a077bc/README.md#L17-L24) | 语法、表达式、CSV 和正则的外部对照 | 该提交的入口会[初始化 C 运行库区域](https://github.com/uutils/awk/blob/da0c9796d51212b3a199a71144f67220d7a077bc/src/lib.rs#L44-L82)且[跳过解释器析构](https://github.com/uutils/awk/blob/da0c9796d51212b3a199a71144f67220d7a077bc/src/lib.rs#L217-L221)。这种一次性 CLI 的取舍不宜直接进入长驻进程。先比 61 例和 CSV，隔离资源后再考虑更小的模块 |
| [jaq](https://github.com/01mf02/jaq/blob/4995e17b4e9ed5b5125d5631547cacfc49d93b12/README.md#L16-L27) 与 [jaq-core](https://github.com/01mf02/jaq/blob/4995e17b4e9ed5b5125d5631547cacfc49d93b12/jaq-core/src/lib.rs) | jq 过滤器编译与执行，CLI 与库分测 | 保留现有 181、24、2,537 三组分母。另测错误状态、非有限数、负零、模块、流、原始输出和内存。严格补全数据解析独立维护。支持更多格式不能抵消现有 jq 语义退化 |
| [flate2](https://github.com/rust-lang/flate2-rs/blob/3ba1d3d360334104c4066dd228df3d2e052bfaa3/README.md#L77-L91) 与 [zlib-rs](https://github.com/trifectatechfoundation/zlib-rs/blob/c627d8b5affe30d8b9973877f09cec07f843068e/README.md) | [fsh 已用 flate2](../../Cargo.toml)，只需比较现有后端与可选压缩后端 | 用相同 gzip 外层比较吞吐、等级、压缩率、内存、体积、损坏流、拼接成员和 `--rsyncable`。保留[本地 gzip](../../src/applets/gzip.rs)的文件保护、时间、原名、同步写与状态处理 |
| [sysinfo](https://github.com/GuillaumeGomez/sysinfo/blob/734e349ae13f1dd7772e1dafb1f600b80b078a74/Cargo.toml) 与 [minus](https://github.com/AMythicDev/minus/blob/e959fd132feee1bee110ab515b397e290e71baa0/README.md#L14-L31) | 分别考虑系统读数和交互帮助分页 | 两个独立决定。分页只在终端验证，重定向应直通。另测缩放、中文宽度、取消、断管与控制台模式恢复。完整 `less` 用外部工具 |
| [oc-rsync](https://github.com/oferchen/rsync/blob/e7759d2e8c0eb879ee73be0f51ee04d6a22e88ef/README.md#L256-L269) | 只评估用户显式选择的独立可执行程序 | 上游列出 Windows 的守护模式、ACL 和链接限制。先在临时树做本地预演、冲突与属性核验。记录[许可声明](https://github.com/oferchen/rsync/blob/e7759d2e8c0eb879ee73be0f51ee04d6a22e88ef/Cargo.toml#L264)，独立评估再分发，不将同步协议塞入 fsh |

## 每个候选单独留一份决定

1. 记录命令、具体场景、现有失败 ID 和目标平台。注明上游提交、依赖特性、许可证、需要保留的声明及本地修改量。不得把多个命令合成一次投票。
2. 用相同夹具分别执行 fsh、固定参照和候选。每方重建工作目录。分别记录修复、保持、退化、跳过，附最小反例。两个 Rust 实现结果一致仍需独立证据。
3. 审查边界。能否注入 I/O、cwd、环境、locale、取消和错误处理？能否释放线程、句柄和内存？若依赖全局进程状态或必须改动大量上游私有代码，优先外部绑定。
4. 用同一工具链比较完整发布构建前后字节、依赖、冷启动、管道吞吐、空闲与峰值、长期维护投入。计入适配代码、第三方声明和补丁跟进。只有 CLI 对照数据时，不推断嵌入后的体积。
5. 在**保留自研、仅作测试、复用库、外部绑定、暂缓**中选一项，记录理由、回退方法和重新评估的触发条件。结果相当时保留现状。后续上游版本变动只重开受影响的条目。
