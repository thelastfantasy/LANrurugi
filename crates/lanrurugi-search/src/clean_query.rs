//! The frontend's `cleanSearchQuery` (`apps/frontend/src/lib/searchQuery.ts`), ported so the server
//! can send the Library's first search with the exact text the page itself would send. Both sides
//! are tested against `tests/fixtures/clean_query_cases.json`; a change to one goes to the other.

use std::collections::HashSet;

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

const EDGE_BRACKETS: &[char] = &[
    '[', ']', '<', '>', '【', '】', '（', '）', '「', '」', '『', '』', '〈', '〉', '《', '》',
];
const DOUBLE_QUOTES: &[char] = &['"', '“', '”', '„', '‟', '＂'];
const SINGLE_QUOTED_FIELDS: &[&str] = &["stamp", "bookmark", "title", "filename", "work"];

/// JavaScript's `\s`, which is not Rust's `char::is_whitespace` (U+FEFF in, U+0085 out).
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn is_separator(c: char) -> bool {
    c == ',' || is_js_space(c) || c.general_category() == GeneralCategory::OtherSymbol
}

fn is_open(c: char) -> bool {
    c == '(' || c == '{'
}

fn is_close(c: char) -> bool {
    c == ')' || c == '}'
}

fn single_quote_close(c: char) -> Option<&'static [char]> {
    match c {
        '\'' => Some(&['\'']),
        '‘' => Some(&['’', '\'']),
        '＇' => Some(&['＇']),
        _ => None,
    }
}

/// Which characters sit inside quotes (the quote characters themselves included).
fn quoted_mask(chars: &[char]) -> Vec<bool> {
    let mut mask = vec![false; chars.len()];
    let mut term = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let field = term.strip_prefix('-').unwrap_or(&term).to_lowercase();
        let close: Option<&[char]> = if DOUBLE_QUOTES.contains(&c) {
            Some(DOUBLE_QUOTES)
        } else {
            single_quote_close(c).filter(|_| {
                SINGLE_QUOTED_FIELDS
                    .iter()
                    .any(|f| field == format!("{f}:"))
            })
        };
        if let Some(close) = close {
            mask[i] = true;
            i += 1;
            while i < chars.len() {
                mask[i] = true;
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                    mask[i] = true;
                } else if close.contains(&chars[i]) {
                    break;
                }
                i += 1;
            }
            term.push('\0');
            i += 1;
            continue;
        }
        if is_separator(c) || c == '|' || is_open(c) || is_close(c) {
            term.clear();
        } else {
            term.push(c);
        }
        i += 1;
    }
    mask
}

/// Indexes of the `(`/`{`/`)`/`}` outside quotes that have no partner.
fn unmatched_group_chars(chars: &[char], quoted: &[bool]) -> HashSet<usize> {
    let mut unmatched = HashSet::new();
    let mut open = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        if quoted[i] {
            continue;
        }
        if is_open(c) {
            open.push(i);
        } else if is_close(c) && open.pop().is_none() {
            unmatched.insert(i);
        }
    }
    unmatched.extend(open);
    unmatched
}

/// Strips edge brackets from one term, leaving a leading `-` and every quoted character alone.
fn clean_term(chars: &[char], quoted: &[bool]) -> String {
    let negated = chars.first() == Some(&'-');
    let mut start = usize::from(negated);
    let mut end = chars.len();
    while start < end && !quoted[start] && EDGE_BRACKETS.contains(&chars[start]) {
        start += 1;
    }
    while end > start && !quoted[end - 1] && EDGE_BRACKETS.contains(&chars[end - 1]) {
        end -= 1;
    }
    let body: String = chars[start..end].iter().collect();
    match (body.is_empty(), negated) {
        (true, _) => String::new(),
        (false, true) => format!("-{body}"),
        (false, false) => body,
    }
}

/// What the search box keeps of a query; see `cleanSearchQuery`.
pub fn clean_query(query: &str) -> String {
    let trimmed = query.trim_end_matches(|c| is_js_space(c) || c == '\\');
    let chars: Vec<char> = trimmed.chars().collect();
    let quoted = quoted_mask(&chars);
    let unmatched = unmatched_group_chars(&chars, &quoted);
    let mut out = String::new();
    let mut term: Vec<char> = Vec::new();
    let mut term_quoted: Vec<bool> = Vec::new();
    let flush = |out: &mut String, term: &mut Vec<char>, term_quoted: &mut Vec<bool>| {
        out.push_str(&clean_term(term, term_quoted));
        term.clear();
        term_quoted.clear();
    };
    for (i, &c) in chars.iter().enumerate() {
        if quoted[i] {
            term.push(c);
            term_quoted.push(true);
            continue;
        }
        if unmatched.contains(&i) {
            continue;
        }
        if is_separator(c) {
            flush(&mut out, &mut term, &mut term_quoted);
            out.push(if c == ',' { ',' } else { ' ' });
        } else if c == '|' || is_open(c) || is_close(c) {
            flush(&mut out, &mut term, &mut term_quoted);
            out.push(c);
        } else {
            term.push(c);
            term_quoted.push(false);
        }
    }
    flush(&mut out, &mut term, &mut term_quoted);
    let mut collapsed = String::with_capacity(out.len());
    for c in out.chars() {
        if c == ' ' && collapsed.ends_with(' ') {
            continue;
        }
        collapsed.push(c);
    }
    collapsed.trim_matches(is_js_space).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_frontend_on_the_shared_cases() {
        let cases: Vec<(String, String)> =
            serde_json::from_str(include_str!("../tests/fixtures/clean_query_cases.json")).unwrap();
        for (input, expected) in cases {
            assert_eq!(clean_query(&input), expected, "input {input:?}");
        }
    }
}
