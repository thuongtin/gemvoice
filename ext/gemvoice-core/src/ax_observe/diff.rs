//! Find a single substitution inside the delivered text. Never widen into
//! neighbouring field contents or use their length to dilute the edit ratio.
use crate::vocab::term_key;

const TERM_LIMIT: usize = 24;

#[derive(Clone, PartialEq, Eq)]
pub struct Correction {
    pub from: String,
    pub to: String,
}

fn word(c: char) -> bool {
    c.is_alphanumeric()
        || c == '_'
        || matches!(c,'\u{0300}'..='\u{036f}'|'\u{1ab0}'..='\u{1aff}'|'\u{1dc0}'..='\u{1dff}')
}

fn anchor(old: &[char], start: usize, end: usize, terms: &[String]) -> Option<(usize, usize)> {
    let mut best = None;
    for term in terms {
        let len = term.chars().count();
        if len > TERM_LIMIT || len < end - start || len > old.len() {
            continue;
        }
        for lo in end.saturating_sub(len)..=start.min(old.len() - len) {
            let hi = lo + len;
            if (lo == 0 || !word(old[lo - 1]))
                && (hi == old.len() || !word(old[hi]))
                && old[lo..hi].iter().copied().eq(term.chars())
                && best.is_none_or(|(l, h)| h - l < len)
            {
                best = Some((lo, hi));
            }
        }
    }
    best
}

pub(super) fn detect_correction(before: &str, after: &str, inserted: &str, terms: &[String]) -> Option<Correction> {
    if inserted.trim().is_empty() || before == after {
        return None;
    }
    let (prefix, suffix) = before.split_once(inserted)?;
    if before.rfind(inserted)? != prefix.len() {
        return None;
    }
    let edited = after.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let old: Vec<_> = inserted.chars().collect();
    let new: Vec<_> = edited.chars().collect();
    let start = old.iter().zip(&new).take_while(|(x, y)| x == y).count();
    let tail = old[start..].iter().rev().zip(new[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    let end = old.len() - tail;
    let next = new.len() - tail;
    if start == end || start == next {
        return None;
    }
    let size = (end - start).max(next - start);
    if size > TERM_LIMIT || (size == 1 && (!old[start].is_ascii() || !new[start].is_ascii())) {
        return None;
    }
    let (lo, hi) = if let Some(range) = anchor(&old, start, end, terms) {
        range
    } else {
        if size * 5 > old.len() * 2 {
            return None;
        }
        let mut lo = start;
        let mut hi = end;
        while lo > 0 && word(old[lo - 1]) {
            lo -= 1;
        }
        while hi < old.len() && word(old[hi]) {
            hi += 1;
        }
        (lo, hi)
    };
    let to_end = next + (hi - end);
    if hi - lo > TERM_LIMIT || to_end - lo > TERM_LIMIT {
        return None;
    }
    let term = |slice: &[char]| {
        let s = slice.iter().collect::<String>();
        (s.trim() == s
            && s.chars().any(char::is_alphabetic)
            && s.chars().all(|c| word(c) || matches!(c, ' ' | '-' | '.' | '\'' | '+' | '#')))
        .then_some(s)
    };
    let from = term(&old[lo..hi])?;
    let to = term(&new[lo..to_end])?;
    if from == to || terms.iter().any(|t| term_key(t) == term_key(&to)) {
        return None;
    }
    Some(Correction { from, to })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_and_combining_marks_stay_inside_paste() {
        for (old, new, from, to) in [
            ("🦀 gửi Càphoo nhé", "🦀 gửi Càphê nhé", "Càphoo", "Càphê"),
            ("Thử Ca\u{300}fxx hôm nay", "Thử Ca\u{300}phê hôm nay", "Ca\u{300}fxx", "Ca\u{300}phê"),
        ] {
            let c = detect_correction(&format!("pre{old}!"), &format!("pre{new}!"), old, &[]).unwrap();
            assert_eq!((c.from.as_str(), c.to.as_str()), (from, to));
        }
    }
    #[test]
    fn reject_ambiguous_outside_insert_delete_and_accent_noise() {
        for (a, b, text) in [
            ("one", "one", "one"),
            ("one", "once", "one"),
            ("once", "one", "once"),
            ("ábcde", "àbcde", "ábcde"),
            ("hi abc", "no abc", "abc"),
            ("hi hi", "hi ha", "hi"),
            ("ab cd", "ax cd", "cd"),
            ("hello", "abcde", "hello"),
        ] {
            assert!(detect_correction(a, b, text, &[]).is_none());
        }
        let long = "a".repeat(25);
        assert!(detect_correction(&long, &long.replacen('a', "b", 1), &long, &[]).is_none());
    }
    #[test]
    fn forty_percent_and_vocabulary_anchor() {
        assert!(detect_correction("abcde", "abXYe", "abcde", &[]).is_some());
        assert!(detect_correction("abcde", "abXYZ", "abcde", &[]).is_none());
        let c = detect_correction("Gem Voice", "Gem Sound", "Gem Voice", &["Gem Voice".into()]).unwrap();
        assert_eq!(c.to, "Gem Sound");
        assert_eq!(c.from, "Gem Voice");
        assert!(detect_correction("abcde", "abXYe", "abcde", &["abxye".into()]).is_none());
    }
}
