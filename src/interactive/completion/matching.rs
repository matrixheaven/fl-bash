//! Match literal labels only. No shell expansion, edit distance or path search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mode {
    Prefix,
    Fallback,
    Fuzzy,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "prefix" => Some(Self::Prefix),
            "fallback" => Some(Self::Fallback),
            "fuzzy" => Some(Self::Fuzzy),
            _ => None,
        }
    }
}

pub const WEAK: u8 = 2;

pub fn grade(label: &str, query: &str) -> Option<u8> {
    if label == query {
        return Some(0);
    }
    if label.starts_with(query) {
        return Some(1);
    }
    let stem = |s: &str| s.bytes().take_while(|c| matches!(c, b'-' | b'/')).count();
    let n = stem(query);
    if n != stem(label) || n == query.len() {
        return None;
    }
    let (label, query) = (&label[n..], &query[n..]);
    let mut initials = label
        .split(['-', '_', '.', ':'])
        .filter_map(|w| w.chars().next());
    if query.chars().all(|c| initials.any(|x| x == c)) {
        return Some(2);
    }
    if label.contains(query) {
        return Some(3);
    }
    let mut chars = label.chars();
    query.chars().all(|c| chars.any(|x| x == c)).then_some(4)
}

pub fn select<'a>(labels: impl Iterator<Item = &'a str>, query: &str, mode: Mode) -> Vec<usize> {
    let mut hits: Vec<_> = labels
        .enumerate()
        .filter_map(|(i, label)| {
            let g = grade(label, query)?;
            (mode != Mode::Prefix || g < WEAK).then_some((g, i))
        })
        .collect();
    if mode == Mode::Fallback && hits.iter().any(|&(g, _)| g < WEAK) {
        hits.retain(|&(g, _)| g < WEAK);
    }
    hits.sort_by_key(|&(grade, _)| grade);
    hits.into_iter().map(|(_, i)| i).collect()
}

#[cfg(windows)]
pub fn locations(label: &str, query: &str) -> String {
    let mut chars = label.chars().enumerate();
    query
        .chars()
        .filter_map(|q| {
            chars
                .find(|&(_, c)| c == q)
                .map(|(i, _)| (i + 1).to_string())
        })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiers_and_unicode() {
        let names = ["cherry-pick", "copy", "scope", "co", "checkout"];
        assert_eq!(select(names.into_iter(), "co", Mode::Fallback), [3, 1]);
        assert_eq!(select(names.into_iter(), "co", Mode::Fuzzy), [3, 1, 2, 4]);
        assert_eq!(grade("cherry-pick", "cp"), Some(2));
        assert_eq!(grade("编译项目", "译目"), Some(4));
        assert_eq!(grade("--project", "-pr"), None);
        assert_eq!(grade("--project", "--"), Some(1));
    }
}
