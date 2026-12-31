//! Keep syntax and long help together so both forms describe the same subset.
use super::{Io, Shell, BUILTINS, usage_opt};

fn topic(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "help" => ("[-s] [--] [name ...]",
            "List builtins and applets, or show help for exact topic names.\n\
             Use help --support set|shopt NAME for full, partial, recognized or rejected.\nUse -s for syntax only. A missing topic returns status 1.\n内置工具可用 help grep 或 grep --help 查看示例，用 help -s grep 只看用法。\n-h 在部分工具中另有含义，如 ls -h 显示易读的文件大小。"),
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
                io.out(detail);
                io.out("\n");
            }
        } else if let Some(code) = crate::applets::help::show(name, short, io) {
            if code != 0 { return code; }
        } else {
            sh.errf(io, format_args!("help: no help topics match '{}'", name));
            status = 1;
        }
    }
    status
}
