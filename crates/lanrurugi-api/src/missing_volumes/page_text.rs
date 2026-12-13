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

/// One page the analysis tried to read and what came of it.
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
    /// Links on the page, the only other pages the model may open from here.
    #[serde(skip)]
    pub links: Vec<PageLink>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageLink {
    pub url: String,
    pub text: String,
}

/// Links offered per page.
pub const MAX_LINKS: usize = 80;
/// Words in a link's text or address that suggest a volume list; such links are offered first.
const LIST_LINK_MARKERS: [&str; 10] = [
    "巻",
    "一覧",
    "単行本",
    "書誌",
    "コミックス",
    "刊行",
    "list",
    "volume",
    "comic",
    "book",
];

/// A URL without its fragment: two links to sections of one page are the same page.
pub fn url_key(url: &str) -> String {
    url.split('#').next().unwrap_or(url).to_string()
}

/// The `<a href>` links of a page, resolved against `base`, http(s) only, without links back to
/// the page itself, likely volume-list links first, at most [`MAX_LINKS`].
pub fn extract_links(html: &str, base: &url::Url) -> Vec<PageLink> {
    let base_key = url_key(base.as_str());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut links: Vec<PageLink> = Vec::new();
    let mut rest = html;
    while let Some(open) = find_ascii_ci(rest, "<a ") {
        let after = &rest[open + 3..];
        let Some(tag_end) = after.find('>') else {
            break;
        };
        let tag = &after[..tag_end];
        let inner_start = tag_end + 1;
        let inner_end =
            find_ascii_ci(&after[inner_start..], "</a").map_or(after.len(), |i| inner_start + i);
        let inner = &after[inner_start..inner_end];
        rest = &after[inner_end..];
        let Some(href) = attribute(tag, "href") else {
            continue;
        };
        let mut decoded = String::new();
        decode_entities_into(href.trim(), &mut decoded);
        if decoded.starts_with('#') || decoded.is_empty() {
            continue;
        }
        let Ok(url) = base.join(&decoded) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") || url_key(url.as_str()) == base_key {
            continue;
        }
        let text = collapse(&html_to_text(inner, None)).replace('\n', " ");
        let (text, _) = cap_chars(text, 80);
        if seen.insert(url.as_str().to_string()) {
            links.push(PageLink {
                url: url.to_string(),
                text,
            });
        }
    }
    rank_links(links)
}

/// Likely volume-list links first (page order kept within each half), at most [`MAX_LINKS`].
fn rank_links(mut links: Vec<PageLink>) -> Vec<PageLink> {
    let marked = |link: &PageLink| {
        let haystack = format!("{} {}", link.text, percent_decode(&link.url)).to_lowercase();
        LIST_LINK_MARKERS.iter().any(|m| haystack.contains(m))
    };
    links.sort_by_key(|l| !marked(l));
    links.truncate(MAX_LINKS);
    links
}

/// The `[text](url)` links of a Markdown page (images skipped), resolved against `base`, without
/// links back to the page itself, ranked like [`extract_links`].
pub fn markdown_links(markdown: &str, base: &url::Url) -> Vec<PageLink> {
    let base_key = url_key(base.as_str());
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut links = Vec::new();
    let mut rest = markdown;
    while let Some(mid) = rest.find("](") {
        let before = &rest[..mid];
        let after = &rest[mid + 2..];
        let Some(close) = after.find(')') else {
            break;
        };
        rest = &after[close + 1..];
        let Some(open) = before.rfind('[') else {
            continue;
        };
        if before[..open].ends_with('!') {
            continue;
        }
        let text = before[open + 1..].trim();
        // `(url "title")`: the address is the first word.
        let target = after[..close].split_whitespace().next().unwrap_or("");
        let Ok(url) = base.join(target.trim_matches(['<', '>'])) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") || url_key(url.as_str()) == base_key {
            continue;
        }
        let (text, _) = cap_chars(text.replace('\n', " "), 80);
        if seen.insert(url.as_str().to_string()) {
            links.push(PageLink {
                url: url.to_string(),
                text,
            });
        }
    }
    rank_links(links)
}

/// Markdown from the heading that names `fragment` (a URL's `#anchor`, percent-decoded), or all of
/// it when no heading matches.
fn from_heading<'a>(markdown: &'a str, fragment: Option<&str>) -> &'a str {
    let Some(name) = fragment.map(percent_decode).filter(|n| !n.is_empty()) else {
        return markdown;
    };
    let name = name.replace('_', " ");
    let mut at = 0;
    for line in markdown.split_inclusive('\n') {
        if line.trim_start().starts_with('#') && line.contains(name.as_str()) {
            return &markdown[at..];
        }
        at += line.len();
    }
    markdown
}

/// How pages are read: by this server under the outbound fetch policy, or by DeepSeek's Fetch API
/// (which returns Markdown and never touches this network).
#[derive(Clone)]
pub enum Fetcher {
    Server,
    DeepSeek(deadpool_redis::Pool),
}

impl Fetcher {
    pub async fn fetch(&self, url: &str) -> PageSource {
        match self {
            Self::Server => fetch_page(url).await,
            Self::DeepSeek(pool) => fetch_via_deepseek(pool, url).await,
        }
    }

    pub async fn fetch_all(&self, urls: &[String]) -> Vec<PageSource> {
        let mut out = Vec::with_capacity(urls.len());
        for url in urls {
            out.push(self.fetch(url).await);
        }
        out
    }
}

async fn fetch_via_deepseek(pool: &deadpool_redis::Pool, url: &str) -> PageSource {
    match lanrurugi_llm::web::fetch(pool, url).await {
        Ok(page) => {
            let parsed = url::Url::parse(url).ok();
            let links = parsed
                .as_ref()
                .map(|base| markdown_links(&page.content, base))
                .unwrap_or_default();
            let fragment = parsed
                .as_ref()
                .and_then(|u| u.fragment().map(str::to_string));
            let body = from_heading(&page.content, fragment.as_deref());
            let (text, cut) = focus_text(collapse(body), MAX_PAGE_CHARS);
            PageSource {
                url: url.to_string(),
                status: if cut {
                    PageStatus::Truncated
                } else {
                    PageStatus::Ok
                },
                detail: None,
                chars: text.chars().count(),
                text,
                links,
            }
        }
        Err(e) => failed(url, PageStatus::Failed, e.message().to_string()),
    }
}

/// The value of `name="…"` / `name='…'` / `name=…` in a tag's attribute text.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = find_ascii_ci(&tag[from..], name) {
        let start = from + at;
        from = start + name.len();
        let preceded_ok = start == 0 || tag.as_bytes()[start - 1].is_ascii_whitespace();
        let rest = tag[from..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            continue;
        };
        if !preceded_ok {
            continue;
        }
        let value = value.trim_start();
        return match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next(),
            _ => value.split(|c: char| c.is_whitespace()).next(),
        };
    }
    None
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
                // Adjacent block tags (`</h2><p>`) would otherwise emit two newlines, which
                // `collapse` then keeps as a blank line between every heading and list item.
                if !out.ends_with('\n') {
                    out.push('\n');
                }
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
        // An entity is ASCII and short; looking for its `;` byte-wise never splits a character.
        let Some(semi) = after.bytes().take(12).position(|b| b == b';') else {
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

/// Lines worth keeping when a page is too long: a bibliography (volumes, ISBNs, release dates) is
/// what the model needs, and on Wikipedia it sits near the end of the article. The first set almost
/// only appears in bibliographies; the second also turns up in plot summaries, so it fills what room
/// is left.
const BIBLIOGRAPHY_MARKERS: [&str; 3] = ["ISBN", "発売", "刊行"];
const VOLUME_MARKERS: [&str; 5] = ["巻", "卷", "Vol", "vol.", "出版"];

/// Fits `text` into `max` characters: when it is longer, keeps the opening fifth, then bibliography
/// lines, then volume-looking lines while they fit (one line of context each side), marking skipped
/// stretches with `…`.
pub fn focus_text(text: String, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text, false);
    }
    let lines: Vec<&str> = text.lines().collect();
    let size = |i: usize| lines[i].chars().count() + 1;
    let mut keep = vec![false; lines.len()];
    let mut used = 0;
    let take = |keep: &mut [bool], i: usize, used: &mut usize| {
        if !keep[i] && *used + size(i) <= max {
            keep[i] = true;
            *used += size(i);
        }
    };
    for i in 0..lines.len() {
        if used >= max / 5 {
            break;
        }
        take(&mut keep, i, &mut used);
    }
    for markers in [&BIBLIOGRAPHY_MARKERS[..], &VOLUME_MARKERS[..]] {
        for i in 0..lines.len() {
            if markers.iter().any(|m| lines[i].contains(m)) {
                for j in i.saturating_sub(1)..=(i + 1).min(lines.len() - 1) {
                    take(&mut keep, j, &mut used);
                }
            }
        }
    }
    let mut out = String::new();
    let mut skipped = false;
    for (line, kept) in lines.iter().zip(&keep) {
        if !kept {
            skipped = true;
            continue;
        }
        if skipped {
            out.push_str("…\n");
            skipped = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    let (out, _) = cap_chars(out.trim_end().to_string(), max);
    (out, true)
}

/// Says who is asking. Wikimedia, among others, throttles clients that claim to be a browser but
/// are not, and asks automated clients to name themselves (its User-Agent policy).
fn honest_user_agent() -> String {
    format!(
        "LANrurugi/{} (+https://github.com/thelastfantasy/LANrurugi)",
        env!("CARGO_PKG_VERSION")
    )
}

/// Pause before the one retry a throttled or briefly unavailable page gets.
const RETRY_PAUSE: std::time::Duration = std::time::Duration::from_secs(3);

/// Fetches one page under the outbound policy, limited to that page's own host (a redirect to
/// another site is refused), and reduces it to text plus its links.
pub async fn fetch_page(url: &str) -> PageSource {
    let url = &url.to_string();
    let policy = FetchPolicy::new(None, [url.as_str()], Vec::<String>::new());
    let headers = HashMap::from([("User-Agent".to_string(), honest_user_agent())]);
    let no_credentials = HashMap::new();
    let mut fetched = fetch_with_policy(url, &headers, &no_credentials, &policy).await;
    if let Ok(page) = &fetched
        && matches!(page.status.as_u16(), 429 | 503)
    {
        tokio::time::sleep(RETRY_PAUSE).await;
        fetched = fetch_with_policy(url, &headers, &no_credentials, &policy).await;
    }
    match fetched {
        Ok(page) if page.status.is_success() => {
            let fragment = page.final_url.fragment().map(str::to_string).or_else(|| {
                url::Url::parse(url)
                    .ok()
                    .and_then(|u| u.fragment().map(str::to_string))
            });
            let looks_html = page.body.trim_start().starts_with('<');
            let (text, links) = if looks_html {
                (
                    html_to_text(&page.body, fragment.as_deref()),
                    extract_links(&page.body, &page.final_url),
                )
            } else {
                (collapse(&page.body), Vec::new())
            };
            let (text, cut) = focus_text(text, MAX_PAGE_CHARS);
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
                links,
            }
        }
        Ok(page) => {
            // What the site said, so a refusal explains itself in the report and the log.
            let said = if page.body.trim_start().starts_with('<') {
                html_to_text(&page.body, None)
            } else {
                collapse(&page.body)
            };
            let (said, _) = cap_chars(said.replace('\n', " "), 160);
            tracing::info!(
                url,
                status = page.status.as_u16(),
                said,
                "missing volumes: page refused"
            );
            let detail = if said.is_empty() {
                format!("HTTP {}", page.status.as_u16())
            } else {
                format!("HTTP {}: {said}", page.status.as_u16())
            };
            failed(url, PageStatus::Failed, detail)
        }
        Err(FetchError::Refused { refusal, .. }) => {
            failed(url, PageStatus::Refused, refusal.reason().to_string())
        }
        Err(FetchError::RedirectCapExceeded { .. }) => {
            failed(url, PageStatus::Failed, "too_many_redirects".to_string())
        }
        Err(FetchError::Request(message)) => failed(url, PageStatus::Failed, message),
    }
}

fn failed(url: &str, status: PageStatus, detail: String) -> PageSource {
    PageSource {
        url: url.to_string(),
        status,
        detail: Some(detail),
        chars: 0,
        text: String::new(),
        links: Vec::new(),
    }
}

/// A page the model asked for that was not offered to it (not in the hint, not linked from a page
/// it read): refused without any traffic.
pub fn not_linked(url: &str) -> PageSource {
    failed(url, PageStatus::Refused, "not_linked".to_string())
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
    fn an_ampersand_before_multibyte_text_is_left_alone() {
        let mut out = String::new();
        decode_entities_into("A&ナナとカオル&amp;B", &mut out);
        assert_eq!(out, "A&ナナとカオル&B");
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
    fn a_long_page_keeps_its_bibliographic_lines() {
        let filler = "あらすじ。".repeat(40);
        let mut text = String::from("冒頭\n");
        for _ in 0..200 {
            text.push_str(&filler);
            text.push('\n');
        }
        text.push_str("書誌情報\n第1巻 2020年発売 ISBN 978-4-0000-0000-1\n第2巻\n");
        let (focused, cut) = focus_text(text, 1_000);
        assert!(cut);
        assert!(focused.starts_with("冒頭"));
        assert!(focused.contains("第1巻 2020年発売"));
        assert!(focused.contains("…"));
        assert!(focused.chars().count() <= 1_000);
    }

    #[test]
    fn links_are_resolved_deduplicated_and_list_links_come_first() {
        let base = url::Url::parse("https://ja.wikipedia.org/wiki/Foo").unwrap();
        let html = r##"<p><a href="/wiki/Bar" title="x">登場人物</a>
            <a class=x href='/wiki/Foo%E3%81%AE%E5%8D%98%E8%A1%8C%E6%9C%AC'>単行本一覧</a>
            <a href="#cite">[1]</a><a href="/wiki/Foo#sec">same page</a>
            <a href="/wiki/Bar">again</a><a href="mailto:x@y">mail</a>
            <a href="https://example.com/a?b=1&amp;c=2">外部</a></p>"##;
        let links = extract_links(html, &base);
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://ja.wikipedia.org/wiki/Foo%E3%81%AE%E5%8D%98%E8%A1%8C%E6%9C%AC",
                "https://ja.wikipedia.org/wiki/Bar",
                "https://example.com/a?b=1&c=2",
            ]
        );
        assert_eq!(links[0].text, "単行本一覧");
    }

    #[test]
    fn markdown_links_skip_images_and_the_page_itself() {
        let base = url::Url::parse("https://ja.wikipedia.org/wiki/Foo").unwrap();
        let md = "前文 [登場人物](/wiki/Bar) と ![画像](/img.png)、[単行本一覧](https://ja.wikipedia.org/wiki/Foo_list \"title\")\n\
                  [この記事](https://ja.wikipedia.org/wiki/Foo#x)";
        let links = markdown_links(md, &base);
        let urls: Vec<&str> = links.iter().map(|l| l.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://ja.wikipedia.org/wiki/Foo_list",
                "https://ja.wikipedia.org/wiki/Bar"
            ]
        );
    }

    #[test]
    fn markdown_starts_at_the_fragments_heading() {
        let md = "# Foo\n概要\n## 書誌情報\n全14巻\n";
        assert_eq!(
            from_heading(md, Some("%E6%9B%B8%E8%AA%8C%E6%83%85%E5%A0%B1")),
            "## 書誌情報\n全14巻\n"
        );
        assert_eq!(from_heading(md, Some("nothing")), md);
    }

    #[test]
    fn text_is_capped_by_characters() {
        let (text, cut) = cap_chars("あいうえお".to_string(), 3);
        assert_eq!((text.as_str(), cut), ("あいう", true));
        let (text, cut) = cap_chars("あい".to_string(), 3);
        assert_eq!((text.as_str(), cut), ("あい", false));
    }
}
