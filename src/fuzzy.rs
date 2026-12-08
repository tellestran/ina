//! Fuzzy matching for the palette.

/// How well `query` (lowercase, no spaces) matches `text` as a subsequence; None when it doesn't.
/// Higher is better. The second is where in `text` the better of the two ways begins.
fn score(query: &[char], text: &str) -> Option<(i32, usize)> {
    let base = text.rfind('/').map_or(0, |i| i + 1);
    let whole = walk(query, text, 0, |_| ())?;
    // A match in the file's own name beats one that begins in its folders.
    let own = if base > 0 { walk(query, text, base, |_| ()) } else { None };
    let (points, from) = match own {
        Some(o) if o + 40 >= whole => (o + 40, base),
        _ if base == 0 => (whole + 40, 0),
        _ => (whole, 0),
    };
    Some((points - text.len() as i32 / 8, from))
}

/// Points for matching from `from` on, telling `at` each place matched.
fn walk(query: &[char], text: &str, from: usize, mut at: impl FnMut(usize)) -> Option<i32> {
    let mut want = query.iter();
    let Some(mut next) = want.next().copied() else { return Some(0) };
    let (mut points, mut before, mut last) = (0, '/', usize::MAX);
    for (i, c) in text[from..].char_indices() {
        let low = if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) };
        if low == next {
            points += 4;
            if last != usize::MAX && last + before.len_utf8() == i {
                points += 16;
            }
            if matches!(before, '/' | '_' | '-' | '.' | ' ') || (before.is_lowercase() && c.is_uppercase()) {
                points += 12;
            }
            if last == usize::MAX {
                points -= (i as i32).min(12);
            }
            at(from + i);
            last = i;
            match want.next() {
                Some(n) => next = *n,
                None => return Some(points),
            }
        }
        before = c;
    }
    None
}

/// The best `limit` of `items` for `query`, best first: each one's place in `items`, and the places
/// in it that match.
pub fn best<'a>(query: &str, items: impl Iterator<Item = &'a str>, limit: usize) -> Vec<(usize, Vec<usize>)> {
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect();
    let mut found: Vec<(i32, usize, usize, &str)> = items.enumerate().filter_map(|(i, t)| score(&query, t).map(|(s, f)| (s, i, f, t))).collect();
    let order = |a: &(i32, usize, usize, &str), b: &(i32, usize, usize, &str)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
    if found.len() > limit {
        found.select_nth_unstable_by(limit, order);
        found.truncate(limit);
    }
    found.sort_by(order);
    found.into_iter().map(|(_, i, from, t)| {
        let mut places = Vec::new();
        walk(&query, t, from, |p| places.push(p));
        (i, places)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_likeliest_comes_first() {
        let files = ["src/app/views/panel.rs", "src/app.rs", "docs/a-p-p.md", "src/settings/keymap.rs", "src/é/Naïve.rs"];
        let top = |q: &str| best(q, files.iter().copied(), 9).first().map(|b| files[b.0]);
        assert_eq!(top("app"), Some("src/app.rs"));
        assert_eq!(top("panel"), Some("src/app/views/panel.rs"));
        assert_eq!(top("skey"), Some("src/settings/keymap.rs"));
        assert_eq!(top("set key"), Some("src/settings/keymap.rs"));
        assert_eq!(top("naïve"), Some("src/é/Naïve.rs"));
        assert_eq!(top("zzz"), None);
        for (i, places) in best("pa", files.iter().copied(), 9) {
            assert!(places.iter().all(|p| files[i].is_char_boundary(*p)));
        }
        assert_eq!(best("", files.iter().copied(), 2).len(), 2);
    }

    /// `cargo test --release large -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn large() {
        let files: Vec<String> = (0..200_000).map(|i| format!("packages/pkg-{}/src/components/group{}/Component{i}.test.tsx", i % 300, i % 70)).collect();
        for q in ["c", "comp", "pkgcomponent19", "zzz"] {
            let t = std::time::Instant::now();
            let n = best(q, files.iter().map(String::as_str), 60).len();
            println!("{q}: {n} in {:?}", t.elapsed());
        }
    }
}
