//! AX selection offsets count UTF-16 code units, not UTF-8 bytes or scalars.
pub(super) const BEFORE_CHARS: usize = 1000;
#[cfg(any(target_os = "macos", test))]
pub(super) const MAX_SOURCE_CHARS: usize = 200_000;

#[cfg(any(target_os = "macos", test))]
pub(super) fn before_caret(value: &str, offset: usize) -> Option<String> {
    if offset == 0 || value.chars().nth(MAX_SOURCE_CHARS).is_some() {
        return None;
    }
    let mut units = 0;
    for (i, c) in value.char_indices() {
        units += c.len_utf16();
        if units == offset {
            let cut = i + c.len_utf8();
            let (prefix, after) = value.split_at(cut);
            return tail(if continues_token(after) { strip_trailing_fragment(prefix) } else { prefix });
        }
        if units > offset {
            break;
        }
    }
    None
}

/// A dot followed by token characters belongs to a filename or identifier,
/// but a final period (or one followed by a separator) closes the token.
pub(super) fn continues_token(after: &str) -> bool {
    let mut chars = after.chars();
    let first = chars.next();
    let next = if first == Some('.') { chars.next() } else { first };
    next.is_some_and(|c| {
        !c.is_whitespace()
            && !matches!(c, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '"' | '\'' | '”' | '’' | '。' | '！' | '？')
    })
}

pub(super) fn strip_trailing_fragment(prefix: &str) -> &str {
    if prefix.ends_with(char::is_whitespace) {
        prefix.trim_end()
    } else {
        prefix.rfind(char::is_whitespace).map_or("", |i| prefix[..i].trim_end())
    }
}

pub(super) fn tail(value: &str) -> Option<String> {
    let slice = match value.char_indices().rev().nth(BEFORE_CHARS) {
        Some((i, c)) if c.is_whitespace() => &value[i + c.len_utf8()..],
        Some((i, c)) => after_first_token(&value[i + c.len_utf8()..])?,
        None => value,
    };
    (!slice.trim().is_empty()).then(|| slice.to_owned())
}

// A clipped token could be the tail of a credential, address or URL. Do
// not use punctuation inside it as a boundary for vocabulary extraction.
pub(super) fn after_first_token(value: &str) -> Option<&str> {
    let boundary = value.find(char::is_whitespace)?;
    Some(value[boundary..].trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    #[test]
    fn offsets_and_source_limit() {
        for offset in [0, 2, 5, usize::MAX] {
            assert_eq!(before_caret("a🦀b", offset), None);
        }
        assert_eq!(before_caret("a🦀b", 3), None);
        assert_eq!(before_caret("a🦀 b", 3).as_deref(), Some("a🦀"));
        assert_eq!(before_caret(&"x".repeat(MAX_SOURCE_CHARS + 1), 3), None);
    }
    #[test]
    fn align_only_a_clipped_prefix() {
        assert_eq!(tail("A. B").as_deref(), Some("A. B"));
        for mark in ["! ", "\n", "。 "] {
            assert_eq!(tail(&format!("{}{}Cà phê", "ế".repeat(1001), mark)).as_deref(), Some("Cà phê"));
        }
        assert_eq!(tail(&"🦀".repeat(1000)).unwrap().chars().count(), 1000);
        assert_eq!(tail(&"🦀".repeat(1001)), None);
    }
    #[test]
    fn clipping_does_not_salvage_url_suffix_or_partial_token() {
        let input = format!("https://fixture.test/{}.PascalCase runner.rs", "x".repeat(1000));
        assert_eq!(tail(&input).as_deref(), Some("runner.rs"));
        assert_eq!(tail(&"x".repeat(1001)), None);
    }
    fn hints_at_marker(marked: &str) -> Vec<String> {
        let (prefix, after) = marked.split_once('|').unwrap();
        let field = format!("{prefix}{after}");
        before_caret(&field, prefix.encode_utf16().count())
            .map(|prefix| crate::field_terms::extract(&prefix))
            .unwrap_or_default()
    }

    #[test]
    fn caret_drops_split_identifiers_and_keeps_earlier_hints() {
        for field in ["KeepTerm runner.rs|.bak", "KeepTerm foo_bar|_baz", "KeepTerm camel|Case"] {
            assert_eq!(hints_at_marker(field), ["KeepTerm"], "{field}");
        }
    }

    #[test]
    fn caret_keeps_complete_identifiers() {
        for field in ["runner.rs|", "runner.rs| next", "runner.rs |next", "(runner.rs|)", "runner.rs|. Next"] {
            assert_eq!(hints_at_marker(field), ["runner.rs"], "{field}");
        }
    }

    #[test]
    fn caret_distinguishes_token_characters_from_closing_marks() {
        for suffix in [".bak", "_more", "-more", "/path", "@host", "#suffix", "9", "Đ"] {
            assert!(continues_token(suffix), "{suffix}");
        }
        for suffix in ["", ".", ". ", ",", ";", ":", "!", "?", ")", "]", "}", "\"", "'", "”", "’", "。", "！", "？"]
        {
            assert!(!continues_token(suffix), "{suffix}");
        }
        assert_eq!(strip_trailing_fragment("KeepTerm  "), "KeepTerm");
    }

    proptest! {
        #![proptest_config(ProptestConfig { rng_seed: proptest::test_runner::RngSeed::Fixed(42), ..ProptestConfig::default() })]
        #[test]
        fn utf16_never_splits(s in ".{1,80}", offset in 0usize..160) {
            let units:Vec<_>=s.encode_utf16().collect();
            let expected = units.get(..offset).and_then(|head| {
                let prefix = String::from_utf16(head).ok()?;
                let suffix = String::from_utf16(&units[offset..]).ok()?;
                let mut complete = prefix.as_str();
                if continues_token(&suffix) && !prefix.ends_with(char::is_whitespace) {
                    complete = &prefix[..prefix.rfind(char::is_whitespace).unwrap_or(0)];
                }
                (!complete.trim().is_empty()).then(|| complete.trim_end().to_owned())
            });
            prop_assert_eq!(before_caret(&s, offset).map(|p| p.trim_end().to_owned()), expected);
        }
    }
}
