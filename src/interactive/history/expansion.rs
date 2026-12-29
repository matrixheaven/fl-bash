//! Interactive input only. Never rescan text inserted from history.
use super::{state, History};
use crate::{parser::Parser, shell::Shell};

pub(crate) struct Expansion {
    pub text: String,
    pub print_only: bool,
}

pub(crate) fn expand(sh: &Shell, pending: &str, input: &str) -> Result<Option<Expansion>, String> {
    scan(state(sh), pending, input, sh.opts.comments_enabled())
}

#[derive(Default)]
struct Context {
    quote: Option<char>,
    escaped: bool,
    comment: bool,
    in_word: bool,
}

impl Context {
    fn consume(&mut self, c: char, comments: bool) -> bool {
        if self.comment {
            if c == '\n' {
                self.comment = false;
                self.in_word = false;
            }
            return false;
        }
        if self.escaped {
            self.escaped = false;
            return false;
        }
        if self.quote == Some('\'') {
            if c == '\'' {
                self.quote = None;
            }
            return false;
        }
        match c {
            '\\' => self.escaped = true,
            '"' => {
                self.quote = if self.quote.is_some() {
                    None
                } else {
                    Some('"')
                }
            }
            '\'' if self.quote.is_none() => self.quote = Some('\''),
            '#' if comments && !self.in_word && self.quote.is_none() => self.comment = true,
            _ => {}
        }
        self.in_word = self.quote.is_some() || !(c.is_whitespace() || ";&|()<>".contains(c));
        c == '!'
    }
}

fn scan(
    history: Option<&History>,
    pending: &str,
    input: &str,
    comments: bool,
) -> Result<Option<Expansion>, String> {
    let mut ctx = Context::default();
    for c in pending.chars() {
        ctx.consume(c, comments);
    }
    let mut text = String::new();
    let mut print_only = false;
    let mut copied = 0;
    let mut chars = input.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !ctx.consume(c, comments) || input[..i].ends_with('$') || input[..i].ends_with("${") {
            continue;
        }
        let Some(&(_, next)) = chars.peek() else {
            continue;
        };
        if next.is_whitespace() || matches!(next, '=' | '(' | ')' | '"' | '\'') {
            continue;
        }
        let start = i + 1;
        let end = if matches!(next, '!' | '$') {
            start + 1
        } else {
            start
                + input[start..]
                    .find(|c: char| c.is_whitespace() || ":;|&()<>\"'\\".contains(c))
                    .unwrap_or(input.len() - start)
        };
        let event = &input[start..end];
        let entry = history
            .and_then(|h| match event {
                "!" | "$" => h.entries.back(),
                "" => None,
                prefix => h.entries.iter().rev().find(|e| e.starts_with(prefix)),
            })
            .ok_or_else(|| format!("!{event}: event not found"))?;
        text.push_str(&input[copied..i]);
        if event == "$" {
            let word = Parser::last_history_word(entry, comments)
                .ok_or_else(|| "!$: no last word".to_owned())?;
            text.push_str(&word);
        } else {
            text.push_str(entry);
        }
        copied = end;
        if input[end..].starts_with(":p") {
            copied += 2;
            print_only = true;
        } else if input[end..].starts_with(':') {
            return Err(format!("!{event}: unsupported history modifier"));
        }
        while chars.peek().is_some_and(|&(pos, _)| pos < copied) {
            chars.next();
        }
    }
    if copied == 0 {
        return Ok(None);
    }
    text.push_str(&input[copied..]);
    Ok(Some(Expansion { text, print_only }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_events_keep_source_and_do_not_recurse() {
        let mut h = History::default();
        h.entries.extend(
            ["echo first", "echo 中文", "printf '%s' 'two !! words'"]
                .map(super::super::Entry::from),
        );
        let expand = |s| scan(Some(&h), "", s, true).unwrap().unwrap().text;
        assert_eq!(expand("!echo; !!"), "echo 中文; printf '%s' 'two !! words'");
        assert_eq!(expand("echo !$"), "echo 'two !! words'");
        assert_eq!(expand("echo \"!echo\""), "echo \"echo 中文\"");
        assert!(
            scan(Some(&h), "", "!echo:p\n", true)
                .unwrap()
                .unwrap()
                .print_only
        );
        assert!(scan(Some(&h), "", "!!; !missing", true).is_err());
        assert!(scan(None, "", "!!", true).is_err());
        assert_eq!(
            Parser::last_history_word(r"echo one\ two # tail", true).unwrap(),
            r"one\ two"
        );
    }

    #[test]
    fn literal_bangs_and_multiline_quotes() {
        for input in [
            r"echo \!!",
            "echo '!!'",
            "echo $! ${!ref}",
            "! false",
            "[[ a != b ]]",
            "echo ok # !!",
            "echo 'a\n!!'",
        ] {
            assert!(scan(None, "", input, true).unwrap().is_none(), "{input}");
        }
        assert!(scan(None, "echo 'a\n", "!!'\n", true).unwrap().is_none());
        assert!(scan(None, "echo \"a\n", "!!\"\n", true).is_err());
    }
}
