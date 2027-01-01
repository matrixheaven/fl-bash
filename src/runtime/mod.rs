use crate::shell::Shell;
pub mod dates;
pub mod files;
pub mod json;
pub mod locale;
pub mod pipe_text;
pub mod regex;
/// Non-generic in-place O(n log n) heapsort: `op(i, j, false)` returns `a[i] < a[j]`,
/// and `op(i, j, true)` swaps `i` and `j`. Lets cold metadata sorts share one ~250 B body
/// instead of ~3 KB of monomorphized `slice::sort_unstable` per element type.
pub fn compact_sort(n: usize, op: &mut dyn FnMut(usize, usize, bool) -> bool) {
    if n < 2 {
        return;
    }
    fn sift(mut i: usize, end: usize, op: &mut dyn FnMut(usize, usize, bool) -> bool) {
        loop {
            let mut c = (i << 1) + 1;
            if c >= end {
                break;
            }
            if c + 1 < end && op(c, c + 1, false) {
                c += 1;
            }
            if op(i, c, false) {
                op(i, c, true);
                i = c;
            } else {
                break;
            }
        }
    }
    for start in (0..n / 2).rev() {
        sift(start, n, op);
    }
    for end in (1..n).rev() {
        op(0, end, true);
        sift(0, end, op);
    }
}

#[inline]
pub fn sort_cold<T>(s: &mut [T], mut cmp: impl FnMut(&T, &T) -> std::cmp::Ordering) {
    compact_sort(s.len(), &mut |i, j, sw| {
        if sw {
            s.swap(i, j);
            false
        } else {
            cmp(&s[i], &s[j]) == std::cmp::Ordering::Less
        }
    });
}

pub fn sort_strs(s: &mut [String]) {
    sort_cold(s, String::cmp);
}

pub(crate) fn env_locale_cat(cat: &str) -> Option<String> {
    for k in ["LC_ALL", cat, "LANG"] {
        if let Ok(v) = std::env::var(k) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}

pub(crate) fn shell_locale_cat(
    sh: &Shell,
    cat: &str,
    temps: &[(String, String)],
) -> Option<String> {
    for k in ["LC_ALL", cat, "LANG"] {
        if let Some((_, v)) = temps.iter().rev().find(|(tk, _)| tk == k) {
            if !v.is_empty() {
                return Some(v.clone());
            }
        } else if let Some(v) = sh.get_str(k) {
            if !v.is_empty() {
                return Some(v);
            }
        }
    }
    None
}
