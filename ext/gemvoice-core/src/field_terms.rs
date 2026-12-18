//! Extracts bounded vocabulary hints locally from a vetted field prefix.
//! Only complete, recognizable terms leave this module, never a prose window.

use std::collections::HashSet;

use crate::gemini::redact_secrets;
use crate::vocab::{MAX_TERMS, term_key};

pub const MAX_FIELD_TERMS: usize = 32;
pub const MAX_FIELD_TERM_CHARS: usize = 48;

fn sensitive_part(part: &str) -> bool {
    let token = part.trim_start_matches(['@', '#']);
    let lower = token.to_ascii_lowercase();
    ["eyj", "sk-", "ghp_", "gho_", "github_pat_", "xoxb-", "xoxp-", "akia", "aiza"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || (token.len() >= 12 && token.bytes().all(|b| b.is_ascii_hexdigit()))
        || (token.len() >= 20
            && token.chars().all(char::is_alphanumeric)
            && token.chars().any(char::is_numeric)
            && token.chars().any(char::is_alphabetic))
        || is_uuid(token)
}

fn is_uuid(token: &str) -> bool {
    let mut parts = token.split('-');
    [8, 4, 4, 4, 12]
        .into_iter()
        .all(|len| parts.next().is_some_and(|part| part.len() == len && part.bytes().all(|b| b.is_ascii_hexdigit())))
        && parts.next().is_none()
}

fn allowed(term: &str) -> bool {
    (2..=MAX_FIELD_TERM_CHARS).contains(&term.chars().count())
        && !term.chars().any(|c| c.is_control() || "<>`?&=/\\".contains(c))
        && term.chars().any(char::is_alphabetic)
        && term.chars().filter(|c| c.is_numeric()).take(6).count() < 6
        && !term.split([' ', '.']).any(sensitive_part)
        && redact_secrets(term) == term
}

fn technical(token: &str) -> bool {
    // Retain sigils and internal separators, but never salvage pieces of a
    // rejected email, URL, secret or other opaque token.
    if let Some(mention) = token.strip_prefix(['@', '#']) {
        return !mention.is_empty() && mention.chars().all(|c| c.is_alphanumeric() || "_-".contains(c));
    }
    let body = token.strip_prefix("--").unwrap_or(token);
    if body.contains(['.', '-', '_']) || body != token {
        return body.split(['.', '-', '_']).all(|part| !part.is_empty() && part.chars().all(char::is_alphanumeric));
    }
    if !body.chars().all(char::is_alphanumeric) {
        return false;
    }
    if body.chars().all(char::is_uppercase) {
        return body.chars().count() <= 8;
    }
    body.chars().skip(1).any(char::is_uppercase) || body.chars().any(char::is_numeric)
}

fn title(token: &str) -> bool {
    let mut chars = token.chars();
    chars.next().is_some_and(char::is_uppercase) && chars.all(char::is_lowercase)
}

fn sentence_mark(c: char) -> bool {
    matches!(c, '.' | '?' | '!' | '\n' | '\r' | '。' | '！' | '？')
}

#[derive(Clone, Copy)]
struct Name {
    start: usize,
    end: usize,
    words: usize,
    initial: bool,
}

fn finish_name(field: &str, run: Option<Name>, candidates: &mut Vec<(usize, bool, String)>) {
    if let Some(name) = run
        && (name.words > 1 || !name.initial)
    {
        let phrase = field[name.start..name.end].split(' ').filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        if allowed(&phrase) {
            candidates.push((name.end, name.words > 1, phrase));
        }
    }
}

/// Returns distinct terms nearest the cursor. Within a proximity band,
/// prefer technical terms and phrases over single capitalized words.
pub fn extract(field: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut previous = 0;
    let mut initial = true;
    let mut name: Option<Name> = None;
    for raw in field.split_whitespace() {
        let gap = field[previous..].find(raw).expect("word from field");
        let start = previous + gap;
        let separator = &field[previous..start];
        initial |= separator.chars().any(sentence_mark);
        previous = start + raw.len();

        let without_open = raw.trim_start_matches(['(', '[', '{', '"', '“', '‘', '\'']);
        let token =
            without_open.trim_end_matches(['.', ',', ';', ':', '!', ')', ']', '}', '"', '”', '’', '\'', '。', '！']);
        let end = start + raw.len() - (without_open.len() - token.len());
        // The address-like and markup delimiters are deliberately not removed
        // when trimming. In particular, '?' is retained to reject URL queries.
        let clean = allowed(token);
        if !clean || !title(token) || initial || !separator.bytes().all(|b| b == b' ') || without_open != raw {
            finish_name(field, name.take(), &mut candidates);
        }
        if clean && technical(token) {
            candidates.push((end, true, token.to_owned()));
        } else if clean && title(token) {
            let token_start = start + raw.len() - without_open.len();
            if let Some(run) = name.as_mut().filter(|run| run.end == start - gap) {
                run.end = end;
                run.words += 1;
            } else {
                finish_name(field, name.take(), &mut candidates);
                name = Some(Name { start: token_start, end, words: 1, initial });
            }
        }
        if without_open.len() != token.len() {
            finish_name(field, name.take(), &mut candidates);
        }
        initial = raw.trim_end_matches([')', ']', '}', '"', '”', '’', '\'']).ends_with(sentence_mark);
    }
    finish_name(field, name, &mut candidates);
    const PROXIMITY_BYTES: usize = 128;
    candidates
        .sort_unstable_by_key(|(end, high, _)| ((field.len() - end) / PROXIMITY_BYTES, !high, std::cmp::Reverse(*end)));
    let mut seen = HashSet::new();
    candidates
        .into_iter()
        .map(|(_, _, term)| term)
        .filter(|term| seen.insert(term_key(term)))
        .take(MAX_FIELD_TERMS)
        .collect()
}

/// Keeps sanitized user vocabulary unchanged and appends unique field hints
/// only while capacity remains.
pub fn merge_vocabulary(mut user_terms: Vec<String>, field_terms: Vec<String>) -> (Vec<String>, usize) {
    let original_len = user_terms.len();
    let mut seen: HashSet<_> = user_terms.iter().map(|term| term_key(term)).collect();
    user_terms.extend(
        field_terms.into_iter().filter(|term| seen.insert(term_key(term))).take(MAX_TERMS.saturating_sub(original_len)),
    );
    let added = user_terms.len() - original_len;
    (user_terms, added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn technical_ids_and_unicode_names() {
        let input = "Hôm nay gặp Mạnh Hoàng, Thân Tâm Tuệ và Đà Nẵng. The fixtures are Thuong Tin, Mac Studio, Stream Deck Neo.";
        let terms = extract(input);
        for name in ["Mạnh Hoàng", "Thân Tâm Tuệ", "Đà Nẵng", "Thuong Tin", "Mac Studio", "Stream Deck Neo"]
        {
            assert!(terms.iter().any(|term| term == name), "{name}: {terms:?}");
        }
        let terms = extract(
            "This tests camelCase PascalCase snake_case SCREAMING_SNAKE kebab-case runner.rs nsh.json v0.3.6 --delete-branch @worker #general API UIA RDP PKCE HUD PCM WAV M5 XVF3800 980PRO iOS macOS",
        );
        assert_eq!(terms.len(), 23);
        assert_eq!(terms[0], "macOS");
        assert_eq!(terms.last().unwrap(), "camelCase");
        assert!(extract("The test. This works! Hôm nay. Nhưng không. Nếu vậy. Tôi đi.").is_empty());
        assert_eq!(extract("I met Alice."), ["Alice"]);
    }

    #[test]
    fn rejects_sensitive_tokens_whole() {
        let secrets = [
            "123456",
            "+84-912-345-678",
            "1111111111111111",
            "012345abcdef",
            "abcdeffedcba.rs",
            "deadbeef-cafe-babe-cafe-abcdefabcdef",
            "eyJHeader.Payload.Signature",
            "sk-FakeFixture",
            "ghp_FakeFixture",
            "gho_FakeFixture",
            "github_pat_FakeFixture",
            "xoxb-FakeFixture",
            "xoxp-FakeFixture",
            "AKIAFakeFixture",
            "LongFakeToken1234MoreLetters",
            "Alice@example.test",
            "https://example.test/GemVoice",
            "gemvoice.test?foo",
            "x=GemVoice",
            "x&GemVoice",
            "<GemVoice>",
            "`GemVoice`",
            "GemVoice\u{7f}",
            "AIzaXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX",
        ];
        assert_eq!(extract(&format!("{} keep_this", secrets.join(" "))), ["keep_this"]);
        // Pure-letter UUIDs still count as UUIDs, even without any digits.
        assert!(extract("deadbeef-cafe-babe-cafe-abcdefabcdef").is_empty());
    }

    #[test]
    fn favors_recency_and_keeps_latest_spelling() {
        let field = (0..40).map(|i| format!("term_{i}")).collect::<Vec<_>>().join(" ");
        let found = extract(&format!("{field} TERM_39"));
        assert_eq!(found.len(), MAX_FIELD_TERMS);
        assert_eq!(found.first().unwrap(), "TERM_39");
        assert_eq!(found.last().unwrap(), "term_8");
    }

    #[test]
    fn favors_structured_terms_and_phrases_over_nearby_single_names() {
        assert_eq!(extract("See runner.rs with Mac Studio and Alice."), ["Mac Studio", "runner.rs", "Alice"]);
    }

    proptest! {
        #![proptest_config(ProptestConfig { rng_seed: proptest::test_runner::RngSeed::Fixed(42), ..ProptestConfig::default() })]
        #[test]
        fn extraction_is_bounded_and_never_leaks_fixture_secrets(
            noise in proptest::collection::vec(".{0,60}", 0..70),
            key in "[A-Za-z0-9_-]{35}",
        ) {
            let found = extract(&format!("{} \"AIza{key}\" [ghp_FakeFixture] eyJHeader.Payload.Signature", noise.join(" ")));
            prop_assert!(found.len() <= MAX_FIELD_TERMS);
            let mut seen = HashSet::new();
            for term in found {
                prop_assert!(allowed(&term));
                prop_assert!(!term.contains("AIza"));
                prop_assert!(!term.contains("FakeFixture"));
                prop_assert!(!term.contains("eyJHeader"));
                prop_assert!(seen.insert(term_key(&term)));
            }
        }

        #[test]
        fn merge_preserves_every_user_term(n in 0..=MAX_TERMS, extra in 0..80usize, overlap in 0..MAX_TERMS) {
            let user: Vec<_> = (0..n).map(|i| format!("User_{i}")).collect();
            let new: Vec<_> = (0..extra).map(|i| format!("Field_{i}")).collect();
            let incoming = (overlap..n).map(|i| format!("USER_{i}")).chain(new.clone()).collect();
            let (merged, added) = merge_vocabulary(user.clone(), incoming);
            prop_assert_eq!(&merged[..n], user.as_slice());
            prop_assert!(merged.len() <= MAX_TERMS);
            prop_assert_eq!(added, extra.min(MAX_TERMS - n));
            prop_assert_eq!(&merged[n..], &new[..added]);
        }
    }
}
