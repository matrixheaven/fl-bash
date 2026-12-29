//! Literal completion context. Offsets refer to the original UTF-8 buffer.
//! Never evaluate substitutions while finding word boundaries.
#[derive(Default, Debug)]
pub(super) struct Context {
    pub start: usize,
    pub command_range: std::ops::Range<usize>,
    pub prefix: String,
    pub quote: Option<char>,
    pub allow_variables: bool,
    pub words: Vec<String>,
    pub index: usize,
    pub redirect: bool,
    suffix: String,
    has_tail: bool,
    at_end: bool,
}

impl Context {
    pub fn parse(text: &str, cursor: usize) -> Self {
        let mut ctx = Self {
            at_end: cursor == text.len(),
            ..Self::default()
        };
        let mut chars = text.char_indices().peekable();
        let mut start = 0;
        let mut value = String::new();
        let mut quote = None;
        let mut redirect = false;
        let mut assignment = false;
        loop {
            let (i, c) = chars.next().unwrap_or((text.len(), '\0'));
            if i == cursor {
                ctx.start = start;
                ctx.prefix = value.clone();
                ctx.quote = quote;
                ctx.index = ctx.words.len();
                ctx.redirect = redirect || assignment;
            }
            let separator = matches!(c, ';' | '|' | '&' | '(' | ')' | '\n');
            let redir = matches!(c, '<' | '>');
            let drive = c == ':'
                && value.len() == 1
                && value.as_bytes()[0].is_ascii_alphabetic()
                && chars
                    .peek()
                    .is_some_and(|(_, next)| matches!(next, '/' | '\\'));
            if c == '=' && quote.is_none() && ctx.words.is_empty() && crate::parser::is_name(&value)
            {
                assignment = true;
            }
            let split = matches!(c, '=' | ':') && !drive && !redirect && !assignment;
            if i == text.len()
                || quote.is_none() && (separator || redir || split || c.is_whitespace())
            {
                let current = start <= cursor && cursor <= i;
                if current {
                    ctx.suffix = value
                        .strip_prefix(&ctx.prefix)
                        .unwrap_or_default()
                        .to_owned();
                    ctx.has_tail = i > cursor;
                }
                let fd = redir && value.bytes().all(|b| b.is_ascii_digit());
                if current || i > start && !assignment && !redirect && !fd {
                    if ctx.words.is_empty() {
                        ctx.command_range = start..i;
                    }
                    ctx.words.push(std::mem::take(&mut value));
                }
                if i == text.len() {
                    break;
                }
                if separator {
                    if i >= cursor {
                        break;
                    }
                    ctx.words.clear();
                    redirect = false;
                } else if redir {
                    redirect = true;
                } else if split {
                    ctx.words.push(c.to_string());
                } else if i > start {
                    redirect = false;
                }
                assignment = false;
                start = i + 1;
                value.clear();
                continue;
            }
            match (quote, c) {
                (Some(q), _) if q == c => quote = None,
                (None, '\'' | '"') => quote = Some(c),
                (None | Some('"'), '\\') => {
                    // Keep native separators, including the last one. Only
                    // consume an escape if it belongs to this side of Tab.
                    if chars.peek().is_some_and(|&(j, next)| {
                        j != cursor
                            && (matches!(next, '"' | '$' | '\\' | '\x60')
                                || quote.is_none()
                                    && (next.is_whitespace()
                                        || "';&|()<>[]*?!#{}~=:".contains(next)))
                    }) {
                        value.push(chars.next().unwrap().1);
                    } else {
                        value.push(c);
                    }
                }
                _ => value.push(c),
            }
        }
        ctx
    }

    // The editor replaces start..cursor only. Leave existing quotes, the
    // rest of this token and subsequent arguments in their original bytes.
    pub fn render(
        &self,
        name: &str,
        directory: bool,
        complete: bool,
        noquote: bool,
        nospace: bool,
    ) -> String {
        let mut value = name.to_owned();
        if directory && !value.ends_with(['/', '\\']) {
            value.push('/');
        }
        if self.prefix.contains('\\') && !self.prefix.contains('/') && value.contains('/') {
            // Map /c/... to C:\... before converting separators.
            value = crate::path::to_native(&value).replace('/', "\\");
        }
        let mut candidate = value.as_str();
        if !self.suffix.is_empty() {
            if let Some(short) = candidate.strip_suffix(&self.suffix) {
                // The directory prefix may have been expanded or corrected.
                // Only the leaf before the cursor must still fit.
                let leaf = self.prefix.rsplit(['/', '\\']).next().unwrap_or_default();
                if short.rsplit(['/', '\\']).next().unwrap_or_default().len() >= leaf.len() {
                    candidate = short;
                }
            }
        }
        let mut result = if noquote {
            candidate.to_owned()
        } else {
            super::quoted(candidate, self.quote, complete && !self.has_tail, self.allow_variables)
        };
        if complete && self.at_end && !directory && !nospace {
            result.push(' ');
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_drives_redirects_and_suffix() {
        let left = r#"X=y show --path="中"#;
        let ctx = Context::parse(&format!(r#"{left}.txt" after; unrelated"#), left.len());
        assert_eq!(ctx.words, ["show", "--path", "=", "中.txt", "after"]);
        assert_eq!((ctx.index, ctx.prefix.as_str()), (3, "中"));
        assert_eq!(
            ctx.render("中文 a.txt", false, true, false, false),
            r#""中文 a"#
        );
        let text = r"show arg:C:\dir\";
        let ctx = Context::parse(text, text.len());
        assert_eq!(ctx.words, ["show", "arg", ":", r"C:\dir\"]);
        assert_eq!(
            ctx.render("C:/dir/sub/", true, true, false, false),
            r"C:\\dir\\sub\\"
        );
        for text in ["show>ab", "cd 2>> ab", "show < ab"] {
            let ctx = Context::parse(text, text.len());
            assert!(ctx.redirect);
            assert_eq!(ctx.prefix, "ab");
        }
        let ctx = Context::parse("show >out next", 14);
        assert_eq!(ctx.words, ["show", "next"]);
    }
}
