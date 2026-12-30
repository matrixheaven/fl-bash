//! The supported subset of Readline key bindings. Configuration never runs shell code.
use crate::shell::{Io, Shell};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum EditMode {
    #[default]
    Default,
    Emacs,
    Vi,
    Off,
}

impl EditMode {
    pub(crate) fn emacs(self, interactive: bool) -> bool {
        self == Self::Emacs || self == Self::Default && interactive
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Map { Emacs, ViInsert, ViCommand }

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key(pub u16, pub char);

// Outside the Windows virtual-key range. Both console Alt and VT ESC
// prefixes use this identity, including when a binding targets a Meta action.
pub(super) const META: u16 = 0x100;
#[cfg(windows)]
pub(super) const BACK_TAB: u16 = 0x101;

#[derive(Clone, Default)]
pub(crate) struct Keymaps {
    bindings: BTreeMap<(Map, Vec<Key>), Option<Key>>,
}

const FUNCTIONS: &[(&str, Key)] = &[
    ("accept-line", Key(0, '\r')), ("backward-char", Key(0, '\x02')),
    ("backward-delete-char", Key(0, '\x08')), ("backward-kill-word", Key(0, '\x17')),
    ("backward-word", Key(META, 'b')), ("forward-word", Key(META, 'f')),
    ("kill-word", Key(META, 'd')), ("yank", Key(0, '\x19')), ("yank-pop", Key(META, 'y')),
    ("beginning-of-line", Key(0, '\x01')), ("clear-screen", Key(0, '\x0c')),
    ("complete", Key(0, '\t')), ("delete-char", Key(0x2e, '\0')),
    ("end-of-line", Key(0, '\x05')), ("forward-char", Key(0, '\x06')),
    ("kill-line", Key(0, '\x0b')), ("next-history", Key(0, '\x0e')),
    ("previous-history", Key(0, '\x10')), ("quoted-insert", Key(0, '\x16')),
    ("reverse-search-history", Key(0, '\x12')), ("undo", Key(0, '\x1f')),
    ("unix-line-discard", Key(0, '\x15')),
];

impl Map {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "emacs" | "emacs-standard" => Some(Self::Emacs),
            "vi" | "vi-move" | "vi-command" => Some(Self::ViCommand),
            "vi-insert" | "vi-insertion" => Some(Self::ViInsert),
            _ => None,
        }
    }
}

impl Key {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(text);
        if text == "\\C-?" { return Some(Key(0, '\x7f')); }
        if let Some(tail) = text.strip_prefix("\\C-").or_else(|| text.strip_prefix("Control-")) {
            let mut chars = tail.chars();
            let c = chars.next()?;
            return (chars.next().is_none() && c.is_ascii() && ('@'..='_').contains(&c.to_ascii_uppercase()))
                .then(|| Key(0, (c.to_ascii_uppercase() as u8 & 31) as char));
        }
        if let Some(tail) = text.strip_prefix("\\e").or_else(|| text.strip_prefix("\\M-"))
            .or_else(|| text.strip_prefix("Meta-")) {
            if tail.len() == 1 && tail.as_bytes()[0].is_ascii_alphabetic() {
                return Some(Key(META, tail.as_bytes()[0].to_ascii_lowercase() as char));
            }
        }
        match text {
            "\\e[A" => Some(Key(0x26, '\0')), "\\e[B" => Some(Key(0x28, '\0')),
            "\\e[C" => Some(Key(0x27, '\0')), "\\e[D" => Some(Key(0x25, '\0')),
            "\\e[H" => Some(Key(0x24, '\0')), "\\e[F" => Some(Key(0x23, '\0')),
            "\\e[3~" => Some(Key(0x2e, '\0')), "\\e" => Some(Key(0, '\x1b')),
            "\\t" | "Tab" => Some(Key(0, '\t')), "\\r" | "Return" => Some(Key(0, '\r')),
            "\\d" => Some(Key(0, '\x7f')), "\\\\" => Some(Key(0, '\\')),
            _ => {
                let mut chars = text.chars();
                let c = chars.next()?;
                chars.next().is_none().then_some(Key(0, c))
            }
        }
    }

    fn label(self) -> String {
        let Key(vk, c) = self;
        match vk {
            META => format!("\\e{c}"),
            0x26 => "\\e[A".into(), 0x28 => "\\e[B".into(),
            0x27 => "\\e[C".into(), 0x25 => "\\e[D".into(),
            0x24 => "\\e[H".into(), 0x23 => "\\e[F".into(), 0x2e => "\\e[3~".into(),
            _ if c == '\x7f' => "\\d".into(),
            _ if c.is_ascii_control() => format!("\\C-{}", ((c as u8 | 64) as char).to_ascii_lowercase()),
            _ => c.escape_default().to_string(),
        }
    }
}

fn sequence(text: &str) -> Option<Vec<Key>> {
    let text = text.trim();
    let mut rest = text.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(text);
    let mut keys = Vec::new();
    while !rest.is_empty() {
        let (key, size) = if let Some(key) = Key::parse(rest) {
            (key, rest.len())
        } else if rest.starts_with('\\') {
            let size = if rest.starts_with("\\C-") || rest.starts_with("\\M-") { 4 }
                else if rest.starts_with("\\e[3~") { 5 }
                else if rest.starts_with("\\e[") { 4 }
                else if rest.starts_with("\\e") { 3 }
                else { 2 };
            (Key::parse(rest.get(..size)?)?, size)
        } else {
            let c = rest.chars().next()?;
            (Key(0, c), c.len_utf8())
        };
        keys.push(match key { Key(0, '\x7f') => Key(0, '\x08'), _ => key });
        rest = &rest[size..];
    }
    (!keys.is_empty()).then_some(keys)
}

fn condition(sh: &Shell, test: &str) -> bool {
    let test = test.trim();
    let Some((name, arg)) = test.split_once('=') else {
        return ["bash", "flash-sh", "fsh", "fl-bash"].iter().any(|n| test.eq_ignore_ascii_case(n));
    };
    let arg = arg.trim();
    match name.trim() {
        "mode" | "editing-mode" => match arg {
            "vi" => sh.opts.edit_mode == EditMode::Vi,
            "emacs" => default_map(sh) == Map::Emacs && sh.opts.edit_mode != EditMode::Off,
            _ => false,
        },
        "term" => sh.get_str("TERM").is_some_and(|term|
            term == arg || term.split_once('-').is_some_and(|(base, _)| base == arg)),
        _ => false,
    }
}

fn setting(sh: &mut Shell, map: &mut Map, line: &str) -> Result<(), &'static str> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') { return Ok(()); }
    if let Some(r) = line.strip_prefix("set ") {
        let (setting, arg) = r.split_once(char::is_whitespace).ok_or("expected a setting value")?;
        let arg = arg.split('#').next().unwrap_or_default().trim();
        match setting {
            "editing-mode" => {
                sh.opts.edit_mode = match arg { "emacs" => EditMode::Emacs, "vi" => EditMode::Vi, _ => return Err("unknown editing mode") };
                *map = default_map(sh);
            }
            "keymap" => *map = Map::parse(arg).ok_or("unknown keymap")?,
            _ => return Err("unsupported setting"),
        }
        return Ok(());
    }
    let split = line.rsplit_once(':').ok_or("expected a key and function separated by ':'")?;
    let key = sequence(split.0).ok_or("unsupported key sequence")?;
    let function = split.1.split('#').next().unwrap_or_default().trim();
    let action = FUNCTIONS.iter().find(|(name, _)| *name == function).map(|(_, key)| *key).ok_or("unsupported editing function")?;
    sh.rare.get_or_insert_with(Default::default).keymaps.bindings.insert((*map, key), Some(action));
    Ok(())
}

fn default_map(sh: &Shell) -> Map {
    if sh.opts.edit_mode == EditMode::Vi { Map::ViInsert } else { Map::Emacs }
}

fn load(sh: &mut Shell, io: &Io, path: &Path, missing_ok: bool) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(e) => { sh.errf(io, format_args!("bind: {}: {e}", path.display())); return 1; }
    };
    let mut map = default_map(sh);
    let mut status = 0;
    let mut blocks = Vec::new();
    let mut active = true;
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        let (directive, arg) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let result = match directive {
            "$if" => {
                blocks.push((active, false, index + 1));
                active = active && condition(sh, arg.split('#').next().unwrap_or_default());
                if arg.trim().is_empty() { Err("missing $if condition") } else { Ok(()) }
            }
            "$else" => match blocks.last_mut() {
                Some((parent, seen, _)) if !*seen => {
                    *seen = true;
                    active = *parent && !active;
                    Ok(())
                }
                _ => Err("unexpected $else"),
            },
            "$endif" => match blocks.pop() {
                Some((parent, _, _)) => { active = parent; Ok(()) }
                None => Err("unexpected $endif"),
            },
            _ if active => setting(sh, &mut map, line),
            _ => Ok(()),
        };
        if let Err(message) = result {
            sh.errf(io, format_args!("{}:{}: {message}", path.display(), index + 1));
            status = 1;
        }
    }
    for (_, _, line) in blocks {
        sh.errf(io, format_args!("{}:{line}: missing $endif", path.display()));
        status = 1;
    }
    status
}

#[cfg(windows)]
pub(super) fn load_default(sh: &mut Shell, io: &Io) {
    let path = sh.get_str("INPUTRC").filter(|s| !s.is_empty()).map(|s| crate::path::resolve(&sh.cwd, &s))
        .or_else(|| super::home(sh).map(|home| home.join(".inputrc")));
    if let Some(path) = path { let _ = load(sh, io, &path, true); }
}

pub(crate) fn builtin(sh: &mut Shell, args: &[String], io: &Io) -> i32 {
    let mut args = args.iter().map(String::as_str);
    let mut map = default_map(sh);
    let mut status = 0;
    while let Some(arg) = args.next() {
        match arg {
            "-m" => if let Some(selected) = args.next().and_then(Map::parse) { map = selected; }
                else { sh.err_kv(io, "bind", &"unknown or missing keymap"); return 2; },
            "-f" => if let Some(name) = args.next() { let path = crate::path::resolve(&sh.cwd, name); status |= load(sh, io, &path, false); }
                else { sh.err_kv(io, "bind", &"-f requires a file"); return 2; },
            "-r" => if let Some(key) = args.next().and_then(sequence) {
                sh.rare.get_or_insert_with(Default::default).keymaps.bindings.insert((map, key), None);
            } else { sh.err_kv(io, "bind", &"-r requires a supported key"); return 2; },
            "-l" => for (name, _) in FUNCTIONS { io.outf(format_args!("{name}\n")); },
            "-p" | "-P" | "-q" => {
                let query = if arg == "-q" { args.next() } else { None };
                let bindings = sh.rare.as_ref().map(|r| &r.keymaps.bindings);
                let mut any = false;
                for (name, action) in FUNCTIONS.iter().filter(|(name, _)| query.is_none_or(|q| q == *name)) {
                    let default = (vec![*action], Some(*action));
                    let overrides = bindings.into_iter().flat_map(|m| m.iter()).filter(|((kind, _), _)| *kind == map)
                        .map(|((_, k), v)| (k.clone(), *v));
                    let keys: BTreeMap<_, _> = std::iter::once(default).chain(overrides).collect();
                    for (key, _) in keys.into_iter().filter(|(_, v)| *v == Some(*action)) {
                        any = true;
                        io.outf(format_args!("\"{}\": {name}\n", key.iter().map(|k| k.label()).collect::<String>()));
                    }
                }
                if arg == "-q" && !any { status = 1; }
            }
            _ => if let Err(message) = setting(sh, &mut map, arg) { sh.err_kv2(io, "bind", &arg, &message); status = 1; },
        }
    }
    status
}

#[cfg(windows)]
impl Keymaps {
    pub(super) fn mapped(&self, vi: bool, command: bool, prefix: &mut Vec<Key>, key: Key) -> Option<Option<Key>> {
        if self.bindings.is_empty() { return None; }
        if !prefix.is_empty() && matches!(key.1, '\x1b' | '\x07' | '\x03') {
            prefix.clear();
            return (key.1 != '\x03').then_some(None);
        }
        let map = if !vi { Map::Emacs } else if command { Map::ViCommand } else { Map::ViInsert };
        let key = match key {
            Key(META, _) => key,
            Key(vk @ (0x23..=0x28 | 0x2e), _) => Key(vk, '\0'),
            Key(_, '\x7f') => Key(0, '\x08'),
            Key(_, c) => Key(0, c),
        };
        let pending = !prefix.is_empty();
        prefix.push(key);
        // An unbound sequence must not leave its first key waiting forever.
        let mut binding = None;
        for ((kind, keys), action) in &self.bindings {
            if *kind != map || !keys.starts_with(prefix) { continue; }
            if keys.len() == prefix.len() { binding = Some(*action); }
            else if action.is_some() { return Some(None); }
        }
        prefix.clear();
        binding.or_else(|| pending.then_some(None))
    }
}
