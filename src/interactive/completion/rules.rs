//! Literal rule lookup shared by the editor and offline diagnostics.
//! Only the CLI accepts fixture data. There is no implicit directory scan.
use super::catalog::builtin;
use super::{matching, Context};
use std::{borrow::Cow, collections::BTreeMap};

pub(super) const SOURCES: [&str; 4] = ["user", "installed", "builtin", "generated"];

#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Rule {
    pub source: String,
    pub command: String,
    pub version: String,
    pub extends: Option<String>,
    pub subcommands: Vec<String>,
    pub options: Vec<String>,
    pub value_options: Vec<String>,
    pub values: Vec<String>,
    pub enums: BTreeMap<String, Vec<String>>,
    pub file_options: Vec<String>,
    pub spellings: BTreeMap<String, String>,
    pub requires: BTreeMap<String, Vec<String>>,
    pub dir_options: Vec<String>,
    pub repeat: Vec<String>,
    pub exclusive: Vec<Vec<String>>,
    pub descriptions: BTreeMap<String, String>,
    pub children: BTreeMap<String, Rule>,
    pub directories: bool,
    pub positions: Vec<String>,
    pub files: bool,
    pub enabled: bool,
}

pub(super) fn name(raw: &str) -> Cow<'_, str> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    if cfg!(windows) {
        let lower = base.to_ascii_lowercase();
        if let Some((stem, "exe" | "cmd" | "bat" | "com")) = lower.rsplit_once('.') {
            return Cow::Owned(stem.into());
        }
        Cow::Owned(lower)
    } else {
        Cow::Borrowed(base)
    }
}

#[derive(Clone)]
pub(super) struct Policy<'a> {
    pub selected_tool: Option<bool>,
    pub matching: Option<matching::Mode>,
    pub mode: &'a str,
    pub disabled: &'a str,
}

impl<'a> Policy<'a> {
    pub fn new(mode: &str, disabled: &'a str) -> Self {
        Self {
            selected_tool: None,
            matching: None,
            mode: match mode {
                "off" => "off",
                "static" => "static",
                _ => "auto",
            },
            disabled,
        }
    }

    pub fn blocked(&self, command: &str, source: &str) -> bool {
        self.mode == "off"
            || self.disabled.split(',').any(|entry| {
                let (cmd, layer) = entry.trim().split_once('@').unwrap_or((entry.trim(), "*"));
                (cmd == "*" || name(cmd) == command) && (layer == "*" || layer == source)
            })
    }
}

#[derive(Default, Debug)]
pub(super) struct Decision {
    pub matching: Option<matching::Mode>,
    pub command: String,
    pub subcommand: Option<String>,
    path: Vec<String>,
    scope_start: usize,
    pub used: Vec<String>,
    pub pending: Option<String>,
    pub raw: Vec<String>,
    pub positional: Vec<String>,
    pub end_options: bool,
    pub source: String,
    pub version: String,
    pub reason: &'static str,
    pub candidates: Vec<String>,
    pub kind: &'static str,
    descriptions: BTreeMap<String, String>,
    pub kinds: BTreeMap<String, &'static str>,
    pub values: Vec<(String, String)>,
    pub consumed: usize,
    pub trace: Vec<(&'static str, &'static str)>,
}

impl Rule {
    fn canonical<'a>(&'a self, key: &'a str) -> &'a str {
        self.spellings.get(key).map(String::as_str).unwrap_or(key)
    }
}

impl Decision {
    pub fn category(&self, label: &str) -> &'static str {
        self.kinds.get(label).copied().unwrap_or(self.kind)
    }
    pub fn description(&self, label: &str) -> &str {
        let desc = self.descriptions.get(label).map(String::as_str).unwrap_or("");
        if self.source == "builtin" && !crate::messages::zh() { super::labels::english(desc) } else { desc }
    }
    pub fn id(&self, label: &str) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{}",
            self.source,
            self.command,
            self.version,
            self.subcommand.as_deref().unwrap_or(""),
            self.pending.as_deref().unwrap_or(""),
            self.category(label),
            label
        )
    }

    // Keep the original bytes preceding a value (including any option
    // spelling). Never use the offsets of an expanded alias to edit a line.
    pub fn edit<'a>(
        &mut self,
        line: &str,
        cursor: usize,
        ctx: &'a Context,
        args: &'a Context,
    ) -> Cow<'a, Context> {
        let edit = self.range(line, cursor, ctx, args);
        if self.reason == "matched" {
            if self.matching.is_none() || !edit.suffix.is_empty() || self.source == "project" {
                self.matching = None;
                self.candidates.retain(|v| edit.fits(v));
            }
            if self.candidates.is_empty() {
                self.reason = "empty";
            }
        }
        edit
    }

    fn range<'a>(
        &mut self,
        line: &str,
        cursor: usize,
        ctx: &'a Context,
        args: &'a Context,
    ) -> Cow<'a, Context> {
        if self.candidates.is_empty() {
            return Cow::Borrowed(ctx);
        }
        if self.consumed == 0 {
            return Cow::Borrowed(args);
        }
        if !args.prefix.is_char_boundary(self.consumed) {
            self.candidates.clear();
            return Cow::Borrowed(ctx);
        }
        if args.prefix.get(self.consumed..) == Some(&ctx.prefix) {
            return Cow::Borrowed(ctx);
        }
        let raw = &line[args.start..cursor];
        if raw.starts_with(&args.prefix[..self.consumed]) {
            let mut edit = args.clone();
            edit.start += self.consumed;
            edit.prefix.drain(..self.consumed);
            return Cow::Owned(edit);
        }
        // Quoted as a whole: render the complete option as one quoted word.
        for item in &mut self.candidates {
            item.insert_str(0, &args.prefix[..self.consumed]);
        }
        Cow::Borrowed(args)
    }

    fn args(&mut self, args: &[String], current: &str, rule: Option<&Rule>) {
        let mut active = rule;
        let takes = |scope: Option<&Rule>, key: &str| {
            scope.is_some_and(|r| r.value_options.iter().any(|k| k == key))
        };
        let builtin = rule.is_some_and(|r| r.source == "builtin");
        let manager = builtin
            && matches!(self.command.as_str(), "fsh" | "flash-sh")
            && args.first().is_some_and(|v| v == "--completions");
        let forwards = |command: &str, key: &str| {
            builtin
                && matches!(
                    (command, key),
                    ("cmd", "/c" | "/k")
                        | ("powershell", "-File" | "-Command")
                        | ("node", "-e" | "--eval" | "-p" | "--print" | "--run")
                        | ("python", "-c" | "-m")
                        | ("fsh" | "flash-sh", "-c")
                )
        };
        for (index, arg) in args.iter().enumerate() {
            // Completion actions are children of the --completions value.
            if manager && index == 0 && args.len() > 1 {
                self.used.push(arg.clone());
                continue;
            }
            if let Some(key) = self.pending.take() {
                self.end_options |= forwards(&self.command, &key);
                self.values.push((key, arg.clone()));
                continue;
            }
            if !self.end_options && arg == "--" {
                self.end_options = true;
                continue;
            }
            if !self.end_options
                && (arg.starts_with("--") || active.is_some_and(|r| r.options.contains(arg)))
            {
                let key = arg.split('=').next().unwrap();
                self.used.push(key.into());
                if let Some((_, value)) = arg.split_once('=') {
                    self.end_options |= forwards(&self.command, key);
                    self.values.push((key.into(), value.into()));
                } else if takes(active, key) {
                    self.pending = Some(key.into());
                }
            } else if !self.end_options && arg.starts_with('-') && arg.len() > 1 {
                let mut flags = arg[1..].chars().peekable();
                while let Some(flag) = flags.next() {
                    let key = format!("-{flag}");
                    self.used.push(key.clone());
                    if takes(active, &key) {
                        if flags.peek().is_none() {
                            self.pending = Some(key);
                        } else {
                            self.end_options |= forwards(&self.command, &key);
                            self.values.push((key, flags.collect()));
                        }
                        break;
                    }
                }
            } else if !self.end_options
                && self.positional.is_empty()
                && (!builtin || !matches!(self.command.as_str(), "fsh" | "flash-sh") || manager)
                && active.is_some_and(|r| r.subcommands.contains(arg))
            {
                self.scope_start = self.used.len();
                self.path.push(arg.clone());
                self.subcommand = Some(self.path.join(" "));
                active = active.and_then(|r| r.children.get(arg));
            } else {
                if builtin
                    && matches!(
                        (self.command.as_str(), self.subcommand.as_deref()),
                        ("pnpm", Some("run" | "exec"))
                            | ("uv", Some("run" | "tool run"))
                            | ("npm", Some("exec"))
                            | (
                                "exec"
                                    | "command"
                                    | "builtin"
                                    | "source"
                                    | "printf"
                                    | "node"
                                    | "python"
                                    | "xargs"
                                    | "cmd"
                                    | "powershell",
                                _
                            )
                            | ("fsh" | "flash-sh", None)
                    )
                {
                    self.end_options = true;
                }
                self.positional.push(arg.clone());
            }
        }
        if !self.end_options && self.pending.is_none() && current.starts_with('-') {
            if active.is_some_and(|r| r.options.iter().any(|k| k.starts_with(current))) {
                return;
            }
            if let Some((key, _)) = current.split_once('=') {
                self.consumed = key.len() + 1;
                self.pending = Some(key.into());
            } else if !current.starts_with("--") {
                for (i, c) in current.char_indices().skip(1) {
                    let key = format!("-{c}");
                    if takes(active, &key) && i + c.len_utf8() < current.len() {
                        self.consumed = i + c.len_utf8();
                        self.pending = Some(key);
                        break;
                    }
                }
            }
        }
    }
}

pub(super) fn command_index(ctx: &Context) -> usize {
    let before = &ctx.words[..ctx.index];
    let mut offset = 0;
    if before.first().is_some_and(|v| name(v) == "env")
        && ctx
            .words
            .get(1)
            .is_some_and(|s| !s.starts_with('-') && !s.is_empty())
    {
        offset = 1;
        while before.get(offset).is_some_and(|s| {
            s.split_once('=')
                .is_some_and(|(k, _)| crate::parser::is_name(k))
        }) {
            offset += 1;
        }
    }
    offset
}

// Generic means the caller should resume its existing command/file lookup.
// An explicit empty result suppresses that fallback.
pub(super) fn decide(
    ctx: &Context,
    policy: &Policy,
    fixtures: &[Rule],
    shadowed: bool,
) -> Decision {
    let mut d = Decision {
        reason: "generic",
        ..Decision::default()
    };
    let Some(before) = ctx.words.get(..ctx.index) else {
        return d;
    };
    let offset = command_index(ctx);
    let Some(raw) = ctx.words.get(offset) else {
        return d;
    };
    d.command = name(raw).into_owned();
    if ctx.redirect {
        d.reason = "redirect";
        return d;
    }
    if ctx.index == offset {
        d.reason = "command";
        return d;
    }
    if shadowed
        || (raw != &d.command
            && (crate::builtins::is_builtin(&d.command)
                || (super::catalog::bundled_tool(&d.command) && crate::path::is_explicit(raw))))
    {
        d.reason = "shadowed";
        return d;
    }
    // These commands had upstream rules before they became optional tools.
    // Keep static previews and external PATH providers on the full catalog.
    let upstream = matches!(d.command.as_str(), "tar" | "7z");
    let built = if (policy.selected_tool == Some(false) && !upstream && !matches!(d.command.as_str(), "rg" | "fd" | "bat" | "rsync")) || fixtures
        .iter()
        .any(|r| r.source == "builtin" && name(&r.command) == d.command)
    {
        None
    } else {
        builtin(&d.command).map(|mut rule| {
            if upstream && policy.selected_tool == Some(true) {
                if d.command == "tar" {
                    rule.options.retain(|k| matches!(k.as_str(), "--help" | "--zstd") || (!k.starts_with("--") && k != "-v"));
                } else {
                    rule.options.retain(|k| k != "-?");
                    rule.subcommands.retain(|k| matches!(k.as_str(), "a" | "l" | "t" | "x"));
                    rule.children.retain(|k, _| rule.subcommands.contains(k));
                    for (name, child) in &mut rule.children {
                        child.options.retain(|k| name == "x" && k == "-o");
                    }
                }
            }
            rule
        })
    };
    let disabled = fixtures.iter().any(|r| {
        r.source == "installed" && r.command == d.command && r.version.is_empty() && !r.enabled
    });
    let mut selected = None;
    for source in SOURCES {
        let rule = fixtures
            .iter()
            .find(|r| r.source == source && name(&r.command) == d.command)
            .or_else(|| built.as_ref().filter(|r| r.source == source));
        let state = if disabled && source != "user"
            || policy.blocked(&d.command, source)
            || rule.is_some_and(|r| !r.enabled)
        {
            "disabled"
        } else if rule.is_none() {
            "absent"
        } else if selected.is_some() {
            "shadowed"
        } else {
            selected = rule;
            "selected"
        };
        d.trace.push((source, state));
    }
    let prefix = &ctx.prefix;
    if matches!(d.command.as_str(), "ssh" | "docker" | "wsl") {
        d.raw = before[offset + 1..].to_vec();
        if offset != 0 { d.raw.insert(0, "env".into()); }
    }
    d.args(&before[offset + 1..], prefix, selected);
    let Some(rule) = selected else {
        if d.trace.iter().all(|(_, s)| *s == "disabled") {
            d.reason = "disabled";
        }
        return d;
    };
    d.source = rule.source.clone();
    d.version = rule.version.clone();
    let scope = d
        .path
        .iter()
        .try_fold(rule, |r, key| r.children.get(key))
        .unwrap_or(rule);
    let mut files = scope.files;
    let mut directories = scope.directories;
    let mut items = &scope.positions;
    let mut filter = prefix.as_str();
    d.kind = "value";
    if let Some(key) = &d.pending {
        filter = &prefix[d.consumed..];
        items = scope.enums.get(key).unwrap_or(&scope.values);
        if scope.value_options.contains(key) || scope.enums.contains_key(key) {
            directories = scope.dir_options.contains(key);
            files = directories || scope.file_options.contains(key);
        }
    } else if d.end_options {
        items = &scope.values;
    } else if prefix.starts_with('-')
        || prefix.starts_with('/') && scope.options.iter().any(|s| s.starts_with('/'))
    {
        d.kind = "option";
        items = &scope.options;
    } else if d.positional.is_empty()
        && !(d.source == "builtin"
            && matches!(d.command.as_str(), "fsh" | "flash-sh")
            && d.path.is_empty())
        && !scope.subcommands.is_empty()
        && (d.path.is_empty() || !rule.children.is_empty())
    {
        d.kind = "subcommand";
        items = &scope.subcommands;
    } else if !d.positional.is_empty()
        && d.subcommand.is_some() && !rule.children.is_empty()
    {
        items = &scope.values;
    }
    // Collect the complete legal slot before filtering. A later edit can
    // widen a prefix result into a non-contiguous match.
    if !d.end_options
        && ctx.suffix.is_empty()
        && (!filter.contains(['/', '\\', '$', '`'])
            || filter.starts_with('/') && d.kind == "option")
    {
        d.matching = policy.matching;
    }
    let allowed = |v: &String| {
        if d.matching.is_none() && !v.starts_with(filter) {
            return false;
        }
        if d.kind != "option" {
            return true;
        }
        let used = |key: &String| {
            d.used[d.scope_start..]
                .iter()
                .any(|u| u == key || scope.canonical(u) == scope.canonical(key))
        };
        if scope
            .requires
            .get(v)
            .is_some_and(|keys| !keys.iter().all(used))
        {
            return false;
        }
        if used(v) && !scope.repeat.contains(v) {
            return false;
        }
        !scope.exclusive.iter().any(|group| {
            group
                .iter()
                .any(|k| scope.canonical(k) == scope.canonical(v))
                && group
                    .iter()
                    .any(|x| scope.canonical(x) != scope.canonical(v) && used(x))
        })
    };
    d.candidates = items.iter().filter(|v| allowed(v)).cloned().collect();
    if let Some(mode) = d.matching {
        if matching::select(d.candidates.iter().map(String::as_str), filter, mode).is_empty() {
            d.candidates.clear();
        }
    }
    for v in &d.candidates {
        if let Some(desc) = scope.descriptions.get(v) {
            d.descriptions.insert(v.clone(), desc.clone());
        }
    }
    d.candidates.sort();
    d.candidates.dedup();
    d.reason = if !d.candidates.is_empty() {
        "matched"
    } else if files && directories {
        "directories"
    } else if files {
        "files"
    } else {
        "empty"
    };
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_suffix_and_byte_ranges() {
        let left = "env X=v git -C '项目' che";
        let line = format!("{left}out after");
        let ctx = Context::parse(&line, left.len());
        let args = Context::arguments(&line, left.len());
        let mut d = decide(&args, &Policy::new("auto", ""), &[], false);
        let edit = d.edit(&line, left.len(), &ctx, &args);
        assert_eq!(&line[edit.start..left.len()], "che");
        assert_eq!(d.candidates, ["checkout"]);
        assert_eq!(edit.render("checkout", false, true, false, false), "check");
    }

    #[test]
    fn option_stop_and_policy() {
        for (line, mode, disabled, reason) in [
            ("git -- che", "auto", "", "files"),
            ("git che", "off", "", "disabled"),
            ("git che", "auto", "git@builtin", "generic"),
            ("git che", "static", "git@user", "matched"),
            ("git > che", "auto", "", "redirect"),
            ("echo $(touch marker) git che", "auto", "", "generic"),
        ] {
            let args = Context::arguments(line, line.len());
            assert_eq!(
                decide(&args, &Policy::new(mode, disabled), &[], false).reason,
                reason,
                "{line}"
            );
        }
    }
}
