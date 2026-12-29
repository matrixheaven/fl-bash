//! Bounded, offline GNU MO lookup for UTF-8 singular messages.
use crate::shell::Shell;
use std::io::Read;

pub fn lookup(sh: &Shell, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let domain = sh.get_str("TEXTDOMAIN")?;
    let root = sh.get_str("TEXTDOMAINDIR")?;
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|k| sh.get_str(k).filter(|s| !s.is_empty()))?;
    let component = |s: &str| {
        !matches!(s, "" | "." | "..")
            && !s.contains(['/', '\\', ':'])
            && !s.chars().any(char::is_control)
    };
    let base = locale.split(['.', '@']).next()?;
    if matches!(base, "C" | "POSIX")
        || !component(&locale)
        || !component(base)
        || !component(&domain)
        || root.is_empty()
        || root.replace('\\', "/").starts_with("//")
    {
        return None;
    }
    let root = crate::path::resolve(&sh.cwd, &root);
    let lang = base.split(['_', '-']).next()?;
    let names = [locale.as_str(), base, lang];
    for (i, name) in names.iter().enumerate() {
        if names[..i].contains(name) || !component(name) {
            continue;
        }
        let file = root
            .join(name)
            .join("LC_MESSAGES")
            .join(format!("{domain}.mo"));
        const LIMIT: u64 = 8 << 20;
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
        {
            continue;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(file)
            .ok()?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > LIMIT {
            return None;
        }
        if let Some(text) = message(&bytes, key) {
            return (text != key && !text.is_empty()).then(|| text.to_owned());
        }
    }
    None
}

fn message<'a>(data: &'a [u8], key: &str) -> Option<&'a str> {
    let decode = match data.get(..4)? {
        [0xde, 0x12, 0x04, 0x95] => u32::from_le_bytes,
        [0x95, 0x04, 0x12, 0xde] => u32::from_be_bytes,
        _ => return None,
    };
    let get = |at: usize| Some(decode(data.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize);
    if get(4)? >> 16 != 0 {
        return None;
    }
    let (count, keys, values) = (get(8)?, get(12)?, get(16)?);
    let entry = |table: usize, index: usize| {
        let at = table.checked_add(index.checked_mul(8)?)?;
        let len = get(at)?;
        let start = get(at.checked_add(4)?)?;
        let end = start.checked_add(len)?;
        if *data.get(end)? != 0 {
            return None;
        }
        data.get(start..end)
    };
    // GNU catalogs sort originals by their untranslated byte sequence.
    let (mut lo, mut hi) = (0, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match entry(keys, mid)?.cmp(key.as_bytes()) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => {
                let value = entry(values, mid)?;
                if value.len() > 65536 || value.contains(&0) {
                    return None;
                }
                return std::str::from_utf8(value).ok();
            }
        }
    }
    None
}
