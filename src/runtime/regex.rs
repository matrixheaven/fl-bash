/// Fast zero-compile matcher for ERE patterns containing no regex metacharacters
/// other than optional start (`^`) and/or end (`$`) anchors.
#[derive(Clone, Copy)]
pub enum SimpleRe<'a> {
    Exact(&'a str),
    Prefix(&'a str),
    Suffix(&'a str),
    Contains(&'a str),
}

#[inline]
pub fn parse_simple_re(pat: &str) -> Option<SimpleRe<'_>> {
    let b = pat.as_bytes();
    let anchored_start = b.first() == Some(&b'^');
    let start = usize::from(anchored_start);
    let anchored_end = b.len() > start && b.last() == Some(&b'$');
    let end = if anchored_end { b.len() - 1 } else { b.len() };
    let lit = &pat[start..end];
    if lit.bytes().any(|c| {
        matches!(
            c,
            b'.' | b'^'
                | b'$'
                | b'*'
                | b'+'
                | b'?'
                | b'('
                | b')'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'|'
                | b'\\'
        )
    }) {
        return None;
    }
    Some(match (anchored_start, anchored_end) {
        (true, true) => SimpleRe::Exact(lit),
        (true, false) => SimpleRe::Prefix(lit),
        (false, true) => SimpleRe::Suffix(lit),
        (false, false) => SimpleRe::Contains(lit),
    })
}

impl<'a> SimpleRe<'a> {
    /// Returns `Some(span)` when handled without compiling a full regex, or `None` when
    /// Unicode case-folding requires falling back to `regex::Regex`.
    #[inline]
    pub fn find(&self, hay: &str, icase: bool) -> Option<Option<(usize, usize)>> {
        let lit = match *self {
            SimpleRe::Exact(s)
            | SimpleRe::Prefix(s)
            | SimpleRe::Suffix(s)
            | SimpleRe::Contains(s) => s,
        };
        if icase && (!hay.is_ascii() || !lit.is_ascii()) {
            return None;
        }
        Some(match *self {
            SimpleRe::Exact(s) => {
                let ok = if icase {
                    hay.eq_ignore_ascii_case(s)
                } else {
                    hay == s
                };
                if ok {
                    Some((0, hay.len()))
                } else {
                    None
                }
            }
            SimpleRe::Prefix(s) => {
                let ok = if icase {
                    hay.len() >= s.len()
                        && hay.as_bytes()[..s.len()].eq_ignore_ascii_case(s.as_bytes())
                } else {
                    hay.starts_with(s)
                };
                if ok {
                    Some((0, s.len()))
                } else {
                    None
                }
            }
            SimpleRe::Suffix(s) => {
                let ok = if icase {
                    hay.len() >= s.len()
                        && hay.as_bytes()[hay.len() - s.len()..].eq_ignore_ascii_case(s.as_bytes())
                } else {
                    hay.ends_with(s)
                };
                if ok {
                    Some((hay.len() - s.len(), hay.len()))
                } else {
                    None
                }
            }
            SimpleRe::Contains(s) => {
                if s.is_empty() {
                    Some((0, 0))
                } else if icase {
                    hay.as_bytes()
                        .windows(s.len())
                        .position(|w| w.eq_ignore_ascii_case(s.as_bytes()))
                        .map(|i| (i, i + s.len()))
                } else {
                    memchr::memmem::find(hay.as_bytes(), s.as_bytes()).map(|i| (i, i + s.len()))
                }
            }
        })
    }
}

/// Bounded O(1) regex cache partitioned by case-sensitivity so cache hits never allocate.
pub struct BoundedReCache<V> {
    cs_map: rustc_hash::FxHashMap<std::rc::Rc<str>, V>,
    cs_ring: std::collections::VecDeque<std::rc::Rc<str>>,
    ci_map: rustc_hash::FxHashMap<std::rc::Rc<str>, V>,
    ci_ring: std::collections::VecDeque<std::rc::Rc<str>>,
    cap: usize,
}

impl<V: Clone> BoundedReCache<V> {
    pub fn new(cap: usize) -> Self {
        Self {
            cs_map: rustc_hash::FxHashMap::default(),
            cs_ring: std::collections::VecDeque::new(),
            ci_map: rustc_hash::FxHashMap::default(),
            ci_ring: std::collections::VecDeque::new(),
            cap: cap.max(1),
        }
    }

    #[inline]
    pub fn get(&self, src: &str, icase: bool) -> Option<V> {
        let map = if icase { &self.ci_map } else { &self.cs_map };
        map.get(src).cloned()
    }

    pub fn insert(&mut self, src: &str, icase: bool, val: V) {
        let (map, ring) = if icase {
            (&mut self.ci_map, &mut self.ci_ring)
        } else {
            (&mut self.cs_map, &mut self.cs_ring)
        };
        if map.contains_key(src) {
            return;
        }
        if map.len() >= self.cap {
            if let Some(old) = ring.pop_front() {
                map.remove(&old);
            }
        }
        let k: std::rc::Rc<str> = std::rc::Rc::from(src);
        ring.push_back(k.clone());
        map.insert(k, val);
    }
}
/// POSIX ERE -> Rust regex syntax (bracket expressions, `\<` `\>`, literal `{`).
pub fn ere_to_rust(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut o = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' if i + 1 < c.len() => {
                match c[i + 1] {
                    '<' | '>' => o.push_str("\\b"),
                    d if d.is_ascii_digit() && d != '0' => o.push_str(&format!("\\{}", d)), // backref: unsupported, regex will error
                    x => {
                        o.push('\\');
                        o.push(x);
                    }
                }
                i += 2;
            }
            '[' => {
                // bracket expression
                let mut j = i + 1;
                let mut cls = String::from("[");
                if j < c.len() && c[j] == '^' {
                    cls.push('^');
                    j += 1;
                }
                if j < c.len() && c[j] == ']' {
                    cls.push_str("\\]");
                    j += 1;
                }
                let mut closed = false;
                while j < c.len() {
                    if c[j] == ']' {
                        closed = true;
                        j += 1;
                        break;
                    }
                    if c[j] == '['
                        && j + 1 < c.len()
                        && (c[j + 1] == ':' || c[j + 1] == '.' || c[j + 1] == '=')
                    {
                        let kind = c[j + 1];
                        let mut k = j + 2;
                        while k + 1 < c.len() && !(c[k] == kind && c[k + 1] == ']') {
                            k += 1;
                        }
                        let inner: String = c[j + 2..k.min(c.len())].iter().collect();
                        if kind == ':' {
                            cls.push_str(&format!("[:{}:]", inner));
                        } else {
                            cls.push_str(&regex::escape(&inner));
                        }
                        j = k + 2;
                        continue;
                    }
                    match c[j] {
                        '\\' | '[' | '&' | '~' => {
                            cls.push('\\');
                            cls.push(c[j]);
                        }
                        x => cls.push(x),
                    }
                    j += 1;
                }
                if closed {
                    cls.push(']');
                    o.push_str(&cls);
                    i = j;
                } else {
                    o.push('[');
                    i += 1;
                }
            }
            '{' => {
                // valid interval? `{m}`, `{m,}`, `{m,n}`, or GNU `{,n}` (equivalent to `{0,n}`)
                let mut j = i + 1;
                while j < c.len() && (c[j].is_ascii_digit() || c[j] == ',') {
                    j += 1;
                }
                if j < c.len() && c[j] == '}' && j > i + 1 && !o.is_empty() {
                    let inner = &c[i + 1..j];
                    let comma_cnt = inner.iter().filter(|&&ch| ch == ',').count();
                    if comma_cnt <= 1 && inner[0].is_ascii_digit() {
                        o.extend(c[i..=j].iter());
                        i = j + 1;
                    } else if comma_cnt == 1
                        && inner[0] == ','
                        && inner.len() >= 2
                        && inner[1..].iter().all(|ch| ch.is_ascii_digit())
                    {
                        o.push('{');
                        o.push('0');
                        o.extend(inner.iter());
                        o.push('}');
                        i = j + 1;
                    } else {
                        o.push_str("\\{");
                        i += 1;
                    }
                } else {
                    o.push_str("\\{");
                    i += 1;
                }
            }
            '}' => {
                o.push_str("\\}");
                i += 1;
            }
            x => {
                o.push(x);
                i += 1;
            }
        }
    }
    o
}

/// Expand top-level and non-repeating grouped `|` alternations into individual branches,
/// preserving the original 1-based capture group numbers of the full ERE.
/// Returns `(total_caps, Vec<(branch_ere, cap_map)>)` where `total_caps = 1 + total_groups`
/// and `cap_map[local_idx]` is the original group index in `0..total_caps` (`cap_map[0] == 0`).
pub(crate) fn expand_posix_alts_caps(
    ere: &str,
    max: usize,
) -> Option<(usize, Vec<(String, Vec<usize>)>)> {
    if !ere.contains('|') {
        return None;
    }
    let mut next_g = 1usize;
    let expanded = expand_alts_caps_rec(ere, max, &mut next_g)?;
    if expanded.len() <= 1 {
        return None;
    }
    let total_caps = next_g;
    let mapped = expanded
        .into_iter()
        .map(|(p, mut m)| {
            m.insert(0, 0);
            (p, m)
        })
        .collect();
    Some((total_caps, mapped))
}

fn count_ere_groups(s: &str) -> usize {
    let bs = s.as_bytes();
    let mut n = 0usize;
    let mut in_class = false;
    let mut i = 0usize;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b'[' && bs.get(i + 1) == Some(&b':') {
                i += 2;
                while i + 1 < bs.len() && !(bs[i] == b':' && bs[i + 1] == b']') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            if b == b']' {
                in_class = false;
            }
        } else if b == b'[' {
            in_class = true;
            if bs.get(i + 1) == Some(&b'^') {
                i += 1;
            }
            if bs.get(i + 1) == Some(&b']') {
                i += 1;
            }
        } else if b == b'(' {
            n += 1;
        }
        i += 1;
    }
    n
}

fn split_top_alts(s: &str) -> Vec<&str> {
    let bs = s.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut in_class = false;
    let mut i = 0usize;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b'[' && bs.get(i + 1) == Some(&b':') {
                i += 2;
                while i + 1 < bs.len() && !(bs[i] == b':' && bs[i + 1] == b']') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            if b == b']' {
                in_class = false;
            }
        } else {
            match b {
                b'[' => {
                    in_class = true;
                    if bs.get(i + 1) == Some(&b'^') {
                        i += 1;
                    }
                    if bs.get(i + 1) == Some(&b']') {
                        i += 1;
                    }
                }
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b'|' if depth == 0 => {
                    parts.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(&s[start..]);
    parts
}

fn expand_alts_caps_rec(
    s: &str,
    max: usize,
    next_g: &mut usize,
) -> Option<Vec<(String, Vec<usize>)>> {
    let top = split_top_alts(s);
    if top.len() > 1 {
        let mut out = Vec::new();
        for branch in top {
            let sub = expand_alts_caps_rec(branch, max, next_g)?;
            if out.len() + sub.len() > max {
                return None;
            }
            out.extend(sub);
        }
        return Some(out);
    }
    if !s.contains('|') {
        let ng = count_ere_groups(s);
        let start = *next_g;
        *next_g += ng;
        return Some(vec![(s.to_string(), (start..start + ng).collect())]);
    }
    let bs = s.as_bytes();
    let mut acc: Vec<(String, Vec<usize>)> = vec![(String::new(), Vec::new())];
    let mut lit_start = 0usize;
    let mut in_class = false;
    let mut i = 0usize;
    while i < bs.len() {
        let b = bs[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b'[' && bs.get(i + 1) == Some(&b':') {
                i += 2;
                while i + 1 < bs.len() && !(bs[i] == b':' && bs[i + 1] == b']') {
                    i += 1;
                }
                i += 2;
                continue;
            }
            if b == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        if b == b'[' {
            in_class = true;
            if bs.get(i + 1) == Some(&b'^') {
                i += 1;
            }
            if bs.get(i + 1) == Some(&b']') {
                i += 1;
            }
            i += 1;
            continue;
        }
        if b == b'(' {
            // Find matching ')'
            let mut depth = 1usize;
            let mut j = i + 1;
            let mut ic = false;
            while j < bs.len() && depth > 0 {
                let c = bs[j];
                if c == b'\\' {
                    j += 2;
                    continue;
                }
                if ic {
                    if c == b'[' && bs.get(j + 1) == Some(&b':') {
                        j += 2;
                        while j + 1 < bs.len() && !(bs[j] == b':' && bs[j + 1] == b']') {
                            j += 1;
                        }
                        j += 2;
                        continue;
                    }
                    if c == b']' {
                        ic = false;
                    }
                } else {
                    match c {
                        b'[' => {
                            ic = true;
                            if bs.get(j + 1) == Some(&b'^') {
                                j += 1;
                            }
                            if bs.get(j + 1) == Some(&b']') {
                                j += 1;
                            }
                        }
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                }
                j += 1;
            }
            if depth != 0 {
                return None;
            }
            let close = j - 1;
            let inner = &s[i + 1..close];
            if inner.contains('|') {
                // Reject (?...) special groups; keep repeating alternating sub-groups intact
                // so outer alternations (e.g. gawk CSV FPAT `([^,]*)|("([^"]|"")+")`) still expand.
                if inner.starts_with('?') {
                    return None;
                }
                let q = bs.get(j).copied();
                if matches!(q, Some(b'*' | b'+' | b'{')) {
                    i = j;
                    continue;
                }
                let has_opt = q == Some(b'?');
                let suffix = if has_opt { ")?" } else { ")" };
                let end_pos = if has_opt { j + 1 } else { j };
                let prefix = &s[lit_start..i];
                let pn = count_ere_groups(prefix);
                let pstart = *next_g;
                *next_g += pn;
                let outer_g = *next_g;
                *next_g += 1;
                let inner_alts = expand_alts_caps_rec(inner, max, next_g)?;
                if acc.len().saturating_mul(inner_alts.len()) > max {
                    return None;
                }
                let mut next = Vec::with_capacity(acc.len() * inner_alts.len());
                for (base, bmap) in &acc {
                    for (ia, imap) in &inner_alts {
                        let mut item =
                            String::with_capacity(base.len() + prefix.len() + ia.len() + 3);
                        item.push_str(base);
                        item.push_str(prefix);
                        item.push('(');
                        item.push_str(ia);
                        item.push_str(suffix);
                        let mut nmap = Vec::with_capacity(bmap.len() + pn + 1 + imap.len());
                        nmap.extend_from_slice(bmap);
                        nmap.extend(pstart..pstart + pn);
                        nmap.push(outer_g);
                        nmap.extend_from_slice(imap);
                        next.push((item, nmap));
                    }
                }
                acc = next;
                lit_start = end_pos;
                i = end_pos;
                continue;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    if lit_start < s.len() {
        let tail = &s[lit_start..];
        let tn = count_ere_groups(tail);
        let tstart = *next_g;
        *next_g += tn;
        for (item, map) in &mut acc {
            item.push_str(tail);
            map.extend(tstart..tstart + tn);
        }
    }
    Some(acc)
}
