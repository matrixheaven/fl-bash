//! Keep help lookup independent of package state and provider initialization.
use crate::messages::tr;

const TOPICS: &[(&str,&str,&str,&str)] = &[
    ("recommend [--all] [--json | --select | --details]", "按本机工具推荐补全包。--details 显示版本、限制和跳过的目录类型。--all 包含已有规则，--select 可勾选并预览后再确认。", "Find packages for local tools. --details shows versions, limits and skipped directory types. --all includes existing rules. --select opens a picker with a preview.", "recommend --select"),
    ("list", "列出补全包、版本和启用状态。", "List packages, versions and activation status.", "list"),
    ("search TERM", "按关键词筛选本地目录中的补全包。", "Search the local catalog by keyword.", "search rust"),
    ("info NAME", "查看来源、版本、适用平台和限制。", "Inspect source, versions, platforms and limitations.", "info rustc"),
    ("catalog refresh [--file JSON SIG]", "更新并验证官方目录。--file 从本地目录文件和签名离线导入。", "Refresh and verify the official catalog. --file imports a local catalog and signature offline.", "catalog refresh"),
    ("install NAME[@VERSION]... [--offline DIR] [--dry-run] [--yes] [--switch-source]", "安装指定包或 @分组。--exclude a,b 排除包，--dry-run 预览，--yes 确认分组，--switch-source 允许更换来源。", "Install packages or an @group. --exclude a,b omits packages. Preview with --dry-run, confirm groups with --yes and allow source changes with --switch-source.", "install rustc --dry-run"),
    ("update [NAME] [--dry-run] [--yes] [--switch-source]", "更新指定包或全部可更新的包。先用 --dry-run 查看变化。", "Update one package or all eligible packages. Preview changes with --dry-run.", "update --dry-run"),
    ("enable NAME", "启用已安装的补全包。", "Enable an installed package.", "enable rustc"),
    ("disable NAME", "停用补全包，保留本地文件。", "Disable a package and keep its files.", "disable rustc"),
    ("pin NAME", "固定当前版本，阻止自动升级。", "Pin the current version to prevent upgrades.", "pin rustc"),
    ("unpin NAME", "解除版本固定，允许后续更新。", "Allow future updates to a pinned package.", "unpin rustc"),
    ("rollback NAME", "切回保留的上一版本。", "Switch to the retained previous version.", "rollback rustc"),
    ("remove NAME", "移除指定补全包。", "Remove a completion package.", "remove rustc"),
    ("prune [--dry-run]", "清理不再引用的包文件。--dry-run 只预览。", "Clean up unreferenced package files. Preview with --dry-run.", "prune --dry-run"),
    ("export (--lock / --bundle) PATH", "--lock 导出版本清单，--bundle 导出离线包。", "Write a version lock with --lock or an offline bundle with --bundle.", "export --bundle backup"),
    ("restore --offline DIR [--dry-run] [--yes] [--switch-source]", "从本地离线包恢复。先用 --dry-run 查看变化。", "Restore from an offline bundle. Preview changes with --dry-run.", "restore --offline backup --dry-run"),
    ("init COMMAND [--save]", "为自己的命令生成 JSON 规则模板。--save 写入用户目录。", "Print a JSON rule template. --save writes it to your user directory.", "init mytool"),
    ("validate COMMAND.json", "检查规则文件格式。", "Validate the rule file format.", "validate mytool.json"),
    ("test COMMAND.json", "执行规则文件内的补全测试。", "Run completion tests defined in a rule file.", "test mytool.json"),
    ("generate COMMAND (--from-help / --from-man) FILE [--save]", "根据已有帮助文本或手册文件生成规则草稿，--save 保存草稿。", "Draft rules from a saved help or manual file. Use --save to keep the draft.", "generate mytool --from-help help.txt"),
    ("provider ACTION NAME [--exe ABSOLUTE_PATH]", "管理动态补全。enable 启用，disable 停用，clear 清缓存。git、wsl、docker 启用时需要绝对路径，ssh 无需指定。", "Manage dynamic completions. Use enable, disable or clear. Enabling git, wsl or docker requires an absolute executable path. ssh needs no path.", "provider enable ssh"),
    ("rank show / clear", "查看或清除补全排序记录。", "Show or clear completion ranking history.", "rank show"),
    ("query --line TEXT [--cursor UTF8_BYTES] [--match prefix/fallback/fuzzy] [--live] [--project] [--fixture FILE / --file FILE] [--json]", "--live 按本机工具来源筛选。查看候选，光标位置按 UTF-8 字节计算。--project 启用项目数据，--json 返回结构化结果。", "List candidates at a UTF-8 byte offset. --live checks the local tool source. --project includes project data. --json returns structured results.", "query --line 'git ch'"),
    ("explain COMMAND [--live] [--fixture FILE / --file FILE] [--json]", "说明命中了哪个规则、来源和回退方式。", "Explain rule selection, source and fallback behavior.", "explain git"),
];

pub(super) fn page(topic: Option<&str>) -> Option<String> {
    use std::fmt::Write;
    let mut out = String::new();
    if topic.is_none() {
        writeln!(
            out,
            "{}",
            tr(
                "用法  fsh --completions 子命令 [参数]\n",
                "Usage: fsh --completions COMMAND [ARGS]\n"
            )
        )
        .unwrap();
    }
    for &(syntax, cn, en, example) in TOPICS {
        let name = syntax.split_whitespace().next().unwrap();
        if let Some(key) = topic {
            if key != name {
                continue;
            }
            writeln!(out, "{} fsh --completions {syntax}", tr("用法 ", "Usage:")).unwrap();
            if name == "install" {
                out.push_str("       fsh --completions install --file FILE --sha256 HEX\n       fsh --completions install github:OWNER/REPO/NAME@VERSION --sha256 HEX\n");
            }
            writeln!(out, "\n{}\n", tr(cn, en)).unwrap();
            write!(
                out,
                "{}  fsh --completions {example}",
                tr("示例", "Example")
            )
            .unwrap();
            return Some(out);
        }
        let brief = tr(cn, en).split(['。', '.']).next().unwrap();
        writeln!(out, "  {name:12} {brief}").unwrap();
    }
    if topic.is_some() {
        return None;
    }
    out.push_str(tr(
        "\n查看具体参数  fsh --completions install --help",
        "\nFor options and examples, run fsh --completions install --help",
    ));
    Some(out)
}
