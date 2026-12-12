//! Web pages named in the user's hint: found in the text, fetched under the plugin wizard's outbound
//! fetch policy (only the hosts the user typed, no private addresses, per-hop redirect checks) and
//! reduced to plain text for the model, which never browses itself.

use std::collections::HashMap;

use serde::Serialize;

use crate::plugin_wizard::fetch::{fetch_with_policy, FetchError, FetchPolicy};

/// Pages fetched per analysis.
pub const MAX_URLS: usize = 3;
/// Characters of page text given to the model per page.
pub const MAX_PAGE_CHARS: usize = 20_000;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PageStatus {
    Ok,
    Truncated,
    Failed,
    Refused,
}

/// One URL from the hint and what came of it.
#[derive(Debug, Clone, Serialize)]
pub struct PageSource {
    pub url: String,
    pub status: PageStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub chars: usize,
    /// The text handed to the model; not part of the report.
    #[serde(skip)]
    pub text: String,
}

/// `http(s)://` URLs in `hint`, in order, without duplicates, at most [`MAX_URLS`]. A URL ends at
/// whitespace, a quote or bracket, or full-width punctuation (a hint is often Chinese or Japanese
/// prose running straight into the link).
pub fn extract_urls(hint: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = hint;
    while let Some(start) = find_scheme(rest) {
        let tail = &rest[start..];
        let end = tail
            .char_indices()
            .find(|&(_, c)| ends_url(c))
            .map_or(tail.len(), |(i, _)| i);
        let url = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if url.len() > "https://".len() && !out.iter().any(|u| u == url) {
            out.push(url.to_string());
            if out.len() == MAX_URLS {
                break;
            }
        }
        rest = &tail[end..];
    }
    out
}

fn find_scheme(s: &str) -> Option<usize> {
    let http = s.find("http://");
    let https = s.find("https://");
    match (http, https) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn ends_url(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '`'
        )
        || matches!(
            c,
            '，' | '。'
                | '、'
                | '；'
                | '：'
                | '！'
                | '？'
                | '（'
                | '）'
                | '「'
                | '」'
                | '『'
                | '』'
                | '【'
                | '】'
                | '《'
                | '》'
                | '“'
                | '”'
                | '‘'
                | '’'
        )
}

/// Plain text of an HTML page for a prompt. With a `fragment` (a URL's `#anchor`), text starts at
/// the element carrying that `id` — a Wikipedia section link then yields that section first.
pub fn html_to_text(html: &str, fragment: Option<&str>) -> String {
    let start = fragment
        .and_then(|f| find_id(html, f))
        .unwrap_or_else(|| body_start(html));
    let html = &html[start..];
    let mut out = String::with_capacity(html.len() / 4);
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < html.len() {
        if bytes[i] == b'<' {
            let Some(close) = html[i..].find('>') else {
                break;
            };
            let tag = &html[i + 1..i + close];
            let name = tag_name(tag);
            i += close + 1;
            if matches!(
                name.as_str(),
                "script" | "style" | "noscript" | "head" | "svg" | "template"
            ) && !tag.starts_with('/')
            {
                let closing = format!("</{name}");
                match find_ascii_ci(&html[i..], &closing) {
                    Some(at) => {
                        i += at;
                        continue;
                    }
                    None => break,
                }
            }
            if is_block(name.trim_start_matches('/')) {
                out.push('\n');
            } else if matches!(name.trim_start_matches('/'), "td" | "th") {
                out.push(' ');
            }
            continue;
        }
        let next = html[i..].find('<').map_or(html.len(), |n| i + n);
        decode_entities_into(&html[i..next], &mut out);
        i = next;
    }
    collapse(&out)
}

fn body_start(html: &str) -> usize {
    find_ascii_ci(html, "<body").unwrap_or(0)
}

/// Byte offset of the tag that carries `id="<fragment>"` (percent-decoded), if any.
fn find_id(html: &str, fragment: &str) -> Option<usize> {
    let decoded = percent_decode(fragment);
    for quote in ['"', '\''] {
        let needle = format!("id={quote}{decoded}{quote}");
        if let Some(at) = html.find(&needle) {
            return html[..at].rfind('<');
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn tag_name(tag: &str) -> String {
    let slash = tag.starts_with('/');
    let name: String = tag
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if slash {
        format!("/{name}")
    } else {
        name
    }
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "br"
            | "li"
            | "ul"
            | "ol"
            | "tr"
            | "table"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "section"
            | "article"
            | "dd"
            | "dt"
            | "dl"
            | "blockquote"
            | "pre"
            | "hr"
            | "header"
            | "footer"
            | "caption"
    )
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    (0..h.len().saturating_sub(n.len() - 1)).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn decode_entities_into(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let Some(semi) = after[..after.len().min(12)].find(';') else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        let entity = &after[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
}

/// Trims every line, collapses runs of spaces, and keeps at most one blank line in a row.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    for line in text.lines() {
        let line: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blank += 1;
            if blank > 1 || out.is_empty() {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(&line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Cuts `text` to at most `max` characters; `true` when something was cut.
pub fn cap_chars(text: String, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((at, _)) => (text[..at].to_string(), true),
        None => (text, false),
    }
}

/// Fetches each URL and reduces it to text. Never fails as a whole: each page reports its own
/// outcome (FR-009).
pub async fn fetch_pages(urls: &[String]) -> Vec<PageSource> {
    let policy = FetchPolicy::new(None, urls.iter().map(String::as_str), Vec::<String>::new());
    let no_headers = HashMap::new();
    let mut out = Vec::with_capacity(urls.len());
    for url in urls {
        let source = match fetch_with_policy(url, &no_headers, &no_headers, &policy).await {
            Ok(page) if page.status.is_success() => {
                let fragment = page.final_url.fragment().map(str::to_string).or_else(|| {
                    url::Url::parse(url)
                        .ok()
                        .and_then(|u| u.fragment().map(str::to_string))
                });
                let looks_html = page.body.trim_start().starts_with('<');
                let text = if looks_html {
                    html_to_text(&page.body, fragment.as_deref())
                } else {
                    collapse(&page.body)
                };
                let (text, cut) = cap_chars(text, MAX_PAGE_CHARS);
                let cut = cut || page.body_truncated;
                PageSource {
                    url: url.clone(),
                    status: if cut {
                        PageStatus::Truncated
                    } else {
                        PageStatus::Ok
                    },
                    detail: page
                        .cloudflare_challenge
                        .then(|| "cloudflare_challenge".to_string()),
                    chars: text.chars().count(),
                    text,
                }
            }
            Ok(page) => failed(
                url,
                PageStatus::Failed,
                format!("HTTP {}", page.status.as_u16()),
            ),
            Err(FetchError::Refused { refusal, .. }) => {
                failed(url, PageStatus::Refused, refusal.reason().to_string())
            }
            Err(FetchError::RedirectCapExceeded { .. }) => {
                failed(url, PageStatus::Failed, "too_many_redirects".to_string())
            }
            Err(FetchError::Request(message)) => failed(url, PageStatus::Failed, message),
        };
        out.push(source);
    }
    out
}

fn failed(url: &str, status: PageStatus, detail: String) -> PageSource {
    PageSource {
        url: url.to_string(),
        status,
        detail: Some(detail),
        chars: 0,
        text: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_cut_out_of_surrounding_prose() {
        let hint = "在https://ja.wikipedia.org/wiki/%E3%81%B5#%E6%9B%B8 获取最新卷列表；\
                    另见（https://example.com/a?b=1）和 https://example.com/a?b=1。";
        assert_eq!(
            extract_urls(hint),
            vec![
                "https://ja.wikipedia.org/wiki/%E3%81%B5#%E6%9B%B8".to_string(),
                "https://example.com/a?b=1".to_string(),
            ]
        );
    }

    #[test]
    fn at_most_three_urls_are_taken() {
        let hint = "http://a.example http://b.example http://c.example http://d.example";
        assert_eq!(extract_urls(hint).len(), MAX_URLS);
    }

    #[test]
    fn a_hint_without_urls_yields_none() {
        assert!(extract_urls("某作 最新卷出到了 12 卷").is_empty());
    }

    #[test]
    fn markup_scripts_and_entities_are_reduced_to_text() {
        let html = "<html><head><title>x</title><style>p{}</style></head><body>\
                    <script>var a = '<p>';</script><h2>書誌</h2><ul><li>第1巻 &amp; 特装版</li>\
                    <li>第2巻&#12288;&#x3042;</li></ul><table><tr><td>A</td><td>B</td></tr></table></body></html>";
        let text = html_to_text(html, None);
        assert_eq!(text, "書誌\n第1巻 & 特装版\n第2巻 あ\nA B");
    }

    #[test]
    fn a_fragment_starts_the_text_at_its_section() {
        let html =
            "<body><p>前文</p><h2><span id=\"書誌情報\">書誌情報</span></h2><p>全14巻</p></body>";
        let text = html_to_text(html, Some("%E6%9B%B8%E8%AA%8C%E6%83%85%E5%A0%B1"));
        assert_eq!(text, "書誌情報\n全14巻");
        // An unknown anchor falls back to the whole body.
        assert!(html_to_text(html, Some("nope")).starts_with("前文"));
    }

    #[test]
    fn text_is_capped_by_characters() {
        let (text, cut) = cap_chars("あいうえお".to_string(), 3);
        assert_eq!((text.as_str(), cut), ("あいう", true));
        let (text, cut) = cap_chars("あい".to_string(), 3);
        assert_eq!((text.as_str(), cut), ("あい", false));
    }
}
