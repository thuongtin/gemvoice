//! "Sounds like" corrections: after a transcription, every listed misheard
//! spelling of a vocabulary term is replaced by the term itself, matching
//! case-insensitively on word boundaries (the semantics Hex uses).
//!
//! Every term is also a protection rule that writes back the text it matched,
//! so a spelling that occurs inside its own term ("next" in "Next.js") never
//! rewrites it. The longest match wins, and outputs are never matched again.

use std::collections::HashMap;

/// Shortest usable spelling, counting letters, digits and non-ASCII characters.
const MIN_SPELLING_CHARS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    /// The phrase, folded with [`fold`].
    pattern: Vec<char>,
    /// The replacement, or `None` to keep the matched text (protection).
    output: Option<String>,
}

/// A compiled set of corrections.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Corrections {
    rules: Vec<Rule>,
    /// Rule indexes by the pattern's first character, in rule order, so a
    /// character of the text is only compared with rules that can start there.
    by_first: HashMap<char, Vec<usize>>,
}

/// Result of [`Corrections::apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Corrected {
    pub text: String,
    /// How many spellings were replaced.
    pub replaced: usize,
}

/// Lowercases one character when that keeps it a single character.
fn fold(c: char) -> char {
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => c,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// Whether a spelling has enough substance to be matched safely.
pub fn spelling_is_usable(spelling: &str) -> bool {
    spelling.chars().filter(|c| !c.is_ascii() || c.is_ascii_alphanumeric()).count() >= MIN_SPELLING_CHARS
}

fn folded(text: &str) -> Vec<char> {
    text.chars().map(fold).collect()
}

/// Whether `output` so far ends where a sentence starts.
fn at_sentence_start(output: &str) -> bool {
    output.trim_end().chars().last().is_none_or(|c| matches!(c, '.' | '!' | '?'))
}

impl Corrections {
    /// Builds corrections from `(term, spellings)` pairs. Unusable spellings
    /// and spellings equal to their term are skipped.
    pub fn new<'a, I>(entries: I) -> Corrections
    where
        I: IntoIterator<Item = (&'a str, &'a [String])>,
    {
        let entries: Vec<_> = entries.into_iter().filter(|(term, _)| !term.trim().is_empty()).collect();
        let mut rules: Vec<Rule> =
            entries.iter().map(|(term, _)| Rule { pattern: folded(term.trim()), output: None }).collect();
        let mut any = false;
        for (term, spellings) in &entries {
            let term = term.trim();
            for spelling in spellings.iter().map(|s| s.trim()) {
                if !spelling_is_usable(spelling) || folded(spelling) == folded(term) {
                    continue;
                }
                any = true;
                rules.push(Rule { pattern: folded(spelling), output: Some(term.to_owned()) });
            }
        }
        if !any {
            return Corrections::default();
        }
        let mut by_first: HashMap<char, Vec<usize>> = HashMap::new();
        for (index, rule) in rules.iter().enumerate() {
            if let Some(first) = rule.pattern.first() {
                by_first.entry(*first).or_default().push(index);
            }
        }
        Corrections { rules, by_first }
    }

    /// Whether there is nothing to correct.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Length of the longest rule matching at `start`, with its index. Ties
    /// go to the earlier rule, so protection rules win them.
    fn longest_at(&self, chars: &[char], folded: &[char], start: usize) -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize)> = None;
        for &index in self.by_first.get(folded.get(start)?)? {
            let rule = &self.rules[index];
            let len = rule.pattern.len();
            let Some(window) = folded.get(start..start + len) else { continue };
            if window != rule.pattern.as_slice() || best.is_some_and(|(_, l)| l >= len) {
                continue;
            }
            let starts_word = rule.pattern.first().is_some_and(|c| is_word(*c));
            let ends_word = rule.pattern.last().is_some_and(|c| is_word(*c));
            let open = !starts_word || start == 0 || !is_word(chars[start - 1]);
            let close = !ends_word || chars.get(start + len).is_none_or(|c| !is_word(*c));
            if open && close {
                best = Some((index, len));
            }
        }
        best
    }

    /// Every replacement in `chars`: `(start, len, output)` in character
    /// offsets, in order and without overlaps.
    fn edits(&self, chars: &[char]) -> Vec<(usize, usize, String)> {
        let lowered: Vec<char> = chars.iter().copied().map(fold).collect();
        let mut edits = Vec::new();
        // Sentence starts are judged on the output so far, as `apply` writes it.
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            match self.longest_at(chars, &lowered, i) {
                Some((index, len)) => {
                    match &self.rules[index].output {
                        Some(term) => {
                            let capitalize = chars[i].is_uppercase() && at_sentence_start(&out);
                            let mut term_chars = term.chars();
                            let output: String = match term_chars.next() {
                                Some(first) if capitalize && first.is_lowercase() => {
                                    first.to_uppercase().chain(term_chars).collect()
                                }
                                _ => term.clone(),
                            };
                            out.push_str(&output);
                            edits.push((i, len, output));
                        }
                        None => out.extend(&chars[i..i + len]),
                    }
                    i += len;
                }
                None => {
                    out.push(chars[i]);
                    i += 1;
                }
            }
        }
        edits
    }

    /// Replaces every listed spelling in `text` with its term.
    pub fn apply(&self, text: &str) -> Corrected {
        if self.rules.is_empty() {
            return Corrected { text: text.to_owned(), replaced: 0 };
        }
        let chars: Vec<char> = text.chars().collect();
        let edits = self.edits(&chars);
        Corrected { text: splice(&chars, 0, chars.len(), &edits), replaced: edits.len() }
    }

    /// Corrects a run of tokens (timed words) as the text they spell joined
    /// by spaces. Returns the output tokens, each with the range of input
    /// tokens it covers: a correction spanning several tokens ("Cooper
    /// Netties" to "Kubernetes") merges them, so timings stay aligned.
    pub fn apply_tokens(&self, tokens: &[&str]) -> Vec<(std::ops::Range<usize>, String)> {
        let mut starts = Vec::with_capacity(tokens.len());
        let mut chars: Vec<char> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if index > 0 {
                chars.push(' ');
            }
            starts.push(chars.len());
            chars.extend(token.chars());
        }
        let end_of = |t: usize| starts[t] + tokens[t].chars().count();
        // The token holding character `c` (a separator belongs to the next).
        let token_at = |c: usize| starts.partition_point(|&s| s <= c).saturating_sub(1);
        let edits = if self.rules.is_empty() { Vec::new() } else { self.edits(&chars) };
        let mut out = Vec::with_capacity(tokens.len());
        let mut next_edit = 0;
        let mut t = 0;
        while t < tokens.len() {
            let mut last = t;
            let first_edit = next_edit;
            while let Some((start, len, _)) = edits.get(next_edit) {
                if token_at(*start) > last {
                    break;
                }
                last = last.max(token_at(start + len - 1));
                next_edit += 1;
            }
            let text = splice(&chars, starts[t], end_of(last), &edits[first_edit..next_edit]);
            out.push((t..last + 1, text));
            t = last + 1;
        }
        out
    }
}

/// `chars[from..to]` with `edits` (inside that range) applied.
fn splice(chars: &[char], from: usize, to: usize, edits: &[(usize, usize, String)]) -> String {
    let mut out = String::with_capacity(to - from);
    let mut at = from;
    for (start, len, output) in edits {
        out.extend(&chars[at..*start]);
        out.push_str(output);
        at = start + len;
    }
    out.extend(&chars[at..to]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn set(pairs: &[(&str, &[&str])]) -> Corrections {
        let owned: Vec<(String, Vec<String>)> =
            pairs.iter().map(|(t, s)| ((*t).to_owned(), s.iter().map(|x| (*x).to_owned()).collect())).collect();
        Corrections::new(owned.iter().map(|(t, s)| (t.as_str(), s.as_slice())))
    }

    #[test]
    fn tokens_merge_when_a_spelling_spans_them() {
        let c = set(&[("Kubernetes", &["Cooper Netties"]), ("Orca", &["Orka"])]);
        let out = c.apply_tokens(&["Deploy", "Cooper", "Netties", "with", "Orka,", "please"]);
        assert_eq!(
            out,
            vec![
                (0..1, "Deploy".to_owned()),
                (1..3, "Kubernetes".to_owned()),
                (3..4, "with".to_owned()),
                (4..5, "Orca,".to_owned()),
                (5..6, "please".to_owned()),
            ]
        );
        assert!(c.apply_tokens(&[]).is_empty());
        assert_eq!(
            Corrections::default().apply_tokens(&["a", "b"]),
            vec![(0..1, "a".to_owned()), (1..2, "b".to_owned())]
        );
    }

    #[test]
    fn replaces_vietnamese_spellings_on_word_boundaries() {
        let c = set(&[("Orca", &["ốc cà", "o ca"]), ("config", &["cần phích", "con phích"])]);
        let out = c.apply("Mở ốc cà rồi sửa con phích, đừng sửa toca hay ốc càng.");
        assert_eq!(out.text, "Mở Orca rồi sửa config, đừng sửa toca hay ốc càng.");
        assert_eq!(out.replaced, 2);
    }

    #[test]
    fn matches_case_insensitively_and_capitalizes_at_sentence_start() {
        let c = set(&[("config", &["con phích"]), ("deadline", &["dead line"])]);
        assert_eq!(c.apply("Con phích xong. Dead Line là mai").text, "Config xong. Deadline là mai");
        assert_eq!(c.apply("sửa Con Phích").text, "sửa config");
    }

    #[test]
    fn longest_match_wins_and_terms_are_protected() {
        let c = set(&[("Next.js", &[]), ("next", &["nếch"]), ("open code", &["open"])]);
        assert_eq!(c.apply("nếch và Next.js").text, "next và Next.js");
        assert_eq!(c.apply("Open Code Hub, open it").text, "Open Code Hub, open code it");
    }

    #[test]
    fn outputs_are_not_matched_again() {
        let c = set(&[("ab cd", &["xy"]), ("zz", &["ab"])]);
        assert_eq!(c.apply("xy ab").text, "ab cd zz");
    }

    #[test]
    fn unusable_spellings_are_ignored() {
        let c = set(&[("Go", &["g", "go", " "]), ("Rune", &[])]);
        assert!(c.is_empty());
        assert_eq!(c.apply("g go").replaced, 0);
        assert!(!spelling_is_usable("a."));
        assert!(spelling_is_usable("ồn"));
        assert!(!spelling_is_usable("ồ"));
    }

    proptest! {
        #[test]
        fn text_without_spellings_is_unchanged(text in ".{0,120}") {
            let c = set(&[("Orca", &["qqzzq"])]);
            prop_assume!(!text.to_lowercase().contains("qqzzq"));
            prop_assert_eq!(c.apply(&text).text, text);
        }

        #[test]
        fn tokens_cover_the_input_and_spell_the_corrected_text(tokens in proptest::collection::vec("[a-zA-Z.,]{1,6}", 0..12)) {
            let c = set(&[("Kubernetes", &["ab cd"]), ("Orca", &["or"]), ("x.y", &["xy"])]);
            let refs: Vec<&str> = tokens.iter().map(String::as_str).collect();
            let out = c.apply_tokens(&refs);
            let mut next = 0;
            for (range, _) in &out {
                prop_assert_eq!(range.start, next);
                prop_assert!(range.end > range.start);
                next = range.end;
            }
            prop_assert_eq!(next, tokens.len());
            let joined: Vec<&str> = out.iter().map(|(_, text)| text.as_str()).collect();
            prop_assert_eq!(joined.join(" "), c.apply(&tokens.join(" ")).text);
        }

        #[test]
        fn apply_never_panics(text in ".{0,120}", spelling in ".{0,8}") {
            let c = set(&[("T", &[spelling.as_str()])]);
            let _ = c.apply(&text);
        }
    }
}
