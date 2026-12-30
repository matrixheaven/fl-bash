//! Interactive input, configuration and state kept outside the script engine.
mod completion;
pub(crate) use completion::completion_cli;
#[cfg(windows)]
mod editor;
#[cfg(windows)]
mod modern;
#[cfg(windows)]
mod output;
#[cfg(windows)]
mod paste;
pub(crate) mod history;
mod keymap;
mod mail;
mod prompt;
mod programmable;
mod terminal;

use crate::parser::Parser;
use crate::shell::{Flow, Io, Shell};
use std::io::IsTerminal;
use std::path::PathBuf;
use terminal::{Input, Terminal};

pub(crate) use keymap::{builtin as bind_builtin, EditMode, Keymaps};
pub(crate) use programmable::{builtin as completion_builtin, CompletionState};
pub(crate) use terminal::{suppress_echo, window_size};
#[cfg(windows)]
pub(crate) use terminal::{win::write_vt, write_console};
#[cfg(windows)]
pub(crate) use output::route as route_console_output;
#[cfg(windows)]
pub(crate) use terminal::take_console_suspend;
#[cfg(windows)]
pub(crate) use terminal::edited_read;

#[derive(Default)]
pub(crate) struct Startup {
    pub force: bool,
    pub login: bool,
    pub no_rc: bool,
    pub no_profile: bool,
    pub no_edit: bool,
    pub bash_rc: bool,
    pub rc_file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mode {
    pub interactive: bool,
    prompts: bool,
    edit: bool,
}

impl Startup {
    pub(crate) fn mode(&self, reads_stdin: bool, noexec: bool) -> Mode {
        self.select(
            reads_stdin,
            noexec,
            std::io::stdin().is_terminal(),
            std::io::stderr().is_terminal(),
        )
    }

    fn select(&self, reads_stdin: bool, noexec: bool, input_tty: bool, error_tty: bool) -> Mode {
        let interactive = !noexec && (self.force || (reads_stdin && input_tty && error_tty));
        let prompts = interactive && reads_stdin && error_tty;
        Mode {
            interactive,
            prompts,
            edit: prompts && input_tty && !self.no_edit,
        }
    }

    fn start(&self, sh: &mut Shell, io: &mut Io) -> Option<i32> {
        #[cfg(windows)]
        if self.no_rc { sh.rare.get_or_insert_with(Default::default).no_user_providers = true; }
        let home = home(sh);
        if self.login {
            if !self.no_profile {
                #[cfg(unix)]
                if let Some(code) = load(sh, io, PathBuf::from("/etc/profile"), false).1 {
                    return Some(code);
                }
                if let Some(base) = &home {
                    for name in [".bash_profile", ".bash_login", ".profile"] {
                        let (loaded, code) = load(sh, io, base.join(name), false);
                        if loaded {
                            return code;
                        }
                    }
                }
            }
        } else if !self.no_rc {
            if let Some(path) = &self.rc_file {
                return load(sh, io, crate::path::resolve(&sh.cwd, path), true).1;
            }
            if let Some(base) = home {
                let name = if self.bash_rc { ".bashrc" } else { ".fshrc" };
                return load(sh, io, base.join(name), false).1;
            }
        }
        None
    }

    fn logout(&self, sh: &mut Shell, io: &mut Io, status: i32) -> i32 {
        if self.login && !self.no_profile {
            if let Some(home) = home(sh) {
                sh.status = status;
                let _ = load(sh, io, home.join(".bash_logout"), false);
            }
        }
        status
    }
}

fn home(sh: &Shell) -> Option<PathBuf> {
    sh.get_str("HOME")
        .or_else(|| sh.get_str("USERPROFILE"))
        .filter(|s| !s.is_empty())
        .map(|s| crate::path::resolve(&sh.cwd, &s))
}

fn load(sh: &mut Shell, io: &mut Io, path: PathBuf, required: bool) -> (bool, Option<i32>) {
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
            if required || err.kind() != std::io::ErrorKind::NotFound {
                sh.errf(
                    io,
                    format_args!("{}: {}", path.display(), crate::shell::io_err_text(&err)),
                );
            }
            return (false, None);
        }
    };
    let src = crate::shell::encode_raw_vec(bytes);
    let src = src.strip_prefix('\u{feff}').unwrap_or(&src);
    let old = sh.status;
    let name = crate::path::to_posix(&path);
    sh.source_depth += 1;
    sh.call_frames.push(crate::shell::CallFrame::Script {
        func: "source",
        source: name.as_str().into(),
        call_line: sh.line,
    });
    let r = sh.run_source_incremental(src, io, true, false, Some(&name));
    sh.call_frames.pop();
    sh.source_depth -= 1;
    sh.status = old;
    (
        true,
        if let Err(Flow::Exit(code)) = r {
            Some(code)
        } else {
            None
        },
    )
}

pub(crate) fn run_once(
    startup: &Startup,
    sh: &mut Shell,
    io: &mut Io,
    src: &str,
    file: bool,
) -> i32 {
    let terminal = Terminal::new(io);
    let code = startup.start(sh, io).unwrap_or_else(|| {
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        let r = sh.run_source_mode(src, io, file);
        let mut status = status_of(r, sh.status);
        if crate::proc::interactive_interrupt() {
            status = deliver_interrupt(sh, io).unwrap_or(130);
        }
        status
    });
    let code = startup.logout(sh, io, code);
    terminal.restore();
    code
}

fn status_of(r: crate::shell::R<i32>, fallback: i32) -> i32 {
    match r {
        Ok(s)
        | Err(
            Flow::Exit(s)
            | Flow::Return(s)
            | Flow::CmdAbort(s)
            | Flow::ArithAbort(s)
            | Flow::IntArith(s),
        ) => s,
        Err(_) => fallback,
    }
}

fn deliver_interrupt(sh: &mut Shell, io: &mut Io) -> Option<i32> {
    // The foreground workers have all returned before the session clears the event.
    while crate::proc::interactive_interrupt() {
        let _ = crate::proc::take_pending_signal();
    }
    // Also reset the Windows event when its signal mask became empty.
    let _ = crate::proc::peek_unignored_signal();
    sh.status = 130;
    if let Err(Flow::Exit(code)) = sh.run_trap("INT", io) {
        return Some(code);
    }
    None
}

pub(crate) fn run(startup: &Startup, mode: Mode, sh: &mut Shell, io: &mut Io) -> i32 {
    let mut terminal = Terminal::new(io);
    let remember = mode.prompts && std::io::stdin().is_terminal();
    if mode.prompts && sh.get_str("MAILCHECK").is_none() {
        let _ = sh.set_var_str("MAILCHECK", "60");
    }
    if remember {
        history::defaults(sh);
    }
    #[cfg(windows)]
    if mode.edit { keymap::load_default(sh, io); }
    let code = if let Some(code) = startup.start(sh, io) {
        code
    } else {
        terminal.restore();
        if remember { history::load(sh); }
        let code = loop_commands(&mut terminal, mode, sh, io, remember);
        if remember { history::save(sh, io); }
        code
    };
    terminal.restore();
    let code = startup.logout(sh, io, code);
    terminal.restore();
    code
}

fn loop_commands(terminal: &mut Terminal, mode: Mode, sh: &mut Shell, io: &mut Io, remember: bool) -> i32 {
    let mut pending = String::new();
    let mut line = 1;
    let mut consecutive_eof = 0u32;
    let mut mail = mail::Monitor::default();
    let mut verify: Option<String> = None;
    let mut first_prompt = true;
    loop {
        let continued = !pending.is_empty();
        if mode.prompts && !continued && verify.is_none() && !sh.opts.noexec {
            // Reap before the editor owns its screen rows. Explicit notify also works without monitor mode.
            sh.jobs.notify_completed(io, sh.opts.monitor || sh.opts.notify);
            mail.check(sh, io);
            // Startup already restored the console. Keep the normal restore
            // after hooks and on later iterations (including signal traps).
            let restored = cfg!(windows) && first_prompt && sh.lookup("PROMPT_COMMAND").is_none();
            if let Some(code) = prompt::before_primary(sh, io) {
                return code;
            }
            if !restored { terminal.restore(); }
        }
        first_prompt = false;
        let ps = if mode.prompts {
            prompt::render(sh, io, continued)
        } else {
            prompt::Prompt::default()
        };
        crate::shell::flush_out();
        crate::builtins::note_other_reader();
        let edit = mode.edit && !sh.opts.noexec && sh.opts.edit_mode != EditMode::Off;
        let initial = verify.take();
        let eof = match terminal.read(&ps, continued, edit, sh, io, initial.as_deref()) {
            Input::Line(mut s) => {
                consecutive_eof = 0;
                if remember && sh.opts.histexpand && initial.is_none() && s.contains('!') {
                    let expanded = match history::expansion::expand(sh, &pending, &s) {
                        Ok(Some(expanded)) if expanded.print_only => {
                            io.errf(format_args!("{pending}{}", expanded.text));
                            None
                        }
                        Err(msg) => {
                            sh.errmsg(io, &msg);
                            sh.status = 1;
                            None
                        }
                        Ok(Some(mut expanded)) if sh.opts.shopt_enabled("histverify") => {
                            if expanded.text.ends_with('\n') { expanded.text.pop(); }
                            verify = Some(expanded.text);
                            terminal.command_end(io, sh, None);
                            continue;
                        }
                        Ok(Some(expanded)) => {
                            if !sh.opts.verbose { io.err(&expanded.text); }
                            Some(expanded.text)
                        }
                        Ok(None) => Some(std::mem::take(&mut s)),
                    };
                    let Some(text) = expanded else {
                        // Discard the entire submission, including earlier PS2 lines.
                        line += pending.matches('\n').count() + s.matches('\n').count();
                        pending.clear();
                        terminal.command_end(io, sh, None);
                        continue;
                    };
                    s = text;
                }
                if sh.opts.verbose { io.err(&s); }
                pending.push_str(&s);
                false
            }
            Input::PreviewOnly => {
                terminal.command_end(io, sh, None);
                line += pending.matches('\n').count() + 1;
                pending.clear();
                continue;
            }
            Input::Interrupt => {
                sh.jobs.begin_input();
                terminal.command_end(io, sh, None);
                line += pending.bytes().filter(|&b| b == b'\n').count();
                pending.clear();
                if let Some(code) = deliver_interrupt(sh, io) {
                    return code;
                }
                continue;
            }
            Input::Signal => {
                terminal.command_end(io, sh, None);
                if let Err(Flow::Exit(code)) = sh.check_pending_signals(io) {
                    return code;
                }
                continue;
            }
            Input::Eof if !continued => {
                terminal.command_end(io, sh, None);
                if sh.opts.ignoreeof && mode.prompts && std::io::stdin().is_terminal() {
                    let limit = sh.get_str("IGNOREEOF").and_then(|s| s.parse::<u32>().ok()).unwrap_or(10);
                    if consecutive_eof < limit {
                        consecutive_eof += 1;
                        io.err("Use \"exit\" to leave the shell.\n");
                        continue;
                    }
                }
                sh.jobs.begin_input();
                if mode.prompts && sh.opts.shopt_enabled("checkjobs") && sh.jobs.check_exit(io) {
                    continue;
                }
                return sh.status;
            }
            Input::Eof => true,
        };
        let mut parser = Parser::new_with_line(&pending, line);
        parser.set_eof_is_incomplete(!eof);
        parser.set_aliases(sh.aliases_for_parser());
        parser.set_keyword_assignments(sh.opts.keyword);
        parser.comments = sh.opts.comments_enabled();
        parser.keep_empty_lines = sh.opts.onecmd;
        let mut groups = Vec::new();
        let error = loop {
            match parser.parse_next_line() {
                Ok(Some(items)) => groups.push(items),
                Ok(None) => break None,
                Err(e) => break Some(e),
            }
        };
        if !eof && error.as_ref().is_some_and(|e| e.incomplete) {
            continue;
        }
        sh.jobs.begin_input();
        sh.emit_parse_warnings(parser.take_warnings(), io);
        line += pending.bytes().filter(|&b| b == b'\n').count();
        if let Some(e) = error {
            terminal.command_start(io);
            let saved = sh.line;
            sh.line = e.line;
            sh.errmsg(io, &e.msg);
            sh.line = saved;
            sh.status = 2;
            terminal.command_end(io, sh, Some(sh.status));
        } else if !sh.opts.noexec && groups.iter().any(|g| !g.is_empty()) {
            if remember && sh.opts.history_enabled() {
                history::record(sh, &pending);
            }
            terminal.command_start(io);
            let mut status = sh.status;
            let mut exit = None;
            for items in &groups {
                let result = sh.run_top_line(items, io, true, &mut status);
                if crate::proc::interactive_interrupt() {
                    if let Some(code) = deliver_interrupt(sh, io) {
                        exit = Some(code);
                    }
                    break;
                }
                match result {
                    Err(Flow::Exit(code)) => { exit = Some(code); break; }
                    Err(
                        Flow::Return(code)
                        | Flow::CmdAbort(code)
                        | Flow::ArithAbort(code)
                        | Flow::IntArith(code),
                    ) => {
                        sh.status = code;
                        break;
                    }
                    _ => {}
                }
            }
            history::finish(sh);
            crate::shell::flush_out();
            terminal.command_end(io, sh, Some(exit.unwrap_or(sh.status)));
            if let Some(code) = exit { return code; }
        } else {
            terminal.command_end(io, sh, None);
        }
        crate::shell::flush_out();
        terminal.restore();
        pending.clear();
        if eof || sh.opts.onecmd {
            return sh.status;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_matrix() {
        for (force, stream, syntax, input, error, expected) in [
            (false, true, false, true, true, (true, true, true)),
            (false, true, false, true, false, (false, false, false)),
            (false, true, false, false, true, (false, false, false)),
            (false, false, false, true, true, (false, false, false)),
            (true, true, false, false, false, (true, false, false)),
            (true, true, false, false, true, (true, true, false)),
            (true, false, false, true, true, (true, false, false)),
            (true, true, true, true, true, (false, false, false)),
        ] {
            let mode = Startup {
                force,
                ..Startup::default()
            }
            .select(stream, syntax, input, error);
            assert_eq!((mode.interactive, mode.prompts, mode.edit), expected);
        }
    }
}
