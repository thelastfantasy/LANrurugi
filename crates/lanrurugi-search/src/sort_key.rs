//! The title-sort key: a string whose plain byte order is the order a reader expects — numbers by
//! value (`vol.2` before `vol.11`, `第二巻` before `第十一巻`, `その三` before `その二十`, Roman and
//! English numbers too), fixed sequences in their own order (上中下, 前後, 春夏秋冬, 序破急, 起承転結,
//! 甲乙丙丁, 子丑寅卯, the sixty-year cycle 甲子…癸亥, era names), a prologue first and a final volume last, kana in gojūon order
//! whichever script, full-width and circled digits as digits.
//!
//! A number becomes `\u{1}`, a character for its digit count, then its digits: comparing two of
//! them compares length first, then digits, which is comparing values; `\u{1}` puts numbers before
//! any text. A step of a sequence becomes `\u{2}`, the sequence, then the step. The rest is the
//! title folded the way search folds it. A word only counts as a number or a step where it reads
//! as one (`上巻`, `（下）`, `Part II`), so `上手`, `一緒`, `甲斐` and `Mix` stay words.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::{Equivalence, FoldConfig};

const NUMBER: char = '\u{1}';
const STEP: char = '\u{2}';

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

/// Units within a section (`十`/`百`/`千`, and `廿`/`卅`/`卌` for 20/30/40) and between sections
/// (`万`/`億`).
fn unit(c: char) -> Option<(u64, bool)> {
    Some(match c {
        '十' | '拾' => (10, false),
        '廿' => (20, false),
        '卅' => (30, false),
        '卌' => (40, false),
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

/// What may come right before a numeral that is a count: `卷一`, `其の二十`, `巻ノ三`, `之一`.
fn is_count_prefix(c: char) -> bool {
    "巻卷話话章集部回期号號冊册編编篇のノ之其".contains(c)
}

/// What may follow a word that is a step: `上巻`, `前編`, `最終話`.
fn is_step_counter(c: char) -> bool {
    "巻卷冊册編编篇章集話话回幕".contains(c)
}

fn is_boundary(c: Option<char>) -> bool {
    c.is_none_or(|c| !c.is_alphanumeric())
}

/// The value of a numeral run: `十一` 11, `二十` 20, `廿一` 21, `一〇三` 103 (digit by digit when
/// there is no unit). `None` for a run with no value.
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Meaning {
    Number(u64),
    /// Before every number: a prologue.
    First,
    /// After every number: the final volume.
    Last,
    /// Step `.1` of sequence `.0`.
    Step(char, u8),
}

const STEMS: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
const BRANCHES: [&str; 12] = [
    "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
];

/// The place (0–59) of a stem-branch pair in the sexagenary cycle (`甲子` 0, `乙丑` 1, `甲戌` 10,
/// `癸亥` 59); `None` for a pair the cycle never forms (`甲丑`).
fn cycle_place(stem: char, branch: char) -> Option<u8> {
    let s = STEMS.iter().position(|x| x.starts_with(stem))?;
    let b = BRANCHES.iter().position(|x| x.starts_with(branch))?;
    (0..60u8).find(|&n| n as usize % 10 == s && n as usize % 12 == b)
}

/// Words that are steps or ends, as written; folded per configuration in [`words`]. `true` marks
/// an era name, which also counts right before a year (`平成3年`).
fn cjk_words() -> Vec<(&'static str, Meaning, bool)> {
    use Meaning::*;
    let mut out = vec![
        ("最終", Last, false),
        ("完結", Last, false),
        ("終", Last, false),
        ("エピローグ", Last, false),
        ("序", First, false),
        ("プロローグ", First, false),
        ("破", Step('j', 1), false),
        ("急", Step('j', 2), false),
    ];
    let sequences: [(char, &[&str]); 6] = [
        ('p', &["上|前", "中", "下|後|后"]),
        ('s', &["春", "夏", "秋", "冬"]),
        ('k', &["起", "承", "転|转|轉", "結|结"]),
        ('t', &STEMS),
        ('b', &BRANCHES),
        ('e', &["明治", "大正", "昭和", "平成", "令和"]),
    ];
    for (seq, steps) in sequences {
        for (rank, forms) in steps.iter().enumerate() {
            for form in forms.split('|') {
                out.push((form, Step(seq, rank as u8), seq == 'e'));
            }
        }
    }
    out
}

/// English words that are numbers, steps or ends (whole lowercase words).
fn latin_word(word: &str) -> Option<Meaning> {
    use Meaning::*;
    const CARDINALS: [&str; 12] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
        "twelve",
    ];
    const ORDINALS: [&str; 12] = [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth", "eleventh", "twelfth",
    ];
    if let Some(i) = CARDINALS.iter().position(|w| *w == word) {
        return Some(Number(i as u64 + 1));
    }
    if let Some(i) = ORDINALS.iter().position(|w| *w == word) {
        return Some(Number(i as u64 + 1));
    }
    Some(match word {
        "spring" => Step('s', 0),
        "summer" => Step('s', 1),
        "autumn" | "fall" => Step('s', 2),
        "winter" => Step('s', 3),
        "prologue" => First,
        "epilogue" | "final" | "finale" => Last,
        _ => return roman(word).map(Number),
    })
}

/// A Roman numeral up to 49 written the standard way (`iv`, not `iiii`); `None` otherwise.
fn roman(word: &str) -> Option<u64> {
    if word.is_empty() || !word.chars().all(|c| "ivxl".contains(c)) {
        return None;
    }
    let value = |c| match c {
        'i' => 1,
        'v' => 5,
        'x' => 10,
        _ => 50,
    };
    let chars: Vec<i64> = word.chars().map(value).collect();
    let mut total = 0i64;
    for (i, &v) in chars.iter().enumerate() {
        if chars.get(i + 1).is_some_and(|&next| next > v) {
            total -= v;
        } else {
            total += v;
        }
    }
    let total = u64::try_from(total).ok()?;
    let canonical = |mut n: u64| {
        let mut s = String::new();
        for (v, r) in [
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ] {
            while n >= v {
                s.push_str(r);
                n -= v;
            }
        }
        s
    };
    (total > 0 && total < 50 && canonical(total) == word).then_some(total)
}

/// Words that make an English number or step word count: `Part II`, `Vol. Two`, `Season 3`.
const LATIN_LEADS: &[&str] = &[
    "vol", "volume", "part", "pt", "season", "chapter", "ch", "book", "act", "episode", "ep", "no",
    "number", "story", "stage", "phase", "round", "issue", "arc",
];

struct Word {
    chars: Vec<char>,
    meaning: Meaning,
    era: bool,
}

type Words = HashMap<char, Vec<Word>>;

/// [`cjk_words`] folded with `eq`'s configuration, by first character, longest first.
fn words(eq: &Equivalence) -> Arc<Words> {
    static CACHE: Mutex<Vec<(FoldConfig, Arc<Words>)>> = Mutex::new(Vec::new());
    let config = eq.languages();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, words)) = cache.iter().find(|(c, _)| *c == config) {
        return words.clone();
    }
    let mut map: Words = HashMap::new();
    for (form, meaning, era) in cjk_words() {
        let chars: Vec<char> = eq.fold(form).chars().collect();
        if let Some(&first) = chars.first() {
            map.entry(first).or_default().push(Word {
                chars,
                meaning,
                era,
            });
        }
    }
    for list in map.values_mut() {
        list.sort_by_key(|w| std::cmp::Reverse(w.chars.len()));
    }
    let words = Arc::new(map);
    cache.push((config, words.clone()));
    words
}

fn push_number(out: &mut String, digits: &str) {
    // `第3巻` sorts as `3巻`, so a final volume can come after it.
    if out.ends_with('第') {
        out.pop();
    }
    let digits = digits.trim_start_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    out.push(NUMBER);
    out.push(char::from_u32(0x30 + digits.len().min(0xD000) as u32).unwrap_or('~'));
    out.push_str(digits);
}

fn push_meaning(out: &mut String, meaning: Meaning) {
    match meaning {
        Meaning::Number(n) => push_number(out, &n.to_string()),
        Meaning::First => {
            out.push(NUMBER);
            out.push('0');
        }
        Meaning::Last => {
            if out.ends_with('第') {
                out.pop();
            }
            out.push(NUMBER);
            out.push('\u{F000}');
        }
        Meaning::Step(seq, rank) => {
            out.push(STEP);
            out.push(seq);
            out.push(char::from(b'0' + rank));
        }
    }
}

/// Whether the ASCII word at `start` follows a lead word (`Part`, `Vol.`), `#` or `第`.
fn after_lead(chars: &[char], start: usize) -> bool {
    let mut i = start;
    while i > 0 && " .:-_".contains(chars[i - 1]) {
        i -= 1;
    }
    if i > 0 && matches!(chars[i - 1], '#' | '第') {
        return true;
    }
    let end = i;
    while i > 0 && chars[i - 1].is_ascii_alphabetic() {
        i -= 1;
    }
    end > i && LATIN_LEADS.contains(&chars[i..end].iter().collect::<String>().as_str())
}

/// Whether the ASCII word ending at `end` ends the title or is followed by a number.
fn ends_or_numbered(chars: &[char], end: usize) -> bool {
    let rest = &chars[end..];
    if rest.iter().all(|c| !c.is_alphanumeric()) {
        return true;
    }
    rest.iter()
        .find(|c| !c.is_whitespace())
        .is_some_and(|c| c.is_ascii_digit())
}

/// The sort key of `title`.
pub fn natural_key(eq: &Equivalence, title: &str) -> String {
    // Roman-numeral characters (`Ⅱ`) are numbers wherever they stand.
    let mut plain = String::with_capacity(title.len());
    for c in title.trim().chars() {
        match c as u32 {
            n @ 0x2160..=0x216B => plain.push_str(&(n - 0x215F).to_string()),
            n @ 0x2170..=0x217B => plain.push_str(&(n - 0x216F).to_string()),
            _ => plain.push(c),
        }
    }
    let folded = eq.fold(&plain.to_lowercase()).into_owned();
    let chars: Vec<char> = folded.chars().filter(|c| !c.is_control()).collect();
    let words = words(eq);
    let mut out = String::with_capacity(folded.len() + 8);
    let mut era_end = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let before = i.checked_sub(1).map(|p| chars[p]);
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            push_number(&mut out, &chars[start..i].iter().collect::<String>());
            continue;
        }
        if c.is_ascii_alphabetic() && !before.is_some_and(|b| b.is_ascii_alphanumeric()) {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let whole = !chars.get(i).is_some_and(|c| c.is_ascii_digit());
            match latin_word(&word) {
                Some(meaning)
                    if whole && (after_lead(&chars, start) || ends_or_numbered(&chars, i)) =>
                {
                    push_meaning(&mut out, meaning)
                }
                _ => out.push_str(&word),
            }
            continue;
        }
        if is_numeral(c) {
            let start = i;
            while i < chars.len() && is_numeral(chars[i]) {
                i += 1;
            }
            let run = &chars[start..i];
            let after = chars.get(i).copied();
            // A count, not a word that happens to start with one (`一緒`, `三姉妹`, `万引き`).
            let counted = before == Some('第')
                || before.is_some_and(is_count_prefix)
                || era_end == Some(start)
                || after.is_some_and(is_counter)
                || (is_boundary(before) && is_boundary(after));
            if counted && let Some(value) = numeral_value(run) {
                push_number(&mut out, &value.to_string());
            } else {
                out.extend(run);
            }
            continue;
        }
        if c == '元' && chars.get(i + 1) == Some(&'年') && era_end == Some(i) {
            push_number(&mut out, "1");
            i += 1;
            continue;
        }
        if let Some(place) = chars.get(i + 1).and_then(|&b| cycle_place(c, b)) {
            let after = chars.get(i + 2).copied();
            if after.is_some_and(|a| a == '年' || is_step_counter(a))
                || (is_boundary(before) && is_boundary(after))
            {
                push_meaning(&mut out, Meaning::Step('g', place));
                i += 2;
                continue;
            }
        }
        let word = words.get(&c).and_then(|list| {
            list.iter().find(|w| {
                let end = i + w.chars.len();
                if chars.get(i..end) != Some(w.chars.as_slice()) {
                    return false;
                }
                let after = chars.get(end).copied();
                after.is_some_and(is_step_counter)
                    || (after == Some('の')
                        && chars.get(end + 1).copied().is_some_and(is_step_counter))
                    || (is_boundary(before) && is_boundary(after))
                    || (w.era
                        && after.is_some_and(|a| a.is_ascii_digit() || is_numeral(a) || a == '元'))
                    || (matches!(w.meaning, Meaning::Step('t' | 'b', _)) && after == Some('年'))
            })
        });
        if let Some(word) = word {
            push_meaning(&mut out, word.meaning);
            i += word.chars.len();
            if word.era {
                era_end = Some(i);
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

    #[test]
    fn numerals_after_no_or_a_leading_counter_are_numbers() {
        assert_eq!(sorted(&["その二十", "その三"]), ["その三", "その二十"]);
        assert_eq!(sorted(&["巻ノ十", "巻ノ二"]), ["巻ノ二", "巻ノ十"]);
        assert_eq!(
            sorted(&["作品 卷二十", "作品 卷三"]),
            ["作品 卷三", "作品 卷二十"]
        );
        assert_eq!(
            sorted(&["作品 廿一話", "作品 三話"]),
            ["作品 三話", "作品 廿一話"]
        );
    }

    #[test]
    fn fixed_sequences_keep_their_order() {
        assert_eq!(
            sorted(&["作品 下巻", "作品 中巻", "作品 上巻"]),
            ["作品 上巻", "作品 中巻", "作品 下巻"]
        );
        assert_eq!(
            sorted(&["作品 后编", "作品 前编"]),
            ["作品 前编", "作品 后编"]
        );
        assert_eq!(
            sorted(&["作品 後編", "作品 中編", "作品 前編"]),
            ["作品 前編", "作品 中編", "作品 後編"]
        );
        assert_eq!(
            sorted(&["作品（下）", "作品（上）"]),
            ["作品（上）", "作品（下）"]
        );
        assert_eq!(
            sorted(&["作品 冬", "作品 秋", "作品 夏", "作品 春"]),
            ["作品 春", "作品 夏", "作品 秋", "作品 冬"]
        );
        assert_eq!(
            sorted(&["作品 丁", "作品 丙", "作品 乙", "作品 甲"]),
            ["作品 甲", "作品 乙", "作品 丙", "作品 丁"]
        );
        assert_eq!(
            sorted(&["作品 急", "作品 破", "作品 序"]),
            ["作品 序", "作品 破", "作品 急"]
        );
        assert_eq!(
            sorted(&["令和2年", "平成31年", "昭和64年"]),
            ["昭和64年", "平成31年", "令和2年"]
        );
        assert_eq!(sorted(&["平成2年", "平成元年"]), ["平成元年", "平成2年"]);
    }

    #[test]
    fn a_word_holding_a_step_character_stays_a_word() {
        let eq = Equivalence::new(FoldConfig::new(true, true));
        for word in ["上手", "甲斐", "青春", "最終兵器"] {
            assert!(!natural_key(&eq, word).contains(STEP), "{word}");
            assert!(!natural_key(&eq, word).contains(NUMBER), "{word}");
        }
    }

    #[test]
    fn prologue_first_and_final_volume_last() {
        assert_eq!(
            sorted(&["作品 最終巻", "作品 第2巻", "作品 序章", "作品 第10巻"]),
            ["作品 序章", "作品 第2巻", "作品 第10巻", "作品 最終巻"]
        );
        assert_eq!(
            sorted(&["Title Final", "Title 3", "Title Prologue"]),
            ["Title Prologue", "Title 3", "Title Final"]
        );
    }

    #[test]
    fn roman_and_english_numbers() {
        assert_eq!(
            sorted(&[
                "Title Part IX",
                "Title Part V",
                "Title Part IV",
                "Title Part II"
            ]),
            [
                "Title Part II",
                "Title Part IV",
                "Title Part V",
                "Title Part IX"
            ]
        );
        assert_eq!(
            sorted(&["作品Ⅻ", "作品Ⅸ", "作品Ⅱ"]),
            ["作品Ⅱ", "作品Ⅸ", "作品Ⅻ"]
        );
        assert_eq!(
            sorted(&["Vol. Three", "Vol. Two", "Vol. One"]),
            ["Vol. One", "Vol. Two", "Vol. Three"]
        );
        let eq = Equivalence::new(FoldConfig::new(true, true));
        // Not after a lead word and not at the end: a word.
        assert!(!natural_key(&eq, "Mix Tape").contains(NUMBER));
        assert!(!natural_key(&eq, "I am here").contains(NUMBER));
        assert_eq!(roman("iiii"), None);
        assert_eq!(roman("xlix"), Some(49));
    }

    #[test]
    fn the_sexagenary_cycle_sorts_in_cycle_order() {
        let cycle: Vec<String> = (0..60)
            .map(|n| format!("作品 {}{}", STEMS[n % 10], BRANCHES[n % 12]))
            .collect();
        let mut shuffled: Vec<&str> = cycle.iter().map(String::as_str).rev().collect();
        shuffled.rotate_left(17);
        assert_eq!(sorted(&shuffled), cycle);
        assert_eq!(cycle_place('甲', '戌'), Some(10));
        assert_eq!(cycle_place('甲', '丑'), None);
        assert_eq!(sorted(&["庚子年", "己亥年"]), ["己亥年", "庚子年"]);
        assert_eq!(sorted(&["丑年作品", "子年作品"]), ["子年作品", "丑年作品"]);
        let eq = Equivalence::new(FoldConfig::new(true, true));
        assert!(!natural_key(&eq, "甲子園").contains(STEP));
    }
}
