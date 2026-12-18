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
            return tail(&value[..i + c.len_utf8()]);
        }
        if units > offset {
            break;
        }
    }
    None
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
        assert_eq!(before_caret("a🦀b", 3).as_deref(), Some("a🦀"));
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
    proptest! {
        #![proptest_config(ProptestConfig { rng_seed: proptest::test_runner::RngSeed::Fixed(42), ..ProptestConfig::default() })]
        #[test]
        fn utf16_never_splits(s in ".{1,80}", offset in 0usize..160) {
            let units:Vec<_>=s.encode_utf16().collect();
            let expected=units.get(..offset).and_then(|u|String::from_utf16(u).ok()).filter(|s|!s.trim().is_empty());
            prop_assert_eq!(before_caret(&s,offset),expected);
        }
    }
}
