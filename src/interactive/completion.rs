//! Completion inspects literal text and directory entries. It never expands a shell word.
#[cfg(windows)]
use crate::shell::{Io, Shell};
#[cfg(windows)]
use std::collections::BTreeMap;

mod catalog;
mod labels;
mod help;
pub(super) mod matching;
pub(super) mod rank;
mod author;
mod packages;
mod generate;
mod context;
mod rules;
mod cli;
pub(super) mod project;
pub(crate) use cli::completion_cli;
#[cfg(windows)]
mod files;
use context::Context;

#[cfg(windows)]
pub(super) struct Candidate {
    pub kind: &'static str,
    pub description: String,
    pub source: &'static str,
    pub id: String,
    pub range: std::ops::Range<usize>,
    pub label: String,
    pub insert: String,
}

#[cfg(windows)]
impl Candidate {
    fn new(label: String, insert: String, kind: &'static str, source: &'static str,
        range: std::ops::Range<usize>) -> Self {
        let id = format!("{source}:{kind}:{label}");
        Self { label, insert, kind, source, range, id, description: String::new() }
    }

    pub fn annotation(&self) -> String {
        if !matches!(self.source, "builtin" | "project" | "user" | "generated" | "installed") { return String::new(); }
        let group = match self.kind {
            "subcommand" => crate::messages::tr("子命令", "Subcommand"),
            "option" => crate::messages::tr("选项", "Option"),
            "branch" => crate::messages::tr("分支", "Branch"),
            "remote-branch" => crate::messages::tr("远程跟踪分支", "Remote branch"),
            "remote" => crate::messages::tr("远程", "Remote"),
            "tag" => crate::messages::tr("标签", "Tag"),
            "dependency" => crate::messages::tr("依赖", "Dependency"),
            "modified" => crate::messages::tr("已修改", "Modified"),
            "stash" => crate::messages::tr("暂存", "Stash"),
            "distribution" => crate::messages::tr("发行版", "Distribution"),
            "container" => crate::messages::tr("容器", "Container"),
            "host" => crate::messages::tr("主机", "Host"),
            "script" => crate::messages::tr("脚本", "Script"),
            "bin" => crate::messages::tr("二进制目标", "Binary target"),
            "test" => crate::messages::tr("测试目标", "Test target"),
            "path" => crate::messages::tr("路径", "Path"),
            _ => crate::messages::tr("值", "Value"),
        };
        if self.description.is_empty() { group.to_string() } else { format!("{group} · {}", self.description) }
    }
}

#[cfg(windows)]
pub(super) struct Matches {
    pub start: usize,
    pub insert: String,
    pub candidates: Vec<Candidate>,
    pub correction: bool,
    pub truncated: bool,
    pub filter: Option<(matching::Mode, String)>,
}

#[cfg(windows)]
pub(super) type Work = Box<dyn FnOnce(&std::sync::atomic::AtomicBool, &project::Cache) -> Option<Matches> + Send>;

#[cfg(windows)]
pub(super) fn complete(session: Option<&mut super::modern::Session>, sh: &Shell, io: &Io, text: &str, cursor: usize, command_line: bool)
    -> Option<(usize, String, Vec<String>)>
{
    let found = find(sh, io, text, cursor, command_line, None, session, None)?;
    Some(display(found))
}

#[cfg(windows)]
pub(super) fn display(found: Matches) -> (usize, String, Vec<String>) {
    let mut display: Vec<String> = if found.candidates.len() == 1 { Vec::new() } else {
        found.candidates.into_iter().take(40).map(|c| c.label).collect()
    };
    if found.truncated { display.push(crate::messages::tr("… 继续输入缩小范围", "... Type more to narrow results").into()); }
    (found.start, found.insert, display)
}

#[cfg(windows)]
pub(super) fn find(sh: &Shell, io: &Io, text: &str, cursor: usize, command_line: bool,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    session: Option<&mut super::modern::Session>, cache: Option<&project::Cache>,
) -> Option<Matches> {
    let cancelled = || cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
    if cancelled() { return None; }
    let cap = if cancel.is_some() { 256 } else { 40 };
    if command_line && text.trim().is_empty() && sh.opts.shopt_enabled("no_empty_cmd_completion") {
        return None;
    }
    let mut context = Context::parse(text, cursor);
    context.allow_variables = !sh.opts.shopt_enabled("complete_fullquote")
        && !text[context.start..cursor].contains(r"\$");
    let start = context.start;
    let value = &context.prefix;
    let files = files::Search::new(sh, &context, &text[start..cursor], cancel);

    let mut cd = command_line && context.words.first().is_some_and(|s| s == "cd") && !context.redirect;
    // Save an unregistered alias target separately: an explicit -D
    // callback must still see the unexpanded buffer.
    let mut target = None;
    // Resolve literal aliases for callbacks and rules. Rendering always targets
    // the original editor buffer, including quotes and words after the cursor.
    let expanded = (|| {
        let state = sh.rare.as_ref()?;
        let name = context.words.first()?;
        let range = context.command_range.clone();
        if !command_line || context.redirect || context.index == 0 || !sh.opts.expand_aliases
            || !sh.opts.shopt_enabled("progcomp_alias") || state.completion.registered(name)
            || &text[range.clone()] != name || !state.aliases.contains_key(name) { return None; }
        let mut line = text.to_owned();
        let mut point = cursor;
        let mut range = range;
        let mut seen = std::collections::BTreeSet::new();
        // Same recursion bound as Parser::try_expand_alias_once.
        while seen.len() < 64 && !cancelled() {
            let name = &line[range.clone()];
            if name.contains('/') || !seen.insert(name.to_owned()) { break; }
            let alias = state.aliases.get(name)?.trim();
            if alias.is_empty() || alias.contains([';', '|', '&', '<', '>', '(', ')', '\n', '$', '`']) {
                return None;
            }
            point = point - range.len() + alias.len();
            line.replace_range(range, alias);
            let parsed = Context::parse(&line, point);
            // An assignment-only replacement can move the command slot
            // onto the argument being edited. Never expand the draft itself.
            if parsed.index == 0 || parsed.command_range.end > point { break; }
            let command = parsed.words.first()?;
            if state.completion.registered(command) { return Some((line, point, parsed)); }
            if !state.aliases.contains_key(command) {
                target = Some((line, point));
                return None;
            }
            range = parsed.command_range;
            if &line[range.clone()] != command { break; }
        }
        None
    })();
    let request = || {
        let (line, cursor, ctx) = expanded.as_ref().map_or((text, cursor, &context),
            |(line, point, ctx)| (line.as_str(), *point, ctx));
        super::programmable::Request {
            line, cursor, words: &ctx.words, index: ctx.index, prefix: value, cancel, paths: &files.prefixes,
        }
    };
    let registered = (command_line && !context.redirect)
        .then(|| super::programmable::run(sh, io, request())).flatten();
    let use_rules = registered.is_none();
    if let Some(candidates) = registered.filter(|c| !c.fallback) {
        if cancelled() { return None; }
        let items: Vec<_> = candidates.items.into_iter().filter(|name| !name.is_empty() && !name.chars().any(char::is_control)).collect();
        let first = items.first()?;
        let unique = items.len() == 1;
        let mut len = first.len();
        for item in &items[1..] {
            len = first[..len].char_indices().zip(item.chars()).take_while(|((_, a), b)| a == b)
                .last().map_or(0, |((i, c), _)| i + c.len_utf8());
        }
        context.allow_variables &= candidates.options.contains("filenames")
            && !candidates.options.contains("fullquote");
        let render = |name: &str, final_match: bool| {
            let directory = final_match && candidates.options.contains("filenames")
                && crate::path::resolve(&sh.cwd, name).is_dir();
            files.render(&context, name, directory, final_match, candidates.options.contains("noquote"),
                candidates.options.contains("nospace"))
        };
        let insert = if !unique && (len < value.len() || files.prefixes.len() > 1) { text[start..cursor].to_owned() }
            else { render(&first[..len], unique) };
        let truncated = items.len() > cap;
        let candidates = items.into_iter().take(cap).filter_map(|name| {
            if cancelled() { return None; }
            let insert = if unique { insert.clone() } else { render(&name, true) };
            let kind = if candidates.options.contains("filenames") { "path" } else { "value" };
            Some(Candidate::new(name, insert, kind, "complete", start..cursor))
        }).collect();
        return Some(Matches { start, insert, candidates, filter: None, correction: false, truncated });
    }
    // A substitution may contain a word break in the callback view.
    // Only the literal argument view knows the rule's command position.
    let mut lookup_shell = None;
    if use_rules && command_line && !context.redirect
        && sh.opts.shopt_enabled("progcomp") && !cancelled()
    {
        let mode = sh.get_str("FSH_COMPLETIONS").unwrap_or_default();
        if mode != "off" {
            let disabled = sh.get_str("FSH_COMPLETIONS_DISABLE").unwrap_or_default();
            let mut policy = rules::Policy::new(&mode, &disabled);
            if cancel.is_some() {
                policy.matching = Some(sh.get_str("FSH_COMPLETION_MATCH").as_deref()
                    .and_then(matching::Mode::parse).unwrap_or(matching::Mode::Fallback));
            }
            let args = Context::arguments(text, cursor);
            let cache_ref = cache.or_else(|| session.as_deref().map(|s| &s.cache));
            let lookup = |ctx| editor_rule(sh, ctx, &policy, cache_ref);
            let mut decision = lookup(&args);
            if decision.source.is_empty() && decision.reason != "disabled" {
                if let Some((line, point)) = target {
                    decision = lookup(&Context::arguments(&line, point));
                }
            }
            let users = !sh.rare.as_ref().is_some_and(|r| r.no_user_providers)
                && !(decision.command == "docker" && (rules::command_index(&args) != 0
                    || ["DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_CONFIG", "DOCKER_TLS_VERIFY"]
                        .iter().any(|k| sh.get_str(k).is_some())));
            if let Some(req) = project::request(&decision, &policy, &args.prefix, users) {
                let cwd = sh.cwd.clone();
                if let Some(stop) = cancel {
                    req.apply(&mut decision, &args.prefix, &cwd, &policy, cache?, stop);
                    if cancelled() { return None; }
                } else if let Some(s) = session {
                    let line = text.to_owned();
                    let mut shell = sh.clone();
                    let work: Work = Box::new(move |stop, cache| {
                        let policy = rules::Policy::new(&mode, &disabled);
                        let hit = req.apply(&mut decision, &args.prefix, &cwd, &policy, cache, stop);
                        if stop.load(std::sync::atomic::Ordering::Relaxed) { return None; }
                        let ctx = Context::parse(&line, cursor);
                        if decision.candidates.is_empty() && matches!(decision.reason, "generic" | "files" | "directories") {
                            if decision.command == "git" {
                                shell.cwd = project::local(&project::directory(&decision, &cwd)?)?;
                            }
                            let search = files::Search::new(&shell, &ctx, &line[ctx.start..cursor], Some(stop));
                            return generic(&shell, &ctx, &line, cursor, false, decision.reason == "directories", search, Some(stop), cap);
                        }
                        if !hit { return None; }
                        let edit = decision.edit(&line, cursor, &ctx, &args);
                        static_matches(&edit, &decision, cap, cursor)
                    });
                    s.enqueue(text, cursor, work);
                    return None;
                }
            }
            if decision.command == "git" && decision.source == "builtin" && decision.reason == "files"
                && matches!(decision.subcommand.as_deref(), Some("restore" | "checkout" | "add"))
                && decision.values.iter().any(|(key, _)| key == "-C")
            {
                let mut local = sh.clone();
                local.cwd = project::local(&project::directory(&decision, &sh.cwd)?)?;
                lookup_shell = Some(local);
            }
            cd |= decision.reason == "directories";
            if !decision.candidates.is_empty() { context.allow_variables = false; }
            let edit = decision.edit(text, cursor, &context, &args);
            if decision.reason == "empty" { return None; }
            if !decision.candidates.is_empty() {
                return static_matches(&edit, &decision, cap, cursor);
            }
        }
    }
    generic(lookup_shell.as_ref().unwrap_or(sh), &context, text, cursor, command_line, cd, files, cancel, cap)
}

#[cfg(windows)]
fn generic(sh: &Shell, context: &Context, text: &str, cursor: usize, command_line: bool, cd: bool,
    files: files::Search, cancel: Option<&std::sync::atomic::AtomicBool>, cap: usize) -> Option<Matches> {
    let cancelled = || cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
    let start = context.start;
    let value = &context.prefix;
    let command = context.index == 0 && !context.redirect && command_line;
    let value = value.replace('\\', "/");
    let prefix = value.to_lowercase();
    let mut hits = BTreeMap::new();
    let mut corrections = BTreeMap::new();
    let can_correct = cancel.is_some() && command && prefix.len() >= 2 && prefix.is_ascii()
        && !prefix.contains(['/', ':']);
    let mut add = |map: &mut BTreeMap<String, (String, bool)>, name: String, directory| {
        if name.chars().any(char::is_control) { return; }
        let key = name.to_lowercase();
        if key.starts_with(&prefix) {
            map.entry(key).or_insert((name, directory));
        } else if can_correct && !directory && key.is_ascii() && typo(prefix.as_bytes(), key.as_bytes()) {
            corrections.entry(key).or_insert((name, false));
        }
    };
    if command && !value.contains(['/', ':']) {
        for name in crate::builtins::BUILTINS
            .split_ascii_whitespace()
            .chain(sh.funcs.keys().map(String::as_str))
        {
            add(&mut hits, name.into(), false);
        }
        if let Some(aliases) = sh.aliases_for_parser() {
            for name in aliases.into_keys() {
                add(&mut hits, name, false);
            }
        }
        let ext = sh
            .get_str("PATHEXT")
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into())
            .to_lowercase();
        for dir in sh
            .get_str("PATH")
            .into_iter()
            .flat_map(|s| crate::shell::split_path_list(&s))
        {
            if cancelled() { return None; }
            let Ok(entries) = std::fs::read_dir(crate::path::resolve(&sh.cwd, &dir)) else {
                continue;
            };
            for e in entries.flatten() {
                if cancelled() { return None; }
                let enc = crate::shell::encode_os_str(&e.file_name(), false);
                if let Some((stem, suffix)) = enc.rsplit_once('.') {
                    if ext.split(';').any(|s| {
                        s.strip_prefix('.')
                            .is_some_and(|x| x.eq_ignore_ascii_case(suffix))
                    }) {
                        add(&mut hits, stem.into(), false);
                    }
                }
            }
        }
    }
    if command_line && !context.redirect && sh.opts.shopt_enabled("hostcomplete") {
        files::hosts(sh, &value, cancel, |name| add(&mut hits, name, false));
    }
    let bare = !value.contains('/') && value.as_bytes().get(1) != Some(&b':');
    if cancelled() { return None; }
    let mut paths: Vec<_> = files.prefixes.iter()
        .flat_map(|p| super::programmable::paths(sh, p, cancel))
        .filter(|(_, dir)| *dir || !(cd || command && bare)).collect();
    super::programmable::filter_files(sh, &mut paths);
    for (mut name, directory) in paths {
        if directory { name.push('/'); }
        if !name.chars().any(char::is_control) {
            hits.entry(name.to_lowercase()).or_insert((name, directory));
        }
    }
    if cancelled() { return None; }
    let replacement = |name: &str, directory: bool| files.render(context, name, directory, true, false, false);
    if hits.is_empty() {
        if corrections.is_empty() { return None; }
        return Some(Matches {
            start, insert: text[start..cursor].into(), filter: None, correction: true,
            truncated: corrections.len() > cap,
            candidates: corrections.into_values().take(cap).map(|(name, _)| {
                let insert = replacement(&name, false);
                Candidate::new(name, insert, "command", "correction", start..cursor)
            }).collect(),
        });
    }
    let mut names = hits.values();
    let (first, dir) = names.next()?;
    let unique = hits.len() == 1;
    let matched = if unique {
        first.as_str()
    } else {
        let mut bytes = first.len();
        for (candidate, _) in names {
            bytes = first[..bytes]
                .char_indices()
                .zip(candidate.chars())
                .take_while(|((_, a), b)| a.eq_ignore_ascii_case(b))
                .map(|((i, c), _)| i + c.len_utf8())
                .last()
                .unwrap_or(0);
        }
        &first[..bytes]
    };
    let insert = if unique {
        replacement(matched, *dir)
    } else if files.prefixes.len() != 1 || !matched.to_lowercase().starts_with(&files.prefixes[0].to_lowercase()) {
        text[start..cursor].into()
    } else {
        files.render(context, matched, false, false, false, true)
    };
    let make = |(name, directory): &(String, bool)| {
        let kind = if command && bare && !directory { "command" } else { "path" };
        Candidate::new(name.clone(), replacement(name, *directory), kind, "generic", start..cursor)
    };
    let candidates = if cancel.is_some() && command && bare {
        // Rank command names separately from directories in the current
        // directory. Each group keeps its case-insensitive name order.
        hits.values().filter(|(_, dir)| !dir).chain(hits.values().filter(|(_, dir)| *dir))
            .take(cap).map(make).collect()
    } else {
        hits.values().take(cap).map(make).collect()
    };
    Some(Matches { start, insert, candidates, filter: None, correction: false, truncated: hits.len() > cap })
}

#[cfg(windows)]
fn editor_rule(sh: &Shell, ctx: &Context, policy: &rules::Policy, cache: Option<&project::Cache>) -> rules::Decision {
    let offset = rules::command_index(ctx);
    let name = ctx.words.get(offset).map(String::as_str).unwrap_or("");
    let shadowed = ctx.index > offset && offset == 0 && sh.funcs.contains_key(name);
    let local = if !shadowed && ctx.index > offset && !sh.rare.as_ref().is_some_and(|r| r.no_user_providers) {
        cache.map(|c| c.local_rules.lookup(&rules::name(name), policy)).unwrap_or_default()
    } else { Vec::new() };
    let mut live = policy.clone();
    if ctx.index > offset && !shadowed && catalog::bundled_tool(&rules::name(name)) && !crate::path::is_explicit(name) {
        live.selected_tool = Some(crate::discovery::selected_tool(
            &sh.cwd, &sh.get_str("PATH").unwrap_or_default(),
            &sh.get_str("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into()),
            name, sh.command_hash().and_then(|c| c.get(name)),
        ));
    }
    rules::decide(ctx, &live, &local, shadowed)
}

#[cfg(windows)]
fn static_matches(ctx: &Context, decision: &rules::Decision, cap: usize, cursor: usize) -> Option<Matches> {
    let items = &decision.candidates;
    let first = items.first()?;
    let mut prefix = first.as_str();
    for item in &items[1..] {
        let len = prefix.chars().zip(item.chars()).take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8()).sum::<usize>();
        prefix = &prefix[..len];
    }
    let insert = ctx.literal(prefix, items.len() == 1);
    let filter = decision.matching.map(|mode| (mode, ctx.prefix.clone()));
    // Static files already have a byte limit. Keep the local index intact.
    let cap = if filter.is_some() { items.len() } else { cap };
    let candidates = items.iter().take(cap).map(|item| Candidate {
        kind: decision.category(item), description: decision.description(item).into(),
        source: match decision.source.as_str() { "project" => "project", "user" => "user", "generated" => "generated", "installed" => "installed", _ => "builtin" },
        id: decision.id(item), range: ctx.start..cursor,
        label: item.clone(), insert: ctx.literal(item, true),
    }).collect();
    Some(Matches { start: ctx.start, filter, insert, candidates, correction: false, truncated: items.len() > cap })
}

#[cfg(windows)]
fn typo(a: &[u8], b: &[u8]) -> bool {
    let i = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (a, b) = (&a[i..], &b[i..]);
    match a.len().cmp(&b.len()) {
        std::cmp::Ordering::Equal => !a.is_empty() && (a[1..] == b[1..]
            || a.len() >= 2 && a[0] == b[1] && a[1] == b[0] && a[2..] == b[2..]),
        std::cmp::Ordering::Less => b.get(1..) == Some(a),
        std::cmp::Ordering::Greater => a.get(1..) == Some(b),
    }
}

fn quoted(value: &str, quote: Option<char>, close: bool, allow_variables: bool) -> String {
    let mut result = String::new();
    let tilde = value.starts_with("~/");
    if let Some(q) = quote {
        result.push(q);
    }
    for (i, c) in value.char_indices() {
        // Relax only simple $NAME references. Never introduce syntax for
        // command substitution, arithmetic or parameter operators.
        if allow_variables && c == '$' && value.as_bytes().get(i + 1)
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_') {
            result.push(c);
            continue;
        }
        match (quote, c) {
            (Some('\''), '\'') => result.push_str("'\\''"),
            (Some('"'), '"' | '\\' | '$' | '\x60') => {
                result.push('\\');
                result.push(c);
            }
            (None, _)
                if (i != 0 || c != '~' || !tilde)
                    && (c.is_whitespace()
                        || matches!(
                            c,
                            '\\' | '\''
                                | '"'
                                | '$'
                                | '\x60'
                                | '|'
                                | '&'
                                | ';'
                                | '<'
                                | '>'
                                | '('
                                | ')'
                                | '['
                                | ']'
                                | '*'
                                | '?'
                                | '#'
                                | '!'
                                | '{'
                                | '}'
                                | '~'
                        )) =>
            {
                result.push('\\');
                result.push(c);
            }
            _ => result.push(c),
        }
    }
    if close {
        if let Some(q) = quote {
            result.push(q);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_uses_literal_input() {
        let src = r#"echo "C:\Program Fi"#;
        let found = Context::parse(src, src.len());
        assert_eq!(
            (&*found.prefix, found.quote, found.index),
            (r"C:\Program Fi", Some('"'), 1)
        );
        assert_eq!(quoted("名字 $x", None, true, false), r"名字\ \$x");
        assert_eq!(quoted("a'b", Some('\''), true, false), "'a'\\''b'");
        assert_eq!(Context::parse("X=1; gre", 8).index, 0);
    }

    #[test]
    fn completion_context_includes_later_arguments_in_the_same_command() {
        let tail = Context::parse("cmd a 'later word' another; echo unrelated", 5);
        assert_eq!(tail.words, ["cmd", "a", "later word", "another"]);
    }
}
