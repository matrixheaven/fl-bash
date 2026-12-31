//! Keep syntax and long help together so both forms describe the same subset.
use super::{Io, Shell, BUILTINS, usage_opt};

fn chinese_topic(name: &str) -> Option<&'static str> {
    Some(match name {
        "help" => "列出内建命令和工具，或按名称查询。-s 只看用法。找不到主题时返回 1。\n用 help --support set|shopt NAME 查询支持程度。\n用 help grep 或 grep --help 查看工具示例。ls -h 等命令保留原有含义。",
        "cd" => "切换目录。不带参数时进入 HOME，cd - 返回 OLDPWD。\n-L 按逻辑路径切换，-P 解析实际路径。",
        "pwd" => "打印当前工作目录。-L 显示逻辑路径，-P 显示实际路径。",
        "pushd" => "将目录压栈或旋转目录栈。省略参数时交换栈顶两项。-n 只修改栈，不切换目录。",
        "popd" => "移除目录栈中的一项，默认为栈顶。-n 保持当前目录。",
        "dirs" => "查看目录栈。+N 从左起，-N 从右起，均从 0 计数。\n-l 显示完整路径，-p 每行一项，-v 显示序号，-c 清空。",
        "set" => "设置 Shell 选项和位置参数。-o 查看状态，+o 输出恢复命令。\n-o 名称 开启，+o 名称 关闭，-- 重设位置参数。\nnolog 仅记录兼容状态，无法关闭历史或跟踪，也不提供隐私保护。\n用 help --support set NAME 查询支持程度。",
        "shopt" => "查看或修改选项。-s 开启，-u 关闭，-q 静默查询，-p 打印恢复命令，-o 选择 set 选项。\n示例  shopt -q interactive_comments\n用 help --support shopt NAME 查询支持程度。",
        "shift" => "移除前 n 个位置参数，默认为 1。超出数量时返回 1，开启 shift_verbose 可显示原因。",
        "hash" => "缓存命令路径，需要开启 hashall。-p 指定路径，-t 显示，-d 移除，-r 清空，-l 输出恢复命令。",
        "history" => "显示历史。-c 清空，-s 添加，-d 删除指定记录或范围。\n-a 追加新记录，-n 读取未见记录，-r 全部读取，-w 覆盖写入，默认使用 HISTFILE。\nset -H 启用 !!、!$、!前缀 和 :p，set +H 关闭。shopt -s histverify 可在执行前检查展开结果。",
        "fc" => "按编号、负偏移或前缀编辑并执行历史。-l 列出，-n 隐藏序号，-r 反序，-s 直接重跑。\n编辑器依次选择 -e、FCEDIT、EDITOR、vi。空内容、未修改或编辑失败均取消。Windows 文件比较请用 fc.exe。",
        "jobs" => "列出作业。-l 包含进程号，-p 只显示进程号，-n 只显示变化，-r 运行中，-s 已停止。\nWindows 编辑期间可用 set -b 立即通知。set -m +b 在提示符处通知。",
        "fg" => "将作业转到前台并等待，默认选择 %+。需要交互作业控制。Windows 无法重新连接已分离的原生作业标准输入。",
        "bg" => "在后台恢复协作暂停的作业。默认选择 %+，需要交互作业控制。",
        "wait" => "按进程号或作业编号等待。-n 等待任一作业，-p 保存其编号，-f 等待终止而非暂停。",
        "disown" => "将作业移出当前 Shell 的管理范围。默认选择当前作业，-a 选择全部，-r 选择运行中的作业。",
        "kill" => "向作业或进程发送信号，默认 TERM。-l 列出或转换信号。Windows 支持程度取决于目标进程。",
        "read" => "将字段读入变量（默认 REPLY）或数组（-a）。-r 保留反斜杠，-d 设置分隔符。\n-n 达到数量或分隔符时停止，-N 忽略分隔符。-t 设置超时，-u 选择描述符。\n终端上 -s 隐藏输入，-p 显示提示。Windows 下 -e 开启编辑，-E 支持可编程补全，-i 设置初始文本。",
        "type" => "查看命令解析结果。-a 列出全部匹配，-f 跳过函数，-t 只显示类型。\n内置工具按文件处理。-p 显示文件或工具，-P 搜索外部文件。",
        "bind" => "设置按键绑定。-m 选择键位表，-l 列出动作，-p 或 -P 显示绑定，-q 查询动作，-f 加载文件，-r 解除绑定。",
        "compgen" => "打印候选或用 -V 存入数组。无匹配时返回 1。\n-F 调用函数并传入 compgen、前缀和空的前一个词。函数通过 COMPREPLY 返回结果。",
        "complete" => "注册 Tab 补全。-p 显示规则，-r 移除规则。未给名称时作用于所有规则。\n-D 设置默认规则，-E 用于空行，-I 用于首词。示例  complete -W 'start stop status' service",
        "clear" | "cls" => "清空 Windows 终端并请求清除滚动记录。-x 保留滚动记录。Ctrl+L 清屏并重绘当前输入，不执行命令。",
        _ => return None,
    })
}

fn topic(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "help" => ("[-s] [--] [name ...]",
            "List builtins and applets, or show help for exact topic names.\n\
             Use help --support set|shopt NAME for full, partial, recognized or rejected.\nUse -s for syntax only. A missing topic returns status 1.\nUse help grep or grep --help for examples. Some tools reserve -h, such as ls -h for human-readable sizes."),
        "cd" => ("[-L|-P] [--] [dir]",
            "Change directory. Use HOME with no argument or cd - for OLDPWD.\n\
             -L follows the logical path. -P resolves the physical path."),
        "pwd" => ("[-L|-P]", "Print the logical (-L) or physical (-P) working directory."),
        "pushd" => ("[-n] [dir | +N | -N]",
            "Push a directory or rotate the stack. No operand swaps the top two.\n\
             -n changes the stack without changing the working directory."),
        "popd" => ("[-n] [+N | -N]",
            "Remove a stack entry, normally the top one. -n keeps the current directory."),
        "dirs" => ("[-clpv] [+N | -N]",
            "Show the directory stack. Count from zero at the left (+N) or right (-N).\n\
             -l uses full paths, -p prints one per line, -v adds indices, -c clears the stack."),
        "set" => ("[-o name | +o name] [--] [arg ...]",
            "Set shell options or positional parameters. -o lists states, +o prints commands to restore them.\n\
             Use -o name to enable, +o name to disable, and -- to replace positional parameters.\nnolog stores compatibility state only. It does not disable history or tracing and offers no privacy protection.\nUse help --support set NAME to query implementation support."),
        "shopt" => ("[-pqsu] [-o] [name ...]",
            "List options, enable (-s), disable (-u), query silently (-q), or print commands (-p).\n\
             -o selects the set option names. Example: shopt -q interactive_comments\nUse help --support shopt NAME to query implementation support."),
        "shift" => ("[n]", "Discard the first n positional parameters (default 1).\n\
             An excessive count returns 1. Enable shift_verbose for a diagnostic."),
        "hash" => ("[-r] [-l] [-d | -t | -p path] [name ...]",
            "Remember command paths. -p assigns a path, -t prints it, -d deletes a name,\n\
             -r clears the table and -l prints reusable commands. Requires hashall."),
        "history" => ("[count | -c | -s words... | -d offset | {-a|-n|-r|-w} [file]]",
            "Show recent entries, clear (-c), add (-s), or delete (-d N, -N or N-M).\n\
             Append pending entries (-a), read unseen (-n), read all (-r), or overwrite (-w). Defaults to HISTFILE.\n\
             Interactive expansion defaults off. set -H enables !!, !$, !prefix and :p. set +H disables it.\n\
             Use shopt -s histverify to review expanded input before execution."),
        "fc" => ("[-lnr] [-e editor] [first [last]] | fc -s [old=new] [command]",
            "List (-l), omit numbers (-n), reverse (-r), or edit and execute by number, negative offset or prefix.\n\
             Editor order: -e, FCEDIT, EDITOR, vi. Empty, unchanged or failed edits cancel. -s replays directly.\n\
             On Windows use fc.exe for file comparison or disable this builtin with enable -n fc."),
        "jobs" => ("[-lnprs] [jobspec ...]",
            "List jobs. -l includes IDs, -p prints IDs alone, -n shows changes,\n\
             -r selects running jobs and -s selects stopped jobs.\n\
             set -b reports completion during Windows line editing. With set -m +b, reports wait for the prompt."),
        "fg" => ("[jobspec]", "Bring a job to the foreground and wait for it. Defaults to the current job (%+).\n\
             Requires interactive job control. On Windows fg cannot reconnect a native job's detached stdin."),
        "bg" => ("[jobspec ...]", "Resume cooperatively stopped jobs in the background. Defaults to %+.\n\
             Requires interactive job control."),
        "wait" => ("[-fn] [-p var] [id ...]",
            "Wait for jobs by ID or jobspec. -n waits for one job, -p stores its ID,\n\
             and -f waits for termination even if a job stops."),
        "disown" => ("[-a] [-r] [jobspec ...]",
            "Detach jobs from this shell. With no jobspec, select the current job,\n\
             all jobs (-a) or running jobs (-r)."),
        "kill" => ("[-s signal | -n number | -signal] id ... | kill -l [signal ...]",
            "Signal a job or process (default TERM). Use -l to list or translate signals.\n\
             On Windows, signal support depends on the target."),
        "read" => ("[-rs] [-e|-E] [-i text] [-p prompt] [-a array] [-d delim] [-n count|-N count] [-t seconds] [-u fd] [name ...]",
            "Read fields into names (default REPLY) or an array (-a). -r preserves backslashes.\n\
             -d changes the delimiter. -n stops at count or delimiter, -N ignores delimiters.\n\
             -t sets a timeout and -u selects a descriptor. On a terminal -s hides input and -p prompts.\n\
             Windows line editing uses -e or -E (programmable completion), with -i for initial text."),
        "type" => ("[-afptP] name ...",
            "Describe command resolution. -a lists aliases, keywords, functions, builtins, active applets and files.\n\
             -f skips functions. -t prints the kind (applets count as files).\n\
             -p prints file or applet matches. -P searches for external files."),
        "bind" => ("[-m keymap] [-l|-p|-P|-q function|-r keyseq|-f file|binding]",
            "Select a keymap with -m. List actions (-l), show bindings (-p or -P), or query one action (-q).\n\
             Load a file with -f or unbind a key with -r. Example: bind '\"\\C-g\": beginning-of-line'"),
        "compgen" => ("[-abcdfjkv] [-A action] [-W words] [-G glob] [-F function] [-X filter] [-P prefix] [-S suffix] [-V array] [--] [prefix]",
            "Print candidates or store them in an array with -V. No matches returns 1.\n\
             -F calls a function with compgen, prefix and an empty previous word. Set COMPREPLY in the function."),
        "complete" => ("[-pr] [-DEI] [-abcdfjkv] [-A action] [-W words] [-G glob] [-F function] [-X filter] [-P prefix] [-S suffix] [-o option] [name ...]",
            "Register Tab completion. -p prints rules, -r removes them. Without names these apply to all rules.\n\
             -D selects the default, -E an empty line, -I the initial word.\n\
             Short actions select aliases, builtins, commands, directories, files, jobs, keywords or variables.\n\
             Example: complete -W 'start stop status' service"),
        #[cfg(windows)]
        "clear" | "cls" => ("[-x]",
            "Clear the Windows terminal screen and request scrollback removal.\n\
             -x keeps scrollback. Ctrl+L clears the screen and redraws the current input without running it."),
        _ => return None,
    })
}

// Kept in sync with the complete option inventory by s25_option_support.
fn support(group: &str, name: &str) -> Option<&'static str> {
    Some(match (group, name) {
        ("set", "nolog") => "partial",
        ("set", "braceexpand" | "hashall" | "interactive-comments" | "noglob" | "pipefail" | "verbose")
            => "full",
        ("set", "privileged") => "rejected",
        ("set", "allexport" | "emacs" | "errexit" | "errtrace" | "functrace" | "histexpand" | "history"
            | "ignoreeof" | "keyword" | "monitor" | "noclobber" | "noexec" | "notify" | "nounset" |
            "onecmd" | "physical" | "posix" | "vi" | "xtrace") => "partial",
        ("shopt", "hostcomplete" | "mailwarn" | "noexpand_translation") => "partial",
        ("shopt", "checkhash" | "dotglob" | "extquote" | "failglob" | "globskipdots" |
            "inherit_errexit" | "interactive_comments" | "lastpipe" | "nullglob" | "patsub_replacement"
            | "shift_verbose" | "sourcepath" | "varredir_close" | "xpg_echo") => "full",
        ("shopt", "login_shell" | "restricted_shell") => "rejected",
        ("shopt", "complete_fullquote" | "force_fignore" | "globasciiranges" | "gnu_errfmt" |
            "huponexit" | "assoc_expand_once" | "autocd" | "cdable_vars" | "cdspell" | "checkjobs" |
            "checkwinsize" | "cmdhist" | "direxpand" | "dirspell" | "execfail" |
            "expand_aliases" | "extdebug" | "extglob" | "globstar" | "histappend" | "histverify" |
            "lithist" | "localvar_inherit" | "localvar_unset" | "no_empty_cmd_completion" |
            "nocaseglob" | "nocasematch" | "progcomp" | "progcomp_alias" | "promptvars" |
            "strict_line_endings" | "posix_path") => "partial",
        _ => return None,
    })
}

#[cold]
pub(super) fn run(sh: &Shell, mut args: &[String], io: &Io) -> i32 {
    if args.first().is_some_and(|s| s == "--support") {
        if args.len() != 3 || !matches!(args[1].as_str(), "set" | "shopt") {
            sh.errmsg(io, "usage: help --support set|shopt NAME");
            return 2;
        }
        let Some(level) = support(&args[1], &args[2]) else {
            sh.errf(io, format_args!("help: unknown {} option '{}'", args[1], args[2]));
            return 1;
        };
        io.outf(format_args!("{level}\n"));
        return 0;
    }
    let mut short = false;
    while let Some((arg, rest)) = args.split_first() {
        if arg == "--" {
            args = rest;
            break;
        }
        if !arg.starts_with('-') || arg == "-" { break; }
        for c in arg[1..].chars() {
            if c != 's' { return usage_opt(sh, io, "help", c); }
            short = true;
        }
        args = rest;
    }
    if args.is_empty() {
        io.out(concat!("flash-sh ", env!("CARGO_PKG_VERSION"), ": builtins: "));
        io.out(BUILTINS);
        io.out("\napplets: ");
        io.out(crate::applets::names());
        io.out("\n");
        return 0;
    }
    let mut status = 0;
    for name in args {
        if let Some((syntax, detail)) = topic(name) {
            io.outf(format_args!("{name}: {name} {syntax}\n"));
            if !short {
                io.out(if crate::messages::shell(sh, &[]) { chinese_topic(name).unwrap_or(detail) } else { detail });
                io.out("\n");
            }
        } else if let Some(code) = crate::applets::help::show(name, short, io, crate::messages::shell(sh, &[])) {
            if code != 0 { return code; }
        } else {
            sh.errf(io, format_args!("help: no help topics match '{}'", name));
            status = 1;
        }
    }
    status
}
