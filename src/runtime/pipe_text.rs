//! Windows LF record consumers only. Never rewrite a producer, byte stream or file.

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Text,
    Legacy,
    Strict,
}

impl Mode {
    pub fn for_shell(sh: &crate::shell::Shell, temps: &[(String, String)]) -> Self {
        if !cfg!(windows) || sh.opts.strict_line_endings {
            return Self::Strict;
        }
        let value = temps
            .iter()
            .rev()
            .find(|(k, _)| k == "FLASH_SH_PIPE_TEXT")
            .map(|(_, v)| v.clone())
            .or_else(|| sh.get_str("FLASH_SH_PIPE_TEXT"));
        if value.as_deref() == Some("legacy") {
            Self::Legacy
        } else {
            Self::Text
        }
    }
}
