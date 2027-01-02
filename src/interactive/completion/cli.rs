use super::{
    rules::{self, Policy, Rule, SOURCES},
    Context,
};
use crate::{
    runtime::json::{parse_rule, J},
    check::push_json_str,
};
use std::io::Write;

pub(super) fn string(v: &J) -> Result<String, String> {
    match v {
        J::Str(s) if !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control) => {
            Ok(s.to_string())
        }
        _ => Err("expected 1..256 bytes without control characters".into()),
    }
}

fn fixture(file: &str, command: &str) -> Result<Vec<Rule>, String> {
    let input = super::author::read(std::path::Path::new(file))?;
    let parsed = parse_rule(&input)?;
    let entries = match &parsed {
        J::Arr(rows) => rows.as_slice(),
        J::Obj(_) => std::slice::from_ref(&parsed),
        _ => return Err("expected rules".into()),
    };
    let mut out = Vec::new();
    for item in entries.iter() {
        let J::Obj(fields) = item else {
            return Err("expected a rule object".into());
        };
        if fields.iter().any(|(key, _)| &**key == "schema") {
            if let Some(rule) = super::catalog::parse(item, command)? {
                if out.iter().any(|r: &Rule| r.source == "builtin") {
                    return Err("duplicate builtin".into());
                }
                out.push(rule);
            }
            continue;
        }
        let mut rule = Rule {
            enabled: true,
            ..Rule::default()
        };
        for (key, v) in fields.iter() {
            match key.as_ref() {
                "command" => rule.command = string(v)?,
                "source" => rule.source = string(v)?,
                "extends" => rule.extends = Some(string(v)?),
                "version" => rule.version = string(v)?,
                "enabled" | "files" => {
                    let J::Bool(b) = v else {
                        return Err("expected boolean".into());
                    };
                    if &**key == "enabled" {
                        rule.enabled = *b;
                    } else {
                        rule.files = *b;
                    }
                }
                key => {
                    let dst = match key {
                        "subcommands" => &mut rule.subcommands,
                        "options" => &mut rule.options,
                        "value_options" => &mut rule.value_options,
                        "values" => &mut rule.values,
                        "positions" => &mut rule.positions,
                        _ => return Err("unknown fixture field".into()),
                    };
                    let J::Arr(values) = v else {
                        return Err("expected string array".into());
                    };
                    *dst = values.iter().map(string).collect::<Result<_, _>>()?;
                }
            }
        }
        if rule.command.is_empty()
            || rule.version.is_empty()
            || !SOURCES.contains(&rule.source.as_str())
        {
            return Err("fixture requires command, version and a known source".into());
        }
        if out.iter().any(|r: &Rule| {
            r.source == rule.source && rules::name(&r.command) == rules::name(&rule.command)
        }) {
            return Err("duplicate command/source".into());
        }
        out.push(rule);
    }
    // Resolve only the requested command. Parents must be in this file
    // and in the same layer. Never consult the filesystem for dependencies.
    let mut resolved = Vec::new();
    for child in out.iter().filter(|r| rules::name(&r.command) == command) {
        let mut rule = child.clone();
        let mut chain = vec![rules::name(&child.command)];
        let mut current = child;
        while let Some(parent) = &current.extends {
            let name = rules::name(parent);
            if chain.contains(&name) || chain.len() >= 8 {
                return Err("cyclic inheritance or more than eight rules".into());
            }
            current = out
                .iter()
                .find(|r| r.source == child.source && r.enabled && rules::name(&r.command) == name)
                .ok_or("missing or disabled parent rule")?;
            chain.push(name);
            rule.subcommands.extend_from_slice(&current.subcommands);
            rule.options.extend_from_slice(&current.options);
            rule.value_options.extend_from_slice(&current.value_options);
            rule.values.extend_from_slice(&current.values);
            rule.positions.extend_from_slice(&current.positions);
        }
        resolved.push(rule);
    }
    Ok(resolved)
}

pub(super) fn json(s: &str) -> String {
    let mut out = String::new();
    push_json_str(&mut out, s);
    out
}

pub(super) fn array(values: &[String]) -> String {
    format!(
        "[{}]",
        values.iter().map(|v| json(v)).collect::<Vec<_>>().join(",")
    )
}

fn usage() -> String {
    super::help::page(None).unwrap()
}

fn run(args: Vec<String>) -> Result<String, String> {
    let help = |s: &str| matches!(s, "--help" | "-h");
    match args.as_slice() {
        [flag] if help(flag) => return Ok(super::help::page(None).unwrap()),
        [topic, flag] if help(flag) => {
            if let Some(page) = super::help::page(Some(topic)) {
                return Ok(page);
            }
        }
        [topic, action, flag]
            if help(flag)
                && matches!(
                    (topic.as_str(), action.as_str()),
                    ("catalog", "refresh")
                        | ("provider", "enable" | "disable" | "clear")
                        | ("rank", "show" | "clear")
                ) =>
        {
            return Ok(super::help::page(Some(topic)).unwrap())
        }
        _ => {}
    }
    if let Some(result) = super::packages::dispatch(&args) {
        return result;
    }
    match args.as_slice() {
        [op, action] if op == "rank" => return super::rank::manage(action),
        [op, k] if op == "init" => return super::author::init(k, false),
        [op, k, s] if op == "init" && s == "--save" => return super::author::init(k, true),
        [op, file] if op == "validate" || op == "test" => {
            return super::author::check(file, op == "test")
        }
        [op, k, from, file, rest @ ..]
            if op == "generate" && (rest.is_empty() || rest == ["--save"]) =>
        {
            return super::generate::run(k, from, file, !rest.is_empty())
        }
        _ => {}
    }
    let mut it = args.into_iter();
    let mut line = None;
    let mut matching = None;
    let mut live = false;
    let mut project = false;
    let mut standalone = false;
    let explain = match it.next().as_deref() {
        Some("provider") => return super::project::provider(it.collect()),
        Some("query") => false,
        Some("explain") => {
            let cmd = it
                .next()
                .filter(|s| {
                    !s.is_empty() && !s.starts_with('-') && !s.chars().any(char::is_control)
                })
                .ok_or_else(usage)?;
            line = Some(format!("{} ", super::quoted(&cmd, None, true, false)));
            true
        }
        _ => return Err(usage()),
    };
    let (mut cursor, mut file, mut as_json) = (None, None, false);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--match" if !explain && matching.is_none() => {
                matching = Some(
                    super::matching::Mode::parse(&it.next().ok_or_else(usage)?)
                        .ok_or_else(usage)?,
                );
            }
            "--live" if !live => live = true,
            "--project" if !explain && !project => project = true,
            "--line" if line.is_none() => line = Some(it.next().ok_or_else(usage)?),
            "--cursor" if !explain && cursor.is_none() => {
                cursor = Some(
                    it.next()
                        .ok_or_else(usage)?
                        .parse::<usize>()
                        .map_err(|_| "invalid cursor")?,
                )
            }
            "--fixture" | "--file" if file.is_none() => {
                standalone = flag == "--file";
                file = Some(it.next().ok_or_else(usage)?);
            }
            "--json" if !as_json => as_json = true,
            _ => return Err(usage()),
        }
    }
    let line = line.ok_or_else(usage)?;
    let cursor = cursor.unwrap_or(line.len());
    if !line.is_char_boundary(cursor) {
        return Err("cursor must be a UTF-8 byte boundary inside the line".into());
    }
    let args = Context::arguments(&line, cursor);
    let command = args
        .words
        .get(rules::command_index(&args))
        .map(|s| rules::name(s))
        .unwrap_or_default();
    let mode = std::env::var("FSH_COMPLETIONS").unwrap_or_default();
    let disabled = std::env::var("FSH_COMPLETIONS_DISABLE").unwrap_or_default();
    let mut policy = Policy::new(&mode, &disabled);
    policy.matching = matching;
    if live {
        if file.is_some() { return Err("--live cannot load fixtures".into()); }
        if super::catalog::bundled_tool(&command) {
            policy.selected_tool = Some(crate::discovery::selected_tool(
                &std::env::current_dir().map_err(|e| e.to_string())?,
                &std::env::var("PATH").unwrap_or_default(),
                &std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()),
                &args.words[rules::command_index(&args)], None,
            ));
        }
    }
    let rules = match file.as_deref() {
        Some(path) if standalone => vec![super::author::preview(path, &command)?],
        Some(path) => fixture(path, &command)?,
        None => {
            let local = super::author::Local::default();
            let result = local.lookup(&command, &policy);
            if let Some(e) = local.warning() {
                let _ = writeln!(std::io::stderr().lock(), "{e}");
            }
            result
        }
    };
    let ctx = Context::parse(&line, cursor);
    let mut d = rules::decide(&args, &policy, &rules, false);
    if project {
        if file.is_some() {
            return Err("--project cannot load fixtures".into());
        }
        if let Some(req) = super::project::request(&d, &policy, &args.prefix, true) {
            req.apply(
                &mut d,
                &args.prefix,
                &std::env::current_dir().map_err(|e| e.to_string())?,
                &policy,
                &Default::default(),
                &false.into(),
            );
        }
    }
    if d.trace.contains(&("git", "unsafe-filename-skipped")) {
        let _ = writeln!(
            std::io::stderr().lock(),
            "git add: skipped unsafe filenames"
        );
    }
    let edit = d.edit(&line, cursor, &ctx, &args);
    if let Some(mode) = d.matching {
        let indices =
            super::matching::select(d.candidates.iter().map(String::as_str), &edit.prefix, mode);
        d.candidates = indices
            .into_iter()
            .map(|i| d.candidates[i].clone())
            .collect();
        if d.reason == "matched" && d.candidates.is_empty() {
            d.reason = "empty";
        }
    }
    let ranges = args
        .ranges
        .iter()
        .map(|r| format!("[{},{}]", r.start, r.end))
        .collect::<Vec<_>>()
        .join(",");
    let inserts: Vec<_> = d.candidates.iter().map(|v| edit.literal(v, true)).collect();
    let fallback = match d.reason {
        "matched" | "empty" => "none",
        "command" => "commands",
        "redirect" => "files",
        "directories" => "directories",
        _ if d.command == "cd" => "directories",
        _ => "files",
    };
    let trace = d
        .trace
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>();
    if !as_json {
        return Ok(if explain {
            format!(
                "{}: {} {} ({})\n{}\n{}: {}",
                d.command,
                d.source,
                d.version,
                d.reason,
                trace.join(", "),
                crate::messages::tr("回退方式", "fallback"),
                fallback
            )
        } else {
            d.candidates.join("\n")
        });
    }
    let details = d.candidates.iter().zip(&inserts).map(|(label, insert)| {
        format!(r#"{{"label":{},"insert":{},"kind":{},"description":{},"source":{},"id":{},"start":{},"end":{}}}"#,
            json(label), json(insert), json(d.category(label)), json(d.description(label)),
            json(&d.source), json(&d.id(label)), edit.start, cursor)
    }).collect::<Vec<_>>().join(",");
    let opt = |s: Option<&str>| s.map(json).unwrap_or_else(|| "null".into());
    Ok(format!(
        concat!(
            "{{\"mode\":{},\"static_only\":{},\"command\":{},\"subcommand\":{},\"options\":{},",
            "\"pending\":{},\"positionals\":{},\"end_options\":{},\"words\":{},\"index\":{},",
            "\"arguments\":{},\"ranges\":[{}],\"argument_index\":{},",
            "\"start\":{},\"end\":{},\"prefix\":{},\"source\":{},\"version\":{},",
            "\"reason\":{},\"fallback\":{},\"trace\":{},\"candidates\":{},\"inserts\":{},\"details\":[{}]}}"
        ),
        json(policy.mode), !project,
        json(&d.command),
        opt(d.subcommand.as_deref()),
        array(&d.used),
        opt(d.pending.as_deref()),
        array(&d.positional),
        d.end_options,
        array(&ctx.words),
        ctx.index,
        array(&args.words),
        ranges,
        args.index,
        edit.start,
        cursor,
        json(&edit.prefix),
        opt((!d.source.is_empty()).then_some(d.source.as_str())),
        opt((!d.version.is_empty()).then_some(d.version.as_str())),
        json(d.reason),
        json(fallback),
        array(&trace),
        array(&d.candidates),
        array(&inserts), details
    ))
}

pub(crate) fn completion_cli(args: Vec<String>) -> i32 {
    let output = match run(args) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(std::io::stderr().lock(), "fsh --completions: {e}");
            return 2;
        }
    };
    if output.is_empty() {
        return 0;
    }
    match writeln!(std::io::stdout().lock(), "{output}") {
        Ok(()) => 0,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 141,
        Err(e) => {
            let _ = writeln!(std::io::stderr().lock(), "fsh --completions: {e}");
            1
        }
    }
}
