//! Literal rule lookup shared by the editor and offline diagnostics.
//! Only the CLI accepts fixture data. There is no implicit directory scan.
use super::Context;
use std::borrow::Cow;

pub(super) const SOURCES: [&str; 4] = ["user", "installed", "builtin", "generated"];

#[derive(Clone, Default, Debug)]
pub(super) struct Rule {
    pub source: String,
    pub command: String,
    pub version: String,
    pub extends: Option<String>,
    pub subcommands: Vec<String>,
    pub options: Vec<String>,
    pub value_options: Vec<String>,
    pub values: Vec<String>,
    pub enum_option: Option<String>,
    pub positions: Vec<String>,
    pub files: bool,
    pub enabled: bool,
}

fn words(s: &str) -> Vec<String> {
    s.split_ascii_whitespace().map(str::to_owned).collect()
}

// Small reference rules exercise routing before the full S77-S79 inventory.
fn builtin(command: &str) -> Option<Rule> {
    let (subs, options, takes) = match command {
        "git" => ("add branch checkout cherry cherry-pick clone commit diff fetch log push restore status switch", "-C -c --git-dir --work-tree --help --version", "-C -c --git-dir --work-tree"),
        "npm" => ("install run test", "--prefix --version --help", "--prefix"),
        "cargo" => ("build check run test", "--help --version --message-format --manifest-path --bin --test", "--message-format --manifest-path --bin --test"),
        "fsh" | "flash-sh" => ("", "--applets --completions --doctor --help --inspect --norc --noprofile --version --timeout", "--timeout"),
        "jq" => ("", "-r -c -s -n --raw-output --compact-output", ""),
        _ => return None,
    };
    let mut rule = Rule {
        source: "builtin".into(),
        command: command.into(),
        version: "1".into(),
        subcommands: words(subs),
        options: words(options),
        value_options: words(takes),
        files: true,
        enabled: true,
        ..Rule::default()
    };
    if command == "cargo" {
        rule.enum_option = Some("--message-format".into());
        rule.values=words("human short json json-diagnostic-short json-diagnostic-rendered-ansi json-render-diagnostics");
    }
    Some(rule)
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

pub(super) struct Policy<'a> {
    pub mode: &'a str,
    pub disabled: &'a str,
}

impl<'a> Policy<'a> {
    pub fn new(mode: &str, disabled: &'a str) -> Self {
        Self {
            mode: match mode {
                "off" => "off",
                "static" => "static",
                _ => "auto",
            },
            disabled,
        }
    }

    fn blocked(&self, command: &str, source: &str) -> bool {
        self.mode == "off"
            || self.disabled.split(',').any(|entry| {
                let (cmd, layer) = entry.trim().split_once('@').unwrap_or((entry.trim(), "*"));
                (cmd == "*" || name(cmd) == command) && (layer == "*" || layer == source)
            })
    }
}

#[derive(Default, Debug)]
pub(super) struct Decision {
    pub command: String,
    pub subcommand: Option<String>,
    pub used: Vec<String>,
    pub pending: Option<String>,
    pub positional: Vec<String>,
    pub end_options: bool,
    pub source: String,
    pub version: String,
    pub reason: &'static str,
    pub candidates: Vec<String>,
    pub consumed: usize,
    pub trace: Vec<(&'static str, &'static str)>,
}

impl Decision {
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
            self.candidates.retain(|v| edit.fits(v));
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
        let takes = |key: &str| rule.is_some_and(|r| r.value_options.iter().any(|k| k == key));
        for arg in args {
            if self.pending.take().is_some() {
                continue;
            }
            if !self.end_options && arg == "--" {
                self.end_options = true;
                continue;
            }
            if !self.end_options && arg.starts_with("--") {
                let key = arg.split('=').next().unwrap();
                self.used.push(key.into());
                if !arg.contains('=') && takes(key) {
                    self.pending = Some(key.into());
                }
            } else if !self.end_options && arg.starts_with('-') && arg.len() > 1 {
                let mut flags = arg[1..].chars().peekable();
                while let Some(flag) = flags.next() {
                    let key = format!("-{flag}");
                    self.used.push(key.clone());
                    if takes(&key) {
                        if flags.peek().is_none() {
                            self.pending = Some(key);
                        }
                        break;
                    }
                }
            } else if !self.end_options
                && self.subcommand.is_none()
                && self.positional.is_empty()
                && rule.is_some_and(|r| r.subcommands.contains(arg))
            {
                self.subcommand = Some(arg.clone());
            } else {
                self.positional.push(arg.clone());
            }
        }
        if !self.end_options && self.pending.is_none() && current.starts_with('-') {
            if let Some((key, _)) = current.split_once('=') {
                self.consumed = key.len() + 1;
                self.pending = Some(key.into());
            } else if !current.starts_with("--") {
                for (i, c) in current.char_indices().skip(1) {
                    let key = format!("-{c}");
                    if takes(&key) && i + c.len_utf8() < current.len() {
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
    if before.first().is_some_and(|v| name(v) == "env") {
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
    if shadowed || d.command == "jq" && raw != "jq" {
        d.reason = "shadowed";
        return d;
    }
    let built = builtin(&d.command);
    let mut selected = None;
    for source in SOURCES {
        let rule = fixtures
            .iter()
            .find(|r| r.source == source && name(&r.command) == d.command)
            .or_else(|| built.as_ref().filter(|r| r.source == source));
        let state = if policy.blocked(&d.command, source) || rule.is_some_and(|r| !r.enabled) {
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
    d.args(&before[offset + 1..], prefix, selected);
    let Some(rule) = selected else {
        if d.trace.iter().all(|(_, s)| *s == "disabled") {
            d.reason = "disabled";
        }
        return d;
    };
    d.source = rule.source.clone();
    d.version = rule.version.clone();
    let (items, filter) = if d.pending.is_some() {
        let values = if rule.enum_option.is_none() || rule.enum_option == d.pending {
            rule.values.as_slice()
        } else {
            &[]
        };
        (values, &prefix[d.consumed..])
    } else if !d.end_options && prefix.starts_with('-') {
        (rule.options.as_slice(), prefix.as_str())
    } else if !d.end_options
        && d.subcommand.is_none()
        && d.positional.is_empty()
        && !rule.subcommands.is_empty()
    {
        (rule.subcommands.as_slice(), prefix.as_str())
    } else {
        (rule.positions.as_slice(), prefix.as_str())
    };
    d.candidates = items
        .iter()
        .filter(|v| v.starts_with(filter))
        .cloned()
        .collect();
    d.candidates.sort();
    d.candidates.dedup();
    d.reason = if !d.candidates.is_empty() {
        "matched"
    } else if rule.files {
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
