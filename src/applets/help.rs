//! Shared by direct applets, pipeline stages and the shell's help builtin.
use crate::shell::Io;

const MANUAL: &str = include_str!("help.txt");

fn short_help(name: &str) -> bool {
    !matches!(
        name,
        "du" | "ls" | "sort" | "grep" | "egrep" | "fgrep" | "touch" | "nl" | "od"
    )
}

pub(crate) fn requested(name: &str, args: &[String]) -> bool {
    matches!(args, [flag] if flag == "--help" || (flag == "-h" && short_help(name)))
}

#[cold]
pub(crate) fn show(name: &str, short: bool, io: &Io) -> Option<i32> {
    let (syntax, body) = MANUAL.split("\n\n").find_map(|entry| {
        let (heading, body) = entry.split_once('\n')?;
        let (names, syntax) = heading.split_once(' ').unwrap_or((heading, ""));
        names
            .split(',')
            .any(|alias| alias == name)
            .then_some((syntax, body))
    })?;
    let usage = format!("{name} {syntax}");
    let usage = usage.trim_end();
    let text = if short {
        format!("{name}: {usage}\n")
    } else {
        let flags = if short_help(name) {
            "-h, --help"
        } else {
            "--help"
        };
        format!(
            "Usage: {usage}\n{}\n\n  {flags}  查看完整帮助    help -s {name}  只看用法\n",
            body.trim_end()
        )
    };
    Some(if io.out(&text) { 0 } else { 141 })
}

#[cfg(test)]
mod tests {
    #[test]
    fn manual_covers_each_applet_once() {
        let mut names = Vec::new();
        for entry in super::MANUAL.trim_end().split("\n\n") {
            let (heading, body) = entry.split_once('\n').unwrap();
            let (description, examples) = body.split_once("\n示例\n").expect(heading);
            assert!(
                !description.trim().is_empty() && !examples.trim().is_empty(),
                "{heading}"
            );
            names.extend(heading.split_whitespace().next().unwrap().split(','));
        }
        names.sort_unstable();
        assert_eq!(names.join(" "), super::super::names());
    }
}
