# fsh 内置补全规则 v1

[applet 清单](applets.json) · [Shell 入口](shell.json) · [外部命令](external.json) · [构建校验器](build.rs)

三个 JSON 数组是唯一的内置规则源。每个对象可以单独保存为 UTF-8 JSON 文件进行离线预览。开发版用以下命令从仓库根目录核对结果。

```bash
fsh --completions query --line 'git ch' --json
fsh --completions query --line 'git ch' --file completions/external.json --json
fsh --completions query --line 'nproc --ignore=' --json
```

`--file` 只读取显式指定的文件，限 64 KiB，必须包含匹配的规则。预览沿用内置来源标签以便逐字段对照。这里的独立包指单条 JSON 数据，不包含安装、签名和网络更新。作者工具和用户目录加载见 [S85–S86](../docs/ROADMAP-v2.4.md#local)。

## 数据格式

```json
{
  "schema": 1,
  "command": "ship",
  "files": "never",
  "subcommands": [
    {
      "name": "deploy",
      "description": "部署项目",
      "options": [
        {"name": "--region", "values": ["eu", "us"]},
        {"name": "--config", "takes": "file", "repeatable": true},
        "--quiet", "--verbose"
      ],
      "exclusive": [["--quiet", "--verbose"]]
    }
  ]
}
```

| 字段 | 含义 |
|---|---|
| `schema`、`command`、`files` | 必填。版本为数字 1。命令名使用小写 ASCII 字母、数字和短横线。路径策略为 `paths`、`directories` 或 `never` |
| `aliases` | 共用这份规则的入口名。不会创建 Shell 别名 |
| `subcommands` | 一层子命令对象。命中后使用该层的选项、互斥组和位置值，可带 `description` |
| `options` | 无值开关直接写字符串。对象使用 `name` 和可选的 `description`、`repeatable`、`takes` 或 `values`。非重复项按已使用的拼写过滤 |
| `takes`、`values` | 二选一。前者为 `text` 或 `file`。后者为建议值数组，不限制实际输入。`attached: true` 表示仅在等号后给出值，如 `ls --color=auto` |
| `exclusive` | 同一层已声明选项的互斥组数组 |
| `positions` | 静态位置候选，如 `gh pr` 的动作或 `shopt` 的选项名 |

`--` 后停止建议选项。参数值和位置候选按字面前缀匹配，沿用编辑器引用与后缀保护。没有静态命中时按路径策略回退。规则不运行脚本，不能指定外部查询源。构建校验字段、候选长度、控制字符、选项取值、重复名、互斥引用与段大小。重复 JSON 键另由 CI 检查。

## 覆盖范围

维护者为本仓库 fsh 补全维护者。各项只覆盖 JSON 中列出的拼写和参数位置。新增或调整命令时同时维护数据和 [catalog.py](../tests/completions/catalog.py) 的正反例。

- **72 个 applet 共 65 条规则**。五组共享规则分别为 awk/gawk、cygpath/unixpath/winpath、dos2unix/unix2dos、grep/egrep/fgrep、md5sum/sha256sum。每个入口都对照 `--applets`，检查选项集合、无效前缀 `--invalid-24` 和 `--` 后的回退。expr、yes 无建议开关。gzip 和 gunzip 分开维护。外部 jq 或其他外部工具实际被选中时，交互跳过同名 applet 规则。
- **7 个 Shell 入口共 6 条规则**。fsh 与 flash-sh 共享。cd 保留目录过滤，help、set、shopt、complete 提供部分选项或名称。仅针对常用位置，未模拟完整的 Shell 语法或所有组合。
- **10 个外部命令**。版本为参考环境，不要求用户安装相同版本。除 uv 核对上游固定标签源码外，其余来自本机版本和帮助。测试使用空 PATH，不启动这些工具。

| 工具 | 参考版本 | 已覆盖的代表位置 | 未覆盖示例 |
|---|---|---|---|
| git | 2.56.1.windows.2 | -C、-c、checkout、commit、switch、本地引用和远程名 | Git 自定义别名 |
| gh | 2.108.0 | pr、repo、issue 等动作 | 远端对象、动作下的选项 |
| node | 22.23.5 | 输入类型、预加载、脚本前参数 | V8 参数、模块清单 |
| npm | 10.9.9 | install、ci、run、publish、scripts | 包名 |
| pnpm | 12.31.0 | add、install、run、过滤参数、脚本名 | 工作区包 |
| python | 3.12.10 | -m 常见模块、解释器参数 | 环境模块发现、脚本参数 |
| pip | 25.0.1 | install、list、freeze、需求文件 | 索引、安装包清单 |
| uv | [0.8.15](https://github.com/astral-sh/uv/blob/0.8.15/crates/uv-cli/src/lib.rs) | sync、run、pip、python | 环境与依赖发现 |
| cargo | 1.100.1 | build、run、test、消息格式、显式目标 | 工作区、目标自动发现 |
| winget | 1.30.320 | install、search、upgrade、安装范围 | 软件源、包 ID |

[项目补全](../docs/MODERN_TERMINAL.md#在项目中补全)由 Rust 固定绑定。JSON 只能提供静态规则。`query --project` 可预览内置项目来源，不加载外部规则。Git 需要用户显式启用。

## 构建和复验

`cargo build --release --locked` 使用构建依赖 serde_json 读取仓库数据。依赖缓存齐全时可加 `--offline`。生成器不请求网络，不运行 Node、Python 或 Git。索引按名称排序，每项为两个小端 u16 偏移。规则体保留 JSON 标点，字符串由 0xff 和池偏移替代，段内以零字节分隔。按命令二分查找后，仅还原命中记录，复用已有 JSON 解析器。三个段分别限制在 65,535 字节以内。

```powershell
cargo test --locked -j 2 -- --test-threads=1
python tests/completions/packed.py target/release/flash-sh.exe
python tests/completions/catalog.py target/release/flash-sh.exe
python tests/windows/completion_v24.py target/release/flash-sh.exe
python tests/completions/project.py target/release/flash-sh.exe
python tests/windows/project_v24.py target/release/flash-sh.exe
```

`packed.py` 独立重建三个段并逐字节比较。Rust 单测核对规则解码和 applet 清单。离线测试比较源数组、单命令文件和内置输出，Windows 测试检查真实 argv、取消、撤销、选项来源和窄屏选择。
