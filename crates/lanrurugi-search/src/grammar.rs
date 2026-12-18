//! Search query grammar: parses a filter string into an [`Expr`] tree, originally verified against
//! `~/LANraragi/lib/LANraragi/Model/Search.pm::compute_search_filter` for the flat subset it shares
//! with legacy.
//!
//! Legacy syntax (preserved here — see the one deliberate deviation below):
//! - Comma- **or space**-separated tags, each an independent token, ANDed together. Legacy only
//!   treats comma as a real delimiter (a bare space inside an unquoted token is preserved as part
//!   of that token's own text, matching how most tag values here are naturally multi-word, e.g.
//!   `female:huge breasts`) — but that also means legacy has no way to AND together two *separate*
//!   `namespace:value` terms without a comma, which real users don't reach for (issue #59: `female:
//!   huge breasts female:milf` typed with a plain space, the natural way, silently became one
//!   single nonsense token instead of two ANDed ones). Adopts e-hentai's own real search-box
//!   convention instead (`f_search=female:"double+penetration$"+female:"ryona"` — verified against
//!   a real e-hentai search): space is a real delimiter just like comma, and a multi-word tag
//!   *value* must be quoted to protect its internal spaces from being split. Every call site that
//!   *generates* a `namespace:value` search string (tag-click links, autocomplete insertion) quotes
//!   a multi-word value automatically, so this only becomes the user's own problem for a raw,
//!   hand-typed, unquoted multi-word query — which used to work and now doesn't; a real, deliberate
//!   parity break, not a silent one, and called out in-product wherever a predicate/search field's
//!   own help text explains the syntax.
//! - `-` prefix on a tag negates it (must be absent).
//! - `"..."` (or a trailing `$`) marks an exact-tag match instead of a fuzzy substring match — the
//!   quotes can wrap either the *whole* token (`"female:anal intercourse"`) or, matching
//!   e-hentai's own literal syntax, just the value half of a namespaced tag
//!   (`female:"anal intercourse"`, colon outside the quotes) — both spellings produce the exact
//!   same token. On the *title* side the same token means "this phrase appears anywhere in the
//!   title" (see `engine.rs::token_matches` — deliberately looser than legacy's whole-title
//!   equality, which made quoting useless for the title-phrase lookup it looks like it serves).
//! - `?`/`_` become single-character glob wildcards; `*`/`%` become multi-character wildcards.
//! - Tags are lowercased and trimmed.
//! - Inside a quoted value, `\"` is a literal quote and `\\` a literal backslash — a tag value
//!   that itself contains a `"` (a real, if rare, possibility in a scraped artist/circle name) has
//!   no other way to be searched at all otherwise: unescaped, the first `"` inside the value would
//!   be read as the *closing* quote, silently truncating the value and leaving the remainder to be
//!   parsed as an unrelated bare token.
//!
//! Beyond legacy, this module also parses a real boolean structure — `|` for OR, `(`/`)` and
//! `{`/`}` for grouping, with `-` negating whatever atom (term or group) follows it, and implicit
//! AND binding tighter than `|`. Two consequences worth stating plainly, both deliberate and
//! recorded in `specs/001-lanrurugi-full-rewrite/spec.md`'s Assumptions:
//!
//! 1. `|`, `(`, `)`, `{`, `}` are **structural outside quotes**, so a tag value containing one of
//!    those characters must now be quoted (`group:"serious graphics (ice)"`). Legacy treated them
//!    as ordinary text.
//! 2. `OR`/`AND` are deliberately **not** keywords: `or` is a perfectly plausible thing to search
//!    for (it is a two-letter substring of a great many tags), and silently turning it into an
//!    operator would change results for a query that means something today.

/// Which half of an archive's searchable text a token is allowed to match. Defaults to both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// Tags and title — legacy's own behavior for a bare token.
    Any,
    /// Title only (`title:` prefix) — the one thing legacy's syntax had no way to
    /// express at all, since a bare token always searched both.
    Title,
    /// Summary only (`summary:` prefix) — the archive's or Tankoubon's own description text. A
    /// bare token searches it too (see `Field::Any`), because a phrase a reader remembers is as
    /// likely to be from the summary as from the title.
    Summary,
    /// The archive as a *work*: its title plus the namespaces that say who made it
    /// (`artist`/`circle`/`group`/`cosplayer`). `work:` exists because "this artist's stuff" and
    /// "this title" are the same lookup to a reader, while `parody:`/`series:`/`language:` are the
    /// classification noise it deliberately skips.
    Work,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub tag: String,
    pub isexact: bool,
    pub field: Field,
}

/// A parsed query: a boolean combination of token leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expr {
    /// Every child must match. An empty `And` matches everything (the empty query).
    And(Vec<Expr>),
    /// At least one child must match.
    Or(Vec<Expr>),
    /// The child must *not* match.
    Not(Box<Expr>),
    Term(Token),
}

/// One lexed piece of the input. Kept separate from [`Expr`] so grouping/precedence live in one
/// place ([`parse_query`]) and the (fiddly, quote-aware) character scanning lives in another.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Term(Token),
    /// A leading `-`: negates the atom that follows.
    Minus,
    Pipe,
    Open,
    Close,
}

/// The single entry point: parses a filter string into an expression tree.
pub fn parse_query(filter: &str) -> Expr {
    let pieces = lex(filter);
    let mut parser = Parser { pieces, pos: 0 };
    // A `)` with no `(` before it ends `parse_or` early. It is what a pasted slice of a title
    // brings along (`フエタキシ)] ハイエルフ` from `[サークル (フエタキシ)] ハイエルフ`), so it is
    // skipped and the rest still counts: stopping there dropped every later term and the query
    // quietly widened.
    let mut parts = Vec::new();
    loop {
        if let Some(expr) = parser.parse_or() {
            parts.push(expr);
        }
        if parser.next().is_none() {
            break;
        }
    }
    match parts.len() {
        // Nothing parseable (`""`, `"  "`, `","`, a lone `-`) — a query with no conditions, which
        // matches everything, exactly as the empty filter did before.
        0 => Expr::And(Vec::new()),
        1 => parts.pop().expect("checked len above"),
        _ => Expr::And(
            parts
                .into_iter()
                .flat_map(|part| match part {
                    Expr::And(children) => children,
                    other => vec![other],
                })
                .collect(),
        ),
    }
}

/// Parses an *ordered* filter string into its terms, ignoring — and rejecting — the boolean syntax.
/// Only used by callers that must build a single ANDed predicate from a legacy-shaped string; see
/// its own engine call sites. Returns `None` when the input uses boolean structure, so a caller can
/// never silently drop an `|`/group and search for something narrower than what was asked.
pub fn parse_flat_terms(filter: &str) -> Option<Vec<Token>> {
    fn flatten(expr: Expr, out: &mut Vec<Token>) -> bool {
        match expr {
            Expr::Term(token) => {
                out.push(token);
                true
            }
            Expr::And(children) => children.into_iter().all(|child| flatten(child, out)),
            Expr::Or(_) | Expr::Not(_) => false,
        }
    }
    let mut out = Vec::new();
    flatten(parse_query(filter), &mut out).then_some(out)
}

struct Parser {
    pieces: Vec<Piece>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Piece> {
        self.pieces.get(self.pos)
    }

    fn next(&mut self) -> Option<Piece> {
        let piece = self.pieces.get(self.pos).cloned();
        if piece.is_some() {
            self.pos += 1;
        }
        piece
    }

    /// `a | b | c` — lowest precedence.
    fn parse_or(&mut self) -> Option<Expr> {
        let first = self.parse_and()?;
        let mut branches = vec![first];
        while matches!(self.peek(), Some(Piece::Pipe)) {
            self.next();
            // A dangling `|` (e.g. `a |`) just ends the chain rather than erroring — this parser
            // degrades gracefully on malformed input everywhere else, and a half-typed query is the
            // normal case while someone is still typing into the search box.
            match self.parse_and() {
                Some(branch) => branches.push(branch),
                None => break,
            }
        }
        if branches.len() == 1 {
            Some(branches.pop().expect("checked len above"))
        } else {
            Some(Expr::Or(branches))
        }
    }

    /// Juxtaposition: `a b c` is `And[a, b, c]`.
    fn parse_and(&mut self) -> Option<Expr> {
        let mut children = Vec::new();
        while let Some(child) = self.parse_unary() {
            children.push(child);
        }
        match children.len() {
            0 => None,
            1 => Some(children.pop().expect("checked len above")),
            _ => Some(Expr::And(children)),
        }
    }

    /// A leading `-`, then an atom.
    fn parse_unary(&mut self) -> Option<Expr> {
        let negated = matches!(self.peek(), Some(Piece::Minus));
        if negated {
            self.next();
        }
        let atom = self.parse_atom()?;
        Some(if negated {
            Expr::Not(Box::new(atom))
        } else {
            atom
        })
    }

    fn parse_atom(&mut self) -> Option<Expr> {
        // `peek` before consuming: a piece this arm doesn't own (`|` ends the AND chain, a `Close`
        // belongs to the enclosing group, a dangling `Minus` has nothing after it) must be left for
        // its own caller to see. Consuming it here silently ate the `|` between two branches, which
        // collapsed every `a | b` into just `a`.
        match self.peek()? {
            Piece::Term(_) => match self.next() {
                Some(Piece::Term(token)) => Some(Expr::Term(token)),
                _ => unreachable!("peeked a Term above"),
            },
            Piece::Open => {
                self.next();
                let inner = self.parse_or();
                // Consume the matching `Close` if the input actually had one; a missing one (an
                // unterminated group) still yields whatever was parsed, same graceful degradation
                // as an unterminated quote.
                if matches!(self.peek(), Some(Piece::Close)) {
                    self.next();
                }
                inner
            }
            Piece::Close | Piece::Pipe | Piece::Minus => None,
        }
    }
}

/// A CN/JA IME produces typographic quotes; map them onto the ASCII quote the grammar understands
/// *before* lexing, since `read_term` decides "this is quoted" from the character it sees.
fn ascii_quotes(filter: &str) -> String {
    filter
        .chars()
        .map(|c| match c {
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' | '\u{ff02}' => '"',
            other => other,
        })
        .collect()
}

/// A filter written when a comma still separated terms, rewritten for the grammar now: every comma
/// outside quotes becomes a space (it meant exactly that), runs of spaces it leaves collapse to one,
/// and the ends are trimmed. Quoted text, escapes included, stays as written, and so does an
/// `origin:` list, the one place a comma already meant a list. For converting stored searches once;
/// the live grammar never calls it.
pub fn without_comma_separators(filter: &str) -> String {
    let mut out = String::with_capacity(filter.len());
    let mut quoted = false;
    // Where the current unquoted term began in `out`.
    let mut term_start = 0;
    let mut chars = filter.chars();
    while let Some(c) = chars.next() {
        if quoted {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if ascii_quotes(&c.to_string()) == "\"" {
                quoted = false;
            }
            continue;
        }
        let in_origin_list = {
            let term = out[term_start..].to_ascii_lowercase();
            term.strip_prefix('-')
                .unwrap_or(&term)
                .starts_with("origin:")
        };
        if ascii_quotes(&c.to_string()) == "\"" {
            quoted = true;
            out.push(c);
        } else if c == ',' && in_origin_list {
            out.push(c);
        } else if c == ',' || c == ' ' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            term_start = out.len();
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// Whitespace (ASCII or not) separates terms, and a *run* of it counts once: `a   b` and `a b` are
/// the same query — what every search box does. A comma is ordinary text; only an operator that
/// takes a list (`origin:download,upload`) gives it a meaning, inside its own value. A full-width
/// space is included because a Japanese IME inserts one after a conversion, so it is a separator,
/// never term text.
///
/// A decorative symbol (`★`, `♡`, `♪`, emoji — Unicode's "other symbol" class) separates terms too:
/// it searches for nothing, and `恋★愛` as the two terms `恋` and `愛` still finds the title that
/// spells it with the star. Inside quotes it stays text, so a tag that carries one is reachable.
fn is_separator(c: char) -> bool {
    use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};
    c.is_whitespace() || c.general_category() == GeneralCategory::OtherSymbol
}

/// Splits the input into [`Piece`]s, mirroring the character scanning legacy's
/// `compute_search_filter` used (quotes, `\"`/`\\` escapes, `_`/`%` glob rewriting, lowercasing)
/// while additionally recognizing the boolean structure.
fn lex(filter: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    // A backslash ending the query is a slip of the key beside Enter, not something to search for
    // (it would otherwise become a literal `\` in the last term, which matches nothing).
    let filter = filter.trim_end().trim_end_matches('\\');
    let quoted = ascii_quotes(filter);
    let mut chars = quoted.chars().peekable();
    loop {
        // Delimiters are separators, not pieces: juxtaposition is the AND.
        while chars.peek().is_some_and(|c| is_separator(*c)) {
            chars.next();
        }
        let Some(&first) = chars.peek() else { break };

        match first {
            '|' => {
                chars.next();
                pieces.push(Piece::Pipe);
                continue;
            }
            '(' | '{' => {
                chars.next();
                pieces.push(Piece::Open);
                continue;
            }
            ')' | '}' => {
                chars.next();
                pieces.push(Piece::Close);
                continue;
            }
            _ => {}
        }

        // Negation is consumed here and the atom is read *immediately* after, in this same pass —
        // that is what keeps `--a` meaning "not the tag `-a`" rather than "not not a". Once the
        // dash is consumed this code is already "inside" the atom, so a following `-` is ordinary
        // text; legacy's single-pass scanner behaved identically. A dash with nothing searchable
        // after it (end of input, a delimiter, or another operator) is dropped to nothing, matching
        // legacy's "empty token is skipped" outcome.
        let mut negated = false;
        if chars.peek() == Some(&'-') {
            chars.next();
            negated = true;
            if chars.peek().is_none()
                || chars.peek().is_some_and(|c| is_separator(*c))
                || matches!(chars.peek(), Some('|') | Some(')') | Some('}'))
            {
                continue;
            }
        }

        if matches!(chars.peek(), Some('(') | Some('{')) {
            chars.next();
            if negated {
                pieces.push(Piece::Minus);
            }
            pieces.push(Piece::Open);
            continue;
        }

        let (raw, isexact) = read_term(&mut chars);
        let raw = expand_namespace_alias(&raw);
        let (field, raw) = split_field_prefix(&raw);
        // `title:`/`work:` values end where the value does: at the closing quote, or at the first
        // space when unquoted (`title:fate zero` is title `fate` plus an ordinary `zero`). Inside the
        // quotes the search box's own syntax applies to that field — spaces AND, `|` ORs, `-`
        // negates, parentheses group — so the quoted text is lexed again and every term in it takes
        // the field. The quotes are a boundary, not a phrase: a real title rarely spells the words
        // with the same spacing. One plain word keeps the exact-tag reading (`work:"zeta"`), so a
        // single creator name still goes through the literal key lookup.
        if matches!(field, Field::Work | Field::Title | Field::Summary) && isexact {
            let mut inner = lex(raw);
            let single_word = inner.len() == 1 && matches!(inner[0], Piece::Term(_));
            for piece in &mut inner {
                if let Piece::Term(token) = piece {
                    token.field = field;
                    if single_word {
                        token.isexact = true;
                    }
                }
            }
            if inner.is_empty() {
                continue;
            }
            if negated {
                pieces.push(Piece::Minus);
            }
            pieces.push(Piece::Open);
            pieces.extend(inner);
            pieces.push(Piece::Close);
            continue;
        }
        let tag = normalize(raw);
        if !tag.is_empty() && is_searchable(&tag) {
            if negated {
                pieces.push(Piece::Minus);
            }
            pieces.push(Piece::Term(Token {
                tag,
                isexact,
                field,
            }));
        }
    }

    pieces
}

/// Reads one term's raw text (no field-prefix stripping, no normalization), mirroring legacy's
/// quoting rules. Stops at a delimiter or at a structural character — both only at the top level,
/// never inside a quoted segment.
fn read_term(chars: &mut std::iter::Peekable<std::str::Chars>) -> (String, bool) {
    if chars.peek() == Some(&'"') {
        chars.next();
        let body = read_quoted_body(chars);
        // Optional trailing `$` after the closing quote is accepted but redundant.
        if chars.peek() == Some(&'$') {
            chars.next();
        }
        return (body, true);
    }

    let mut s = String::new();
    let mut isexact = false;
    loop {
        match chars.peek() {
            None => break,
            Some(c) if is_separator(*c) => break,
            Some('|') | Some('(') | Some(')') | Some('{') | Some('}') => break,
            // `namespace:"value with spaces"` — matches e-hentai's own real search-box syntax
            // (`female:"double+penetration$"`), where only the *value* half is quoted, not the whole
            // `namespace:value` pair. The colon itself stays outside the quotes in the raw input but
            // ends up as a normal character in `s` either way, so the resulting token is identical
            // either way (`female:anal intercourse` whether written as `female:"anal intercourse"`
            // or the whole-token `"female:anal intercourse"` form the branch above already handles)
            // — this is purely an *additional accepted spelling*, not a new distinct semantic.
            Some(':') => {
                let namespace = s.to_ascii_lowercase();
                s.push(':');
                chars.next();
                // `stamp:` / `bookmark:` / `mark:` / `title:` / `filename:` / `work:`: single quotes (straight,
                // curly or full-width) also delimit these values, whose text is typed by hand.
                // Nowhere else — an apostrophe in a tag (`girl's`) must stay text.
                let single_quote = chars
                    .peek()
                    .copied()
                    .filter(|c| matches!(c, '\'' | '\u{2018}' | '\u{ff07}'));
                if let (Some(open), true) = (
                    single_quote,
                    matches!(
                        namespace.as_str(),
                        "stamp" | "bookmark" | "mark" | "title" | "filename" | "work"
                    ),
                ) {
                    chars.next();
                    let close: &[char] = match open {
                        '\u{2018}' => &['\u{2019}', '\''],
                        '\u{ff07}' => &['\u{ff07}'],
                        _ => &['\''],
                    };
                    s.push_str(&read_delimited(chars, close));
                    isexact = true;
                    break;
                }
                if chars.peek() == Some(&'"') {
                    chars.next();
                    s.push_str(&read_quoted_body(chars));
                    isexact = true;
                    // Optional trailing `$` after the closing quote is accepted but redundant, same
                    // as the whole-token quote branch above.
                    if chars.peek() == Some(&'$') {
                        chars.next();
                    }
                    break;
                }
            }
            Some(&c) => {
                s.push(c);
                chars.next();
            }
        }
    }

    if isexact {
        (s, true)
    } else if let Some(stripped) = s.strip_suffix('$') {
        (stripped.to_string(), true)
    } else {
        (s, false)
    }
}

/// E-Hentai's own namespace shorthands, plus `s:` for `source:`. Fixed: the search help lists them,
/// and the frontend expands the same table when a tag is typed (`lib/namespaceAliases.ts`).
pub const NAMESPACE_ALIASES: &[(&str, &str)] = &[
    ("f", "female"),
    ("m", "male"),
    ("x", "mixed"),
    ("o", "other"),
    ("a", "artist"),
    ("g", "group"),
    ("c", "character"),
    ("p", "parody"),
    ("l", "language"),
    ("cos", "cosplayer"),
    ("s", "source"),
];

/// `f:big breasts` → `female:big breasts`. Anything else, including a term with no namespace, is
/// returned unchanged.
pub fn expand_namespace_alias(term: &str) -> std::borrow::Cow<'_, str> {
    if let Some((namespace, value)) = term.split_once(':') {
        let lower = namespace.to_ascii_lowercase();
        if let Some((_, full)) = NAMESPACE_ALIASES.iter().find(|(alias, _)| *alias == lower) {
            return std::borrow::Cow::Owned(format!("{full}:{value}"));
        }
    }
    std::borrow::Cow::Borrowed(term)
}

/// Recognizes the `title:`, `summary:` and `work:` field prefixes, returning the remaining text.
/// Any other namespace is left alone, so a real tagged namespace can't be shadowed by accident.
/// (`filename:` is not one of them: it is the archive's actual file name, an engine operator like
/// `stamp:`.)
fn split_field_prefix(raw: &str) -> (Field, &str) {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("title:") {
        return (Field::Title, &raw["title:".len()..]);
    }
    if lower.starts_with("summary:") {
        return (Field::Summary, &raw["summary:".len()..]);
    }
    if lower.starts_with("work:") {
        return (Field::Work, &raw["work:".len()..]);
    }
    (Field::Any, raw)
}

/// Reads a quoted value's body from just after the opening `"` up to (and consuming) the closing
/// `"`, honoring `\"` and `\\` as escapes — see this module's own docs for why. An unterminated
/// quote (input ends before a closing `"` is found) yields whatever was read so far rather than
/// erroring, matching every other malformed-input case in this parser (e.g. a trailing bare `-`),
/// which all degrade gracefully instead of rejecting the whole query.
fn read_quoted_body(chars: &mut std::iter::Peekable<std::str::Chars>) -> String {
    read_delimited(chars, &['"'])
}

/// [`read_quoted_body`] for any closing character set; a backslash escapes a closing character or
/// itself.
fn read_delimited(chars: &mut std::iter::Peekable<std::str::Chars>, close: &[char]) -> String {
    let mut s = String::new();
    while let Some(c) = chars.next() {
        if close.contains(&c) {
            break;
        }
        match c {
            '\\' => match chars.peek() {
                Some(&next) if next == '\\' || close.contains(&next) => {
                    s.push(chars.next().expect("peeked Some above"))
                }
                _ => s.push('\\'),
            },
            // A quoted phrase is matched against a title indexed with single spaces, so a run
            // typed (or pasted) as several spaces must collapse or the phrase never matches.
            other if other.is_whitespace() => {
                if !s.ends_with(' ') {
                    s.push(' ');
                }
            }
            other => s.push(other),
        }
    }
    s
}

/// Brackets (full-width ones too) travel with a title when someone pastes one (`[circle] Title (DL版)`,
/// `【DL版】`), and at the edges
/// of a bare term they can only be noise: a tag value that genuinely starts or ends with one is
/// quoteable, so nothing is lost by trimming. `(`/`)`/`{`/`}`/`|` never reach here — they are
/// structural and split terms before this runs. A term left with nothing searchable is dropped by
/// [`is_searchable`], which is what stops a stray `]` from silently narrowing the query to the
/// titles that happen to contain one.
fn normalize(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches(|c| {
        matches!(
            c,
            '[' | ']'
                | '<'
                | '>'
                | '【'
                | '】'
                | '（'
                | '）'
                | '「'
                | '」'
                | '『'
                | '』'
                | '〈'
                | '〉'
                | '《'
                | '》'
        )
    });
    let mut out = String::with_capacity(trimmed.len());
    for c in trimmed.chars() {
        match c {
            '_' => out.push('?'),
            '%' => out.push('*'),
            other => out.push(other),
        }
    }
    out.to_lowercase()
}

/// A token worth querying with: at least one letter/digit (CJK included) or a glob wildcard.
/// Punctuation alone (`]`, `...`, `?` aside) matches no tag and no title on purpose, so keeping it
/// would only ever narrow the result set by accident.
fn is_searchable(token: &str) -> bool {
    token
        .chars()
        .any(|c| c.is_alphanumeric() || matches!(c, '*' | '?'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(tag: &str, isexact: bool) -> Expr {
        Expr::Term(Token {
            tag: tag.to_string(),
            isexact,
            field: Field::Any,
        })
    }

    fn title(tag: &str, isexact: bool) -> Expr {
        Expr::Term(Token {
            tag: tag.to_string(),
            isexact,
            field: Field::Title,
        })
    }

    fn summary(tag: &str, isexact: bool) -> Expr {
        Expr::Term(Token {
            tag: tag.to_string(),
            isexact,
            field: Field::Summary,
        })
    }

    #[test]
    fn namespace_shorthands_expand_in_every_spelling() {
        assert_eq!(parse_query("f:milf"), tok("female:milf", false));
        assert_eq!(
            parse_query(r#"f:"big breasts""#),
            tok("female:big breasts", true)
        );
        assert_eq!(
            parse_query(r#""f:big breasts""#),
            tok("female:big breasts", true)
        );
        assert_eq!(parse_query("F:milf$"), tok("female:milf", true));
        assert_eq!(
            parse_query("-m:shota cos:misaya"),
            Expr::And(vec![
                Expr::Not(Box::new(tok("male:shota", false))),
                tok("cosplayer:misaya", false),
            ])
        );
        assert_eq!(
            parse_query("s:e-hentai.org/g/1"),
            tok("source:e-hentai.org/g/1", false)
        );
        // A full namespace, and one that merely starts with a shorthand, are left alone.
        assert_eq!(parse_query("female:milf"), tok("female:milf", false));
        assert_eq!(parse_query("fx:milf"), tok("fx:milf", false));
        // So is a bare word that happens to be a shorthand.
        assert_eq!(parse_query("f"), tok("f", false));
    }

    #[test]
    fn old_comma_separated_filters_convert_to_spaces_outside_quotes() {
        assert_eq!(
            without_comma_separators("female:big, male:x,language:chinese"),
            "female:big male:x language:chinese"
        );
        assert_eq!(
            without_comma_separators(r#"title:"a, b",artist:c"#),
            r#"title:"a, b" artist:c"#
        );
        assert_eq!(
            without_comma_separators(r#""say \"hi, there\"", x"#),
            r#""say \"hi, there\"" x"#
        );
        assert_eq!(without_comma_separators(" , a ,, b , "), "a b");
        assert_eq!(without_comma_separators("rating:5$"), "rating:5$");
        assert_eq!(
            without_comma_separators("origin:download,upload,language:x"),
            "origin:download,upload,language:x"
        );
        assert_eq!(
            without_comma_separators("a,-origin:scan,split b"),
            "a -origin:scan,split b"
        );
        // The rewrite means what the old grammar read.
        assert_eq!(
            parse_query(&without_comma_separators("artist:jane,adventure")),
            and(vec![tok("artist:jane", false), tok("adventure", false)])
        );
    }

    #[test]
    fn a_comma_is_text_and_only_a_list_operator_reads_it() {
        assert_eq!(
            parse_query("origin:download,upload"),
            tok("origin:download,upload", false)
        );
        assert_eq!(
            parse_query("-origin:scan,split artist:x"),
            Expr::And(vec![
                Expr::Not(Box::new(tok("origin:scan,split", false))),
                tok("artist:x", false),
            ])
        );
        // Spaces separate; a comma stays in the term it is written in.
        assert_eq!(
            parse_query("artist:a,artist:b"),
            tok("artist:a,artist:b", false)
        );
        assert_eq!(
            parse_query("artist:jane, adventure"),
            and(vec![tok("artist:jane,", false), tok("adventure", false)])
        );
    }

    #[test]
    fn bookmark_and_stamp_values_end_at_their_quotes() {
        // The quotes are the value: its words stay one token for the engine to split, and a word
        // after the closing quote is an ordinary term again.
        assert_eq!(parse_query(r#"stamp:"a b""#), tok("stamp:a b", true));
        assert_eq!(parse_query(r#"bookmark:"A B""#), tok("bookmark:a b", true));
        assert_eq!(
            parse_query(r#"stamp:"a b" c"#),
            Expr::And(vec![tok("stamp:a b", true), tok("c", false)])
        );
        // Single quotes (straight, curly, full-width) delimit these two values as well…
        assert_eq!(
            parse_query("stamp:'a b' c"),
            Expr::And(vec![tok("stamp:a b", true), tok("c", false)])
        );
        assert_eq!(
            parse_query("bookmark:\u{2018}a b\u{2019}"),
            tok("bookmark:a b", true)
        );
        assert_eq!(
            parse_query("stamp:\u{ff07}a b\u{ff07}"),
            tok("stamp:a b", true)
        );
        // …and nothing else: an apostrophe elsewhere is text.
        assert_eq!(parse_query("artist:o'neil"), tok("artist:o'neil", false));
        // Operators inside the quotes are the value's own, left for the engine to parse.
        assert_eq!(parse_query(r#"stamp:"a | -b""#), tok("stamp:a | -b", true));
        // Unquoted, only the first word is the value.
        assert_eq!(
            parse_query("stamp:a b"),
            Expr::And(vec![tok("stamp:a", false), tok("b", false)])
        );
    }

    fn and(children: Vec<Expr>) -> Expr {
        Expr::And(children)
    }

    fn not(inner: Expr) -> Expr {
        Expr::Not(Box::new(inner))
    }

    #[test]
    fn parses_simple_space_separated_tags() {
        assert_eq!(
            parse_query("artist:jane adventure"),
            and(vec![tok("artist:jane", false), tok("adventure", false)])
        );
    }

    #[test]
    fn negation_prefix() {
        assert_eq!(parse_query("-artist:jane"), not(tok("artist:jane", false)));
    }

    #[test]
    fn exact_match_via_quotes() {
        assert_eq!(parse_query("\"artist:jane\""), tok("artist:jane", true));
    }

    #[test]
    fn typographic_quotes_still_quote() {
        assert_eq!(
            parse_query("source:\u{201c}http://e-hentai.org/g/1/abc/\u{201d}"),
            tok("source:http://e-hentai.org/g/1/abc/", true)
        );
        assert_eq!(
            parse_query("\u{201c}artist:jane\u{201d}"),
            tok("artist:jane", true)
        );
    }

    #[test]
    fn exact_match_via_trailing_dollar() {
        assert_eq!(parse_query("artist:jane$"), tok("artist:jane", true));
    }

    #[test]
    fn escaped_quote_survives_inside_a_whole_token_quote() {
        // A literal `"` inside a tag value (e.g. a real artist name) — unescaped, the first `"`
        // would be read as the closing quote, truncating the value and leaving `bar"` behind to be
        // parsed as an unrelated bare token. `\"` protects it.
        assert_eq!(
            parse_query(r#""artist:foo\"bar""#),
            tok(r#"artist:foo"bar"#, true)
        );
    }

    #[test]
    fn escaped_quote_survives_inside_a_namespace_value_quote() {
        assert_eq!(
            parse_query(r#"artist:"foo\"bar""#),
            tok(r#"artist:foo"bar"#, true)
        );
    }

    #[test]
    fn escaped_backslash_stays_a_single_backslash() {
        assert_eq!(
            parse_query(r#"artist:"foo\\bar""#),
            tok(r#"artist:foo\bar"#, true)
        );
    }

    #[test]
    fn without_escaping_an_embedded_quote_truncates_and_leaves_a_stray_bare_token() {
        // Documents the pre-fix (still-current-if-unescaped) failure mode this fix addresses: a
        // raw, unescaped `"` inside the value silently splits into two unrelated tokens instead of
        // one — this is exactly why escaping exists, not a behavior to remove.
        assert_eq!(
            parse_query(r#"artist:"foo"bar""#),
            and(vec![tok("artist:foo", true), tok(r#"bar""#, false)])
        );
    }

    #[test]
    fn wildcard_normalization() {
        assert_eq!(parse_query("art_st:j%ne"), tok("art?st:j*ne", false));
    }

    #[test]
    fn lowercases_and_trims() {
        assert_eq!(
            parse_query(" Artist:JANE  Adventure "),
            and(vec![tok("artist:jane", false), tok("adventure", false)])
        );
    }

    #[test]
    fn empty_filter_yields_no_conditions() {
        assert_eq!(parse_query(""), and(Vec::new()));
        assert_eq!(parse_query("   "), and(Vec::new()));
    }

    // Issue #59: a plain space between two distinct `namespace:value` terms, typed the way a user
    // naturally would (no comma), used to silently collapse into one nonsense token that matched
    // nothing — verified live via `female:huge breasts female:milf` returning 0 results despite
    // each half independently matching 1. Space is now a real delimiter, same as comma.
    #[test]
    fn space_separates_tokens_like_comma() {
        assert_eq!(
            parse_query("female:milf language:chinese"),
            and(vec![
                tok("female:milf", false),
                tok("language:chinese", false)
            ])
        );
    }

    #[test]
    fn bare_keywords_space_separated() {
        // Synthetic (non-real-title) CJK text — this test only cares that a bare space between
        // two multi-byte tokens splits them, not about any specific real archive's content.
        assert_eq!(
            parse_query("さくら まぼろしの物語"),
            and(vec![tok("さくら", false), tok("まぼろしの物語", false)])
        );
    }

    // The other half of the fix: a multi-word tag *value* (still a real, common shape —
    // `female:huge breasts` is one tag, not two) must still be searchable as a single token now
    // that a bare space would otherwise split it. Quoting the *whole* token still works (top-level
    // quote branch, unchanged) and still ANDs correctly with a following unquoted token.
    #[test]
    fn quoted_whole_token_preserves_internal_space_and_still_ands_with_the_next_token() {
        assert_eq!(
            parse_query("\"female:huge breasts\" female:milf"),
            and(vec![
                tok("female:huge breasts", true),
                tok("female:milf", false)
            ])
        );
    }

    // e-hentai's own real search-box syntax quotes only the *value* half, colon outside the
    // quotes (`female:"double+penetration$"`) — now also accepted, and produces the identical
    // token either way (not a different, narrower kind of match).
    #[test]
    fn quoted_value_only_form_matches_quoted_whole_token_form_exactly() {
        assert_eq!(
            parse_query("female:\"anal intercourse\""),
            parse_query("\"female:anal intercourse\""),
        );
        assert_eq!(
            parse_query("female:\"anal intercourse\""),
            tok("female:anal intercourse", true)
        );
    }

    // Negation (`-` prefix) is parsed once per token, before either the quoted or unquoted branch
    // — unaffected by the space-delimiter/mid-token-quote additions above, but worth locking down
    // explicitly now that a token can be built two different ways.
    #[test]
    fn negation_combines_with_space_separated_tokens() {
        assert_eq!(
            parse_query("language:chinese -female:milf"),
            and(vec![
                tok("language:chinese", false),
                not(tok("female:milf", false))
            ])
        );
    }

    #[test]
    fn negation_combines_with_the_value_only_quote_form() {
        assert_eq!(
            parse_query("-female:\"huge breasts\""),
            not(tok("female:huge breasts", true))
        );
    }

    #[test]
    fn negation_combines_with_a_bare_space_separated_keyword() {
        // Synthetic CJK text, same reasoning as `bare_keywords_space_separated` above.
        assert_eq!(
            parse_query("-さくら まぼろしの物語"),
            and(vec![
                not(tok("さくら", false)),
                tok("まぼろしの物語", false)
            ])
        );
    }

    // ── Boolean structure (additive over legacy) ────────────────────────────────────────────────

    #[test]
    fn pipe_is_or() {
        assert_eq!(
            parse_query("artist:jane | artist:bob"),
            Expr::Or(vec![tok("artist:jane", false), tok("artist:bob", false)])
        );
    }

    #[test]
    fn implicit_and_binds_tighter_than_or() {
        // `a b | c` is `(a AND b) OR c`, not `a AND (b OR c)`.
        assert_eq!(
            parse_query("a b | c"),
            Expr::Or(vec![
                and(vec![tok("a", false), tok("b", false)]),
                tok("c", false),
            ])
        );
    }

    #[test]
    fn parens_and_braces_group_the_same_way() {
        let expected = Expr::Or(vec![
            tok("a", false),
            and(vec![tok("b", false), tok("c", false)]),
        ]);
        assert_eq!(parse_query("a | (b c)"), expected);
        assert_eq!(parse_query("a | {b c}"), expected);
    }

    #[test]
    fn nospace_around_or_and_parens_still_parses() {
        assert_eq!(
            parse_query("(a|b)c"),
            and(vec![
                Expr::Or(vec![tok("a", false), tok("b", false)]),
                tok("c", false),
            ])
        );
    }

    #[test]
    fn negation_applies_to_a_whole_group() {
        assert_eq!(
            parse_query("-(a | b)"),
            not(Expr::Or(vec![tok("a", false), tok("b", false)]))
        );
    }

    #[test]
    fn quoted_structural_characters_stay_literal() {
        // The documented escape hatch: quoting protects `|`/parens so a tag value that really
        // contains them (e.g. a circle name with parenthesized text) stays searchable.
        assert_eq!(
            parse_query(r#""serious graphics (ice)""#),
            tok("serious graphics (ice)", true)
        );
        assert_eq!(parse_query(r#"group:"a | b""#), tok("group:a | b", true));
    }

    #[test]
    fn leading_and_trailing_whitespace_is_trimmed() {
        // Typing or pasting a query almost always drags a trailing space along; it must never be
        // its own (empty) condition, and the edges of the whole query are trimmed the same way
        // every term's own text is.
        assert_eq!(parse_query("  Xration  "), tok("xration", false));
        assert_eq!(
            parse_query("\u{3000}female:milf\u{3000}"),
            tok("female:milf", false)
        );
        assert_eq!(parse_query("   "), and(Vec::new()));
        assert_eq!(parse_query("\t"), and(Vec::new()));
        assert_eq!(parse_query(" a  b "), parse_query("a b"));
    }

    #[test]
    fn whitespace_runs_and_full_width_spaces_separate_terms() {
        let two = and(vec![tok("a", false), tok("b", false)]);
        assert_eq!(parse_query("a   b"), two);
        assert_eq!(
            parse_query("a\u{3000}b"),
            and(vec![tok("a", false), tok("b", false)])
        );
        assert_eq!(
            parse_query("a\t\nb"),
            and(vec![tok("a", false), tok("b", false)])
        );
        // A lone comma between spaces searches for nothing, so it drops out.
        assert_eq!(
            parse_query("a , b"),
            and(vec![tok("a", false), tok("b", false)])
        );
        // Inside quotes a run is still one separating space: the phrase has to match an indexed
        // title, which never has two.
        assert_eq!(parse_query("\"big  ass\""), tok("big ass", true));
    }

    #[test]
    fn brackets_around_a_pasted_title_are_not_conditions() {
        // A title pasted out of a filename: the brackets and the stray `]` are noise, the words
        // are the query. Before this, `]` became a real term and quietly narrowed the result to
        // titles that happen to contain one.
        assert_eq!(
            parse_query("Xration (mil)] 母の日"),
            and(vec![
                tok("xration", false),
                tok("mil", false),
                tok("母の日", false),
            ])
        );
        // A slice of that title keeps only the closing half of its brackets. The stray `)` used to
        // end the query there, so everything after it was silently dropped.
        assert_eq!(
            parse_query("フエタキシ)] ハイエルフ"),
            and(vec![tok("フエタキシ", false), tok("ハイエルフ", false)])
        );
        assert_eq!(
            parse_query("a | b) c"),
            and(vec![
                Expr::Or(vec![tok("a", false), tok("b", false)]),
                tok("c", false)
            ])
        );
        assert_eq!(parse_query("[Xration"), tok("xration", false));
        assert_eq!(
            parse_query("【DL版】 「タイトル」"),
            and(vec![tok("dl版", false), tok("タイトル", false)])
        );
        // A decorative symbol splits, so the halves still find the title written with it.
        assert_eq!(
            parse_query("恋★愛♡"),
            and(vec![tok("恋", false), tok("愛", false)])
        );
        assert_eq!(parse_query("\"恋★愛\""), tok("恋★愛", true));
        assert_eq!(parse_query("]"), and(Vec::new()));
        assert_eq!(parse_query("!!!"), and(Vec::new()));
        // Internal punctuation is untouched: it is part of the value, not an edge.
        assert_eq!(
            parse_query("source:e-hentai.org/g/4320983"),
            tok("source:e-hentai.org/g/4320983", false)
        );
        assert_eq!(parse_query("e-hentai"), tok("e-hentai", false));
    }

    #[test]
    fn dangling_operators_do_not_reject_the_query() {
        // Half-typed input is the normal case in a search box: everything here must degrade to
        // "the conditions that are actually present", never to an error.
        assert_eq!(parse_query("a |"), tok("a", false));
        assert_eq!(parse_query("(a"), tok("a", false));
        assert_eq!(parse_query("a -"), tok("a", false));
        assert_eq!(parse_query("-"), and(Vec::new()));
        assert_eq!(parse_query("| a"), tok("a", false));
        assert_eq!(parse_query("a)"), tok("a", false));
    }

    #[test]
    fn double_minus_stays_a_literal_leading_dash() {
        // Legacy consumed exactly one `-` as negation and then treated the next as ordinary text;
        // `--a` therefore searched for the tag `-a`. Preserved rather than "fixed", so this parser
        // can't silently change what an existing query means.
        assert_eq!(parse_query("--a"), not(tok("-a", false)));
    }

    #[test]
    fn title_prefix_scopes_a_token_to_the_title_half() {
        assert_eq!(parse_query("summary:tari"), summary("tari", false));
        // A quoted summary value is lexed like a title's: every inner term takes the field.
        assert_eq!(
            parse_query("summary:\"passed away\""),
            and(vec![summary("passed", false), summary("away", false)])
        );
        assert_eq!(parse_query("title:tari"), title("tari", false));
        assert_eq!(parse_query("title:tari$"), title("tari", true));
        // `filename:` is the file's own name, left whole for the engine.
        assert_eq!(parse_query("filename:tari$"), tok("filename:tari", true));
        assert_eq!(
            parse_query("filename:'a | b.zip'"),
            tok("filename:a | b.zip", true)
        );
        // Spaces inside a `title:"…"` are word separators, not a phrase — see
        // `quoted_field_values_split_on_spaces` for why quoting a title is not "an exact title".
        assert_eq!(
            parse_query("title:\"tari tari\""),
            and(vec![title("tari", false), title("tari", false)])
        );
        // Only the title half, and negation composes with it like any other atom.
        assert_eq!(parse_query("-title:tari"), not(title("tari", false)));
        // A namespace that merely *starts* with those letters is untouched.
        assert_eq!(parse_query("titles:tari"), tok("titles:tari", false));
    }

    fn work(tag: &str, isexact: bool) -> Expr {
        Expr::Term(Token {
            tag: tag.to_string(),
            isexact,
            field: Field::Work,
        })
    }

    #[test]
    fn work_and_title_prefixes_scope_the_field() {
        assert_eq!(parse_query("work:tari"), work("tari", false));
        // Quoting a field value does not make it a phrase: the words stay separate and scoped.
        assert_eq!(
            parse_query(r#"work:"fate zero""#),
            and(vec![work("fate", false), work("zero", false)])
        );
        // `title:` keeps its own narrower meaning.
        assert_eq!(parse_query("title:tari"), title("tari", false));
        // Not a prefix we know: left alone, so a real `works:` tag namespace still searches.
        assert_eq!(parse_query("works:tari"), tok("works:tari", false));
    }

    #[test]
    fn quoted_field_values_split_on_spaces() {
        // `title:"…"` and `work:"…"` exist for values with spaces; treating the quotes as a phrase
        // operator made `work:"生活 12"` miss every title spelled `生活12` without a space.
        assert_eq!(
            parse_query(r#"work:"生活 12""#),
            and(vec![work("生活", false), work("12", false)])
        );
        assert_eq!(
            parse_query(r#"title:"fate zero""#),
            and(vec![title("fate", false), title("zero", false)])
        );
        // A single word keeps the exact-tag reading, so `work:"hatahata factory"`-style single
        // names still work through the literal key lookup.
        assert_eq!(parse_query(r#"work:"zeta""#), work("zeta", true));
        // Negation covers the whole conjunction, not just the first word.
        assert_eq!(
            parse_query(r#"-work:"fate zero""#),
            not(and(vec![work("fate", false), work("zero", false)]))
        );
        // Without a prefix, quotes keep their phrase meaning (title and tag halves alike).
        assert_eq!(parse_query(r#""fate zero""#), tok("fate zero", true));
        // The value ends at the closing quote.
        assert_eq!(
            parse_query(r#"work:"fate zero", kana"#),
            and(vec![
                and(vec![work("fate", false), work("zero", false)]),
                tok("kana", false)
            ])
        );
    }

    #[test]
    fn a_date_range_token_survives_lexing_intact() {
        // The engine re-parses `date_added:`/`timestamp:`/`time:` values itself, so the whole
        // `T`-carrying value must arrive as one token, lowercased but otherwise untouched.
        match parse_query("date_added:>=2026-11-23T05:00:18") {
            Expr::Term(token) => {
                assert_eq!(token.tag, "date?added:>=2026-11-23t05:00:18");
                assert_eq!(token.field, Field::Any);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn an_unquoted_field_value_ends_at_the_first_space() {
        // Only the first word belongs to the prefix; the rest are ordinary terms.
        assert_eq!(
            parse_query("work:fate zero"),
            and(vec![work("fate", false), tok("zero", false)])
        );
        assert_eq!(
            parse_query("title:a b"),
            and(vec![title("a", false), tok("b", false)])
        );
        assert_eq!(
            parse_query("work:a|b"),
            Expr::Or(vec![work("a", false), tok("b", false)])
        );
        assert_eq!(
            parse_query("title:fate artist:takeuchi zero"),
            and(vec![
                title("fate", false),
                tok("artist:takeuchi", false),
                tok("zero", false)
            ])
        );
    }

    #[test]
    fn a_quoted_field_value_carries_the_search_syntax() {
        // Inside the quotes `|`, `-` and grouping apply, every term scoped to the field.
        assert_eq!(
            parse_query(r#"title:"a | -b""#),
            Expr::Or(vec![title("a", false), not(title("b", false))])
        );
        assert_eq!(
            parse_query(r#"work:"(a | b) c" d"#),
            and(vec![
                and(vec![
                    Expr::Or(vec![work("a", false), work("b", false)]),
                    work("c", false)
                ]),
                tok("d", false)
            ])
        );
        // Single quotes, straight, curly or full-width, delimit the value the same way.
        assert_eq!(
            parse_query("title:'fate zero' kana"),
            and(vec![
                and(vec![title("fate", false), title("zero", false)]),
                tok("kana", false)
            ])
        );
        assert_eq!(
            parse_query("work:\u{2018}fate zero\u{2019}"),
            and(vec![work("fate", false), work("zero", false)])
        );
    }

    #[test]
    fn a_trailing_backslash_is_ignored() {
        assert_eq!(parse_query("fate\\"), parse_query("fate"));
        assert_eq!(parse_query("fate zero \\\\ "), parse_query("fate zero"));
        assert_eq!(parse_query("\\"), Expr::And(Vec::new()));
    }

    #[test]
    fn flat_terms_refuses_boolean_structure_instead_of_dropping_it() {
        // `search_exists`-style callers need a plain ANDed term list; anything with real boolean
        // structure must come back `None` rather than silently losing the `|`/`-`/group.
        assert_eq!(
            parse_flat_terms("a -b"),
            None,
            "negation is not a flat term"
        );
        assert_eq!(parse_flat_terms("a | b"), None);
        assert_eq!(
            parse_flat_terms("(a)"),
            Some(vec![Token {
                tag: "a".into(),
                isexact: false,
                field: Field::Any
            }])
        );
    }
}
