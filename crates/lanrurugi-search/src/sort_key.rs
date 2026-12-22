//! The title-sort key: a string whose plain byte order is the order a reader expects — numbers by
//! value (`vol.2` before `vol.11`, `第二巻` before `第十一巻`), kana in gojūon order whichever script
//! (`カ` with `か`), full-width and circled digits as digits.
//!
//! A number becomes `\u{1}`, a character for its digit count, then its digits: comparing two of
//! them compares length first, then digits, which is comparing values; `\u{1}` puts numbers before
//! any text. The rest is the title folded the way search folds it.

use crate::Equivalence;

const NUMBER: char = '\u{1}';

/// Digit values, the Japanese and Chinese everyday and financial forms (both scripts, since
/// folding may have turned one into the other).
fn digit(c: char) -> Option<u64> {
    Some(match c {
        '〇' | '零' => 0,
        '一' | '壱' | '壹' => 1,
        '二' | '弐' | '贰' | '貳' | '两' | '兩' => 2,
        '三' | '参' | '參' | '叁' => 3,
        '四' | '肆' => 4,
        '五' | '伍' => 5,
        '六' | '陆' | '陸' => 6,
        '七' | '柒' => 7,
        '八' | '捌' => 8,
        '九' | '玖' => 9,
        _ => return None,
    })
}

/// Units within a section (`十`/`百`/`千`) and between sections (`万`/`億`).
fn unit(c: char) -> Option<(u64, bool)> {
    Some(match c {
        '十' | '拾' => (10, false),
        '百' | '佰' => (100, false),
        '千' | '仟' => (1_000, false),
        '万' | '萬' => (10_000, true),
        '亿' | '億' => (100_000_000, true),
        _ => return None,
    })
}

fn is_numeral(c: char) -> bool {
    digit(c).is_some() || unit(c).is_some()
}

/// What may follow a numeral that is a count: volumes, chapters, episodes, parts.
fn is_counter(c: char) -> bool {
    "巻卷話话章集部回期号號冊册編编篇弾幕夜年月日人".contains(c)
}

fn is_boundary(c: Option<char>) -> bool {
    c.is_none_or(|c| !c.is_alphanumeric())
}

/// The value of a numeral run: `十一` 11, `二十` 20, `一〇三` 103 (digit by digit when there is no
/// unit). `None` for a run with no value (`万` alone).
fn numeral_value(run: &[char]) -> Option<u128> {
    if run.iter().all(|&c| digit(c).is_some()) {
        return run.iter().try_fold(0u128, |n, &c| {
            n.checked_mul(10)?.checked_add(digit(c)? as u128)
        });
    }
    let (mut total, mut section, mut pending) = (0u128, 0u128, None::<u128>);
    for &c in run {
        if let Some(d) = digit(c) {
            pending = Some(d as u128);
        } else if let Some((value, big)) = unit(c) {
            let value = value as u128;
            if big {
                total += (section + pending.take().unwrap_or(0)).max(1) * value;
                section = 0;
            } else {
                section += pending.take().unwrap_or(1) * value;
            }
        }
    }
    Some(total + section + pending.unwrap_or(0))
}

fn push_number(out: &mut String, digits: &str) {
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    out.push(NUMBER);
    out.push(char::from_u32(0x30 + digits.len().min(0xD000) as u32).unwrap_or('~'));
    out.push_str(digits);
}

/// The sort key of `title`.
pub fn natural_key(eq: &Equivalence, title: &str) -> String {
    let folded = eq.fold(&title.trim().to_lowercase()).into_owned();
    let chars: Vec<char> = folded.chars().filter(|c| !c.is_control()).collect();
    let mut out = String::with_capacity(folded.len() + 8);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            push_number(&mut out, &chars[start..i].iter().collect::<String>());
            continue;
        }
        if is_numeral(c) {
            let start = i;
            while i < chars.len() && is_numeral(chars[i]) {
                i += 1;
            }
            let run = &chars[start..i];
            let before = start.checked_sub(1).map(|p| chars[p]);
            let after = chars.get(i).copied();
            // A count, not a word that happens to start with one (`一緒`, `三姉妹`, `万引き`).
            let counted = before == Some('第')
                || after.is_some_and(is_counter)
                || (is_boundary(before) && is_boundary(after));
            if counted && let Some(value) = numeral_value(run) {
                push_number(&mut out, &value.to_string());
            } else {
                out.extend(run);
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FoldConfig;

    fn sorted(titles: &[&str]) -> Vec<String> {
        let eq = Equivalence::new(FoldConfig::new(true, true));
        let mut titles: Vec<&str> = titles.to_vec();
        titles.sort_by_key(|t| natural_key(&eq, t));
        titles.into_iter().map(str::to_string).collect()
    }

    #[test]
    fn numbers_sort_by_value() {
        assert_eq!(
            sorted(&["Title vol.11", "Title vol.2", "Title vol.1", "Title vol.10"]),
            ["Title vol.1", "Title vol.2", "Title vol.10", "Title vol.11"]
        );
        assert_eq!(sorted(&["v010", "v9", "v1"]), ["v1", "v9", "v010"]);
    }

    #[test]
    fn full_width_and_circled_digits_are_digits() {
        assert_eq!(
            sorted(&["作品 １１", "作品 ②", "作品 1"]),
            ["作品 1", "作品 ②", "作品 １１"]
        );
    }

    #[test]
    fn cjk_numerals_sort_by_value() {
        assert_eq!(
            sorted(&["作品 第十一巻", "作品 第二巻", "作品 第一巻", "作品 第十巻"]),
            ["作品 第一巻", "作品 第二巻", "作品 第十巻", "作品 第十一巻"]
        );
        assert_eq!(
            sorted(&["作品 第拾壹巻", "作品 第貳巻", "作品 第壹巻"]),
            ["作品 第壹巻", "作品 第貳巻", "作品 第拾壹巻"]
        );
        // Mixed scripts compare as numbers too.
        assert_eq!(
            sorted(&["作品 第3巻", "作品 第二巻", "作品 第十巻"]),
            ["作品 第二巻", "作品 第3巻", "作品 第十巻"]
        );
    }

    #[test]
    fn numeral_values() {
        let v = |s: &str| numeral_value(&s.chars().collect::<Vec<_>>());
        assert_eq!(v("十"), Some(10));
        assert_eq!(v("二十三"), Some(23));
        assert_eq!(v("百二"), Some(102));
        assert_eq!(v("一〇三"), Some(103));
        assert_eq!(v("三千五百"), Some(3500));
        assert_eq!(v("一万二千"), Some(12000));
    }

    #[test]
    fn a_word_starting_with_a_numeral_stays_a_word() {
        let eq = Equivalence::new(FoldConfig::new(true, true));
        assert!(!natural_key(&eq, "一緒に").starts_with(NUMBER));
        assert!(!natural_key(&eq, "三姉妹").starts_with(NUMBER));
        assert!(natural_key(&eq, "三人").starts_with(NUMBER));
    }

    #[test]
    fn kana_sorts_in_gojuon_order_whatever_the_script() {
        assert_eq!(
            sorted(&["エ", "い", "ウ", "あ", "お"]),
            ["あ", "い", "ウ", "エ", "お"]
        );
    }

    #[test]
    fn numbers_come_before_text() {
        assert_eq!(sorted(&["b", "10", "a", "2"]), ["2", "10", "a", "b"]);
    }
}
