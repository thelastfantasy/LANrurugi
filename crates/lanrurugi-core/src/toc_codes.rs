//! Chapter preset codes (`cover`, `c3`, `omake2`, …), read from the same file the frontend uses so
//! the two cannot disagree about which codes exist or which a book holds once.

use std::sync::LazyLock;

use serde::Deserialize;

const SOURCE: &str = include_str!("../../../apps/frontend/src/lib/toc-codes.json");

#[derive(Debug, Deserialize)]
struct Table {
    max_number: u32,
    plain: Vec<Plain>,
    numbered: Vec<Numbered>,
}

#[derive(Debug, Deserialize)]
struct Plain {
    code: String,
    unique: bool,
}

#[derive(Debug, Deserialize)]
struct Numbered {
    prefix: String,
    unique: bool,
}

static TABLE: LazyLock<Table> =
    LazyLock::new(|| serde_json::from_str(SOURCE).expect("toc-codes.json is checked by its tests"));

/// What a stored ToC name is, if it is a preset code.
fn lookup(name: &str) -> Option<bool> {
    let lower = name.to_ascii_lowercase();
    if let Some(plain) = TABLE.plain.iter().find(|p| p.code == lower) {
        return Some(plain.unique);
    }
    // Longest prefix first, so a prefix that begins another (`c` and a future `cXYZ`) cannot claim it.
    let mut numbered: Vec<&Numbered> = TABLE.numbered.iter().collect();
    numbered.sort_by_key(|n| std::cmp::Reverse(n.prefix.len()));
    numbered.into_iter().find_map(|kind| {
        let n = lower.strip_prefix(kind.prefix.as_str())?;
        let valid = !n.starts_with('0')
            && n.parse::<u32>()
                .is_ok_and(|n| (1..=TABLE.max_number).contains(&n));
        valid.then_some(kind.unique)
    })
}

/// Whether `name` is a preset code at all.
pub fn is_code(name: &str) -> bool {
    lookup(name).is_some()
}

/// Whether a book holds `name` at most once, so setting it on another page moves it there.
pub fn is_unique(name: &str) -> bool {
    lookup(name).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_well_formed() {
        let table: Table = serde_json::from_str(SOURCE).unwrap();
        let mut seen = std::collections::HashSet::new();
        for code in table.plain.iter().map(|p| &p.code) {
            assert!(
                !code.is_empty() && code.chars().all(|c| c.is_ascii_lowercase()),
                "{code}"
            );
            assert!(seen.insert(code.clone()), "duplicate code {code}");
        }
        for prefix in table.numbered.iter().map(|n| &n.prefix) {
            assert!(
                !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_lowercase()),
                "{prefix}"
            );
            assert!(
                seen.insert(format!("{prefix}#")),
                "duplicate prefix {prefix}"
            );
        }
        assert!(table.max_number >= 1);
    }

    #[test]
    fn codes_and_uniqueness() {
        assert!(
            is_unique("cover")
                && is_unique("C3")
                && is_unique("omake12")
                && is_unique("kakioroshi1")
                && is_unique("characters3")
        );
        assert!(is_code("omake") && !is_unique("omake"));
        assert!(is_code("color") && !is_unique("color"));
        assert!(!is_code("c0") && !is_code("c03") && !is_code("c10000") && !is_code("constructor"));
        assert!(!is_code("第3章"));
    }
}
