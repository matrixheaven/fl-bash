use super::{history, insert, remove_active, state, Entry};
use crate::shell::{Io, Shell, R};
use std::{fs, io::Write, path::PathBuf, sync::Arc};

#[derive(Default)]
struct Options<'a> {
    list: bool,
    reverse: bool,
    unnumbered: bool,
    substitute: bool,
    editor: Option<&'a str>,
}

fn parse(mut args: &[String]) -> Option<(Options<'_>, &[String])> {
    let mut opts = Options::default();
    while let Some((arg, rest)) = args.split_first() {
        if arg == "--" {
            args = rest;
            break;
        }
        if !arg.starts_with('-') || arg.parse::<isize>().is_ok() {
            break;
        }
        args = rest;
        if arg == "-e" {
            let (editor, rest) = args.split_first()?;
            opts.editor = Some(editor);
            args = rest;
            continue;
        }
        if arg == "-" {
            return None;
        }
        for c in arg[1..].chars() {
            match c {
                'l' => opts.list = true,
                'r' => opts.reverse = true,
                'n' => opts.unnumbered = true,
                's' => opts.substitute = true,
                _ => return None,
            }
        }
    }
    if opts.substitute && (opts.list || opts.editor.is_some()) || args.len() > 2 {
        return None;
    }
    Some((opts, args))
}

fn select(entries: &[Entry], arg: &str) -> Option<usize> {
    if arg.parse::<isize>().is_ok() {
        super::number(arg, entries.len())
    } else {
        entries.iter().rposition(|e| e.starts_with(arg))
    }
}

struct Draft(PathBuf);
impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn edit(sh: &mut Shell, io: &mut Io, editor: Option<&str>, source: &str) -> R<Option<String>> {
    let path = std::env::temp_dir().join(format!("fsh-fc-{}.sh", crate::shell::random_alnum(20)));
    let mut file = match crate::shell::open_private_temp_file(&path) {
        Ok(f) => f,
        Err(e) => {
            sh.errf(io, format_args!("fc: {e}"));
            return Ok(None);
        }
    };
    let draft = Draft(path);
    let written = writeln!(file, "{source}");
    drop(file);
    if let Err(e) = written {
        sh.errf(io, format_args!("fc: {e}"));
        return Ok(None);
    }
    let editor = editor
        .map(str::to_owned)
        .or_else(|| sh.get_str("FCEDIT").filter(|v| !v.is_empty()))
        .or_else(|| sh.get_str("EDITOR").filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "vi".to_owned());
    if editor.trim().is_empty() {
        return Ok(None);
    }
    let cmd = format!(
        "{} {}",
        editor,
        crate::builtins::shell_quote(&crate::path::to_posix(&draft.0))
    );
    let status = sh.run_source_incremental(&cmd, io, false, false, Some("fc"))?;
    if status != 0 || crate::proc::interactive_interrupt() {
        sh.errf(io, format_args!("fc: editor failed (status {status})"));
        return Ok(None);
    }
    let text = match fs::read_to_string(&draft.0) {
        Ok(text) => text,
        Err(e) => {
            sh.errf(io, format_args!("fc: {e}"));
            return Ok(None);
        }
    };
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    if text.trim().is_empty() || text.trim() == source.replace("\r\n", "\n").trim() {
        sh.errmsg(io, "fc: edit cancelled");
        return Ok(None);
    }
    Ok(Some(text.trim_end_matches('\n').to_owned()))
}

pub(crate) fn fc(sh: &mut Shell, args: &[String], io: &mut Io) -> R<i32> {
    let Some((opts, mut args)) = parse(args) else {
        sh.errmsg(
            io,
            "fc: usage: fc [-lnr] [-e editor] [first [last]] | fc -s [old=new] [command]",
        );
        return Ok(2);
    };
    let substitution = if opts.substitute {
        args.first().and_then(|s| s.split_once('='))
    } else {
        None
    };
    if let Some((old, _)) = substitution {
        if old.is_empty() {
            return Ok(2);
        }
        args = &args[1..];
    }
    if opts.substitute && args.len() > 1 {
        return Ok(2);
    }
    let entries: Vec<_> = state(sh)
        .into_iter()
        .flat_map(|h| {
            h.entries
                .iter()
                .filter(|e| !h.active.as_ref().is_some_and(|a| Arc::ptr_eq(e, a)))
        })
        .cloned()
        .collect();
    if entries.is_empty() {
        if opts.list && args.is_empty() {
            return Ok(0);
        }
        sh.errmsg(io, "fc: no history");
        return Ok(1);
    }
    let end = entries.len() - 1;
    let first = args.first().map_or(
        Some(if opts.list {
            end.saturating_sub(15)
        } else {
            end
        }),
        |s| select(&entries, s),
    );
    let last = args
        .get(1)
        .map_or(if opts.list { Some(end) } else { first }, |s| {
            select(&entries, s)
        });
    let Some((first, last)) = first.zip(last) else {
        sh.errmsg(io, "fc: history specification out of range");
        return Ok(1);
    };
    let mut range: Vec<_> = (first.min(last)..=first.max(last)).collect();
    if opts.reverse ^ (first > last) {
        range.reverse();
    }
    if opts.list {
        for i in range {
            if !opts.unnumbered {
                io.outf(format_args!("{}", i + 1));
            }
            io.outf(format_args!("\t {}\n", entries[i]));
        }
        return Ok(0);
    }
    if history(sh).replaying {
        sh.errmsg(io, "fc: recursive execution");
        return Ok(1);
    }
    let mut source = range
        .iter()
        .map(|&i| entries[i].as_ref())
        .collect::<Vec<_>>()
        .join("\n");
    let h = history(sh);
    remove_active(h);
    h.replaying = true;
    let result = (|| {
        if let Some((old, new)) = substitution {
            source = source.replace(old, new);
        } else if !opts.substitute && opts.editor != Some("-") {
            let Some(edited) = edit(sh, io, opts.editor, &source)? else {
                return Ok(1);
            };
            source = edited;
        }
        insert(sh, &source, false);
        io.errf(format_args!("{source}\n"));
        sh.run_source_incremental(&source, io, false, false, Some("fc"))
    })();
    history(sh).replaying = false;
    result
}
